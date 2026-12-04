//! Starting the game, and reading what it says.
//!
//! The launcher runs `versions/<id>/<entry>` as a child process (never through a shell, with no
//! text from the page), keeps its output, and reports when it stops. Only one game runs at a
//! time. The game's own log, `vox.log`, lives in the player's folder; the launcher passes that
//! folder as `VOX_HOME` so it is the same one the game would pick for itself, and never the
//! version folder, which an update replaces wholesale. A profile may name another folder
//! instead (`profiles::home_for`); its arguments come from `profiles::game_args`.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde::Serialize;
use vox_support::{bundle, crash, manifest, scrub};

/// How many output lines the launcher keeps in memory.
const KEEP_LINES: usize = 500;
/// A longer line is cut here, so a game that never prints a newline cannot fill memory.
const LINE_MAX: usize = 4096;
/// How much of the end of `vox.log` is read to find its last lines.
const LOG_READ: u64 = 256 * 1024;
/// The log lines `game_log_tail` returns.
pub const LOG_LINES: usize = 200;
/// How long the exit waits for the last output lines. A detached child may hold the pipes open,
/// so the launcher does not wait for them past this.
const PUMP_WAIT: Duration = Duration::from_secs(2);

/// The systems whose folder conventions [`player_dir_from`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Other,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Other
        }
    }
}

/// The player's own folder, by the rule of the client's own-folder branch
/// (`bins/vox-client/src/applog.rs`): `%APPDATA%\Vox`, `~/Library/Application Support/Vox`, or
/// `$XDG_DATA_HOME/vox` and then `~/.local/share/vox`. A relative or empty variable is ignored.
pub fn player_dir_from(
    os: Os,
    appdata: Option<PathBuf>,
    xdg: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let absolute = |p: Option<PathBuf>| p.filter(|p| p.is_absolute());
    let (appdata, xdg, home) = (absolute(appdata), absolute(xdg), absolute(home));
    match os {
        Os::Windows => appdata.map(|a| a.join("Vox")),
        Os::Mac => home.map(|h| h.join("Library").join("Application Support").join("Vox")),
        Os::Other => xdg
            .map(|x| x.join("vox"))
            .or_else(|| home.map(|h| h.join(".local").join("share").join("vox"))),
    }
}

/// The player's folder for this system and environment.
pub fn player_dir() -> Result<PathBuf, String> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    player_dir_from(
        Os::current(),
        var("APPDATA"),
        var("XDG_DATA_HOME"),
        var("HOME"),
    )
    .ok_or_else(|| "could not find the player's folder".to_string())
}

/// The command that starts the game. `token` is the launch code (`VOX_TOKEN`) from
/// `account::launch_token`, or None for a guest start. The code goes in the environment because the command line
/// shows in `ps`. `VOX_TOKEN_NOSAVE` keeps the client from saving it to disk. `home` is
/// `VOX_HOME`; `args` are the checked flags of the selected profile (`profiles::game_args`).
pub fn command(
    program: &Path,
    cwd: &Path,
    home: &Path,
    token: Option<&str>,
    args: &[std::ffi::OsString],
) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd)
        .args(args)
        .env("VOX_HOME", home)
        .env("VOX_TOKEN_NOSAVE", "1");
    if let Some(token) = token {
        cmd.env("VOX_TOKEN", token);
    }
    cmd
}

/// One line the game printed, as sent to the page (`game-line`).
#[derive(Clone, Serialize, Debug, PartialEq, Eq)]
pub struct Line {
    pub stream: &'static str,
    pub line: String,
}

/// The game stopped, as sent to the page (`game-exit`). No code means a signal ended it.
#[derive(Clone, Serialize, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Line(Line),
    Exit(Exit),
}

#[derive(Default)]
struct Shared {
    running: bool,
    lines: VecDeque<String>,
    /// Counts the games started. A pump left open from an earlier game (see `Game::start`) checks
    /// it, so its late lines do not land in the next game's output.
    generation: u64,
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// The running game, if any, and its recent output.
#[derive(Default)]
pub struct Game {
    shared: Arc<Mutex<Shared>>,
}

impl Game {
    pub fn is_running(&self) -> bool {
        lock(&self.shared).running
    }

    /// The last lines the game printed (at most 500), oldest first.
    pub fn recent(&self) -> Vec<String> {
        lock(&self.shared).lines.iter().cloned().collect()
    }

    /// Starts `cmd` with its output piped, unless a game is already running. `sink` gets each
    /// line and the exit, from other threads; lines are scrubbed first.
    pub fn start(
        &self,
        mut cmd: Command,
        sink: Arc<dyn Fn(Event) + Send + Sync>,
    ) -> Result<(), String> {
        let mut state = lock(&self.shared);
        if state.running {
            return Err("the game is already running".to_string());
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start the game: {e}"))?;
        state.running = true;
        state.lines.clear();
        state.generation += 1;
        let generation = state.generation;
        drop(state);

        // Each pump holds a clone of `done` until its pipe closes, so the exit thread can tell
        // when they have all ended.
        let (done, pumps_done) = mpsc::channel::<()>();
        let shared = self.shared.clone();
        if let Some(out) = child.stdout.take() {
            pump(out, "stdout", shared.clone(), sink.clone(), generation, done.clone());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, "stderr", shared.clone(), sink.clone(), generation, done.clone());
        }
        drop(done);
        std::thread::spawn(move || {
            // Wait for the exit first: the page must not wait on the pipes.
            let code = child.wait().ok().and_then(|status| status.code());
            // Not running before the exit event, so a page that starts again on it is not refused.
            lock(&shared).running = false;
            sink(Event::Exit(Exit { code }));
            // Disconnects at once when the pumps have all ended; otherwise waits PUMP_WAIT.
            let _ = pumps_done.recv_timeout(PUMP_WAIT);
        });
        Ok(())
    }
}

/// Reads `reader` line by line on its own thread until it closes.
fn pump(
    reader: impl Read + Send + 'static,
    stream: &'static str,
    shared: Arc<Mutex<Shared>>,
    sink: Arc<dyn Fn(Event) + Send + Sync>,
    generation: u64,
    done: mpsc::Sender<()>,
) {
    std::thread::spawn(move || {
        // Dropped when this thread ends, which tells the exit thread this pipe is done.
        let _done = done;
        let mut reader = BufReader::new(reader);
        while let Ok(Some(line)) = next_line(&mut reader, LINE_MAX) {
            let line = crate::scrub(&line);
            {
                let mut state = lock(&shared);
                if state.generation != generation {
                    break;
                }
                if state.lines.len() == KEEP_LINES {
                    state.lines.pop_front();
                }
                state.lines.push_back(line.clone());
            }
            sink(Event::Line(Line { stream, line }));
        }
    });
}

/// The next line, as lossy UTF-8 without its line ending. Bytes past `max` in one line are read
/// and dropped, so memory stays bounded. None at the end of input.
fn next_line<R: BufRead>(reader: &mut R, max: usize) -> std::io::Result<Option<String>> {
    let mut line: Vec<u8> = Vec::new();
    let mut any = false;
    loop {
        let (used, done) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                break;
            }
            any = true;
            let end = available.iter().position(|&b| b == b'\n');
            let chunk = &available[..end.unwrap_or(available.len())];
            let room = max.saturating_sub(line.len());
            line.extend_from_slice(&chunk[..chunk.len().min(room)]);
            (end.map_or(available.len(), |i| i + 1), end.is_some())
        };
        reader.consume(used);
        if done {
            break;
        }
    }
    if !any {
        return Ok(None);
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// The support bundle of the player's folder, for the banner (design section 5, "In the
/// launcher"): the crash records not yet sent, the end of the game's two logs, and the facts the
/// launcher knows. The game's version is not known here, so the summary says `unknown` for it;
/// its commit comes from the newest record.
pub fn support_bundle(home: &Path) -> Result<Vec<u8>, String> {
    let records = crash::pending(home);
    let latest = crash::latest(&records);
    let manifest = manifest::Manifest {
        schema: manifest::SCHEMA,
        made: now_secs(),
        build: manifest::Build {
            version: "unknown".into(),
            commit: latest.map_or_else(|| "unknown".into(), |r| r.commit.clone()),
            protocol: 0,
            target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            profile: if cfg!(debug_assertions) { "debug" } else { "release" }.into(),
            steam: std::env::var_os("SteamAppId").is_some(),
        },
        machine: manifest::Machine {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            cpus: std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)),
        },
        last_exit: latest.map_or(manifest::LastExit::Clean, |r| r.kind.last_exit()),
        started: None,
    };
    let input = bundle::Input {
        manifest,
        crashes: records,
        log: log_end(&home.join("vox.log")),
        log_prev: log_end(&home.join("vox.prev.log")),
        homes: scrub::Homes::from_env(home, &std::env::temp_dir()),
    };
    bundle::build(&input).map_err(|e| format!("could not build the support bundle: {e}"))
}

/// Where Save puts a bundle: `support/vox-support-<time>.zip` in the player's folder, the fixed
/// place design section 5 names, so Save needs no dialog.
pub fn support_path(home: &Path, made: u64) -> PathBuf {
    home.join("support").join(format!("vox-support-{made}.zip"))
}

/// The current unix time in seconds (0 if the clock is before 1970).
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The end of a log file as text, at most the bundle's own cap; a missing file is `None`. The
/// bundle keeps whole lines only, so a line cut at the front is dropped there.
fn log_end(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(bundle::LOG_CAP as u64))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last `lines` lines of `vox.log` in `dir`, as lossy UTF-8. No file is an empty answer.
/// Only the end of the file is read.
pub fn log_tail(dir: &Path, lines: usize) -> Result<String, String> {
    let mut file = match File::open(dir.join("vox.log")) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("could not open vox.log: {e}")),
    };
    let read = |e: std::io::Error| format!("could not read vox.log: {e}");
    let len = file.metadata().map_err(read)?.len();
    let start = len.saturating_sub(LOG_READ);
    // Read from one byte earlier when there is one: that byte says whether the read starts a line.
    let back = start.saturating_sub(1);
    file.seek(SeekFrom::Start(back)).map_err(read)?;
    let mut bytes = Vec::new();
    file.take(LOG_READ + 1)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    let (starts_line, body) = if start == 0 {
        (true, bytes.as_slice())
    } else {
        (bytes.first() == Some(&b'\n'), bytes.get(1..).unwrap_or_default())
    };
    let text = String::from_utf8_lossy(body);
    let mut all: Vec<&str> = text.lines().collect();
    // The read may begin in the middle of a line.
    if !starts_line && !all.is_empty() {
        all.remove(0);
    }
    let from = all.len().saturating_sub(lines);
    Ok(all[from..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn p(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    // The paths in these two tests are absolute on Unix only.
    #[cfg(unix)]
    #[test]
    fn the_player_folder_follows_each_systems_convention() {
        let appdata = if cfg!(windows) {
            "C:\\Roaming"
        } else {
            "/roaming"
        };
        assert_eq!(
            player_dir_from(Os::Windows, p(appdata), None, None),
            p(appdata).map(|a| a.join("Vox"))
        );
        assert_eq!(
            player_dir_from(Os::Mac, None, None, p("/Users/a")),
            p("/Users/a/Library/Application Support/Vox")
        );
        assert_eq!(
            player_dir_from(Os::Other, None, p("/xdg"), p("/home/a")),
            p("/xdg/vox")
        );
        assert_eq!(
            player_dir_from(Os::Other, None, None, p("/home/a")),
            p("/home/a/.local/share/vox")
        );
        // A relative XDG_DATA_HOME is ignored, as the spec says.
        assert_eq!(
            player_dir_from(Os::Other, None, p("rel"), p("/home/a")),
            p("/home/a/.local/share/vox")
        );
        assert_eq!(player_dir_from(Os::Other, None, None, None), None);
        assert_eq!(player_dir_from(Os::Mac, None, None, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_player_folder_is_never_a_version_folder() {
        let dir = player_dir_from(Os::Other, None, None, p("/home/a")).unwrap();
        assert!(!dir.components().any(|c| c.as_os_str() == "versions"));
        assert!(!dir.components().any(|c| c.as_os_str() == "objects"));
    }

    #[test]
    fn the_command_sets_the_environment_and_takes_the_arguments_given() {
        let cmd = command(
            Path::new("/v/x/vox-client"),
            Path::new("/v/x"),
            Path::new("/home/a/vox"),
            None,
            &[],
        );
        assert_eq!(cmd.get_program(), "/v/x/vox-client");
        assert_eq!(cmd.get_args().count(), 0);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/v/x")));
        let env: Vec<_> = cmd.get_envs().collect();
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).and_then(|(_, v)| *v);
        assert_eq!(get("VOX_HOME"), Some(std::ffi::OsStr::new("/home/a/vox")));
        assert_eq!(get("VOX_TOKEN_NOSAVE"), Some(std::ffi::OsStr::new("1")));
        assert_eq!(get("VOX_TOKEN"), None);
        let with = command(
            Path::new("/p"),
            Path::new("/"),
            Path::new("/h"),
            Some("code"),
            &["--no-intro".into(), "--pack".into(), "/p/aa".into()],
        );
        assert_eq!(
            with.get_args().collect::<Vec<_>>(),
            ["--no-intro", "--pack", "/p/aa"]
        );
        assert!(
            with.get_envs()
                .any(|(k, v)| k == "VOX_TOKEN" && v == Some("code".as_ref()))
        );
    }

    #[test]
    fn lines_split_on_either_ending_and_long_ones_are_cut() {
        let mut r = Cursor::new(b"one\r\ntwo\n\nlast".to_vec());
        let mut got = Vec::new();
        while let Some(l) = next_line(&mut r, 100).unwrap() {
            got.push(l);
        }
        assert_eq!(got, ["one", "two", "", "last"]);
        let mut long = Cursor::new(format!("{}\nok\n", "x".repeat(10_000)).into_bytes());
        assert_eq!(next_line(&mut long, 8).unwrap().unwrap(), "xxxxxxxx");
        assert_eq!(next_line(&mut long, 8).unwrap().unwrap(), "ok");
        assert_eq!(next_line(&mut long, 8).unwrap(), None);
        let mut bad = Cursor::new(vec![b'a', 0xff, b'b', b'\n']);
        assert_eq!(next_line(&mut bad, 8).unwrap().unwrap(), "a\u{fffd}b");
    }

    #[test]
    fn the_log_tail_is_the_last_lines() {
        let dir = std::env::temp_dir().join(format!("vox-launcher-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(log_tail(&dir, 3).unwrap(), "");
        let text: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.join("vox.log"), text).unwrap();
        assert_eq!(log_tail(&dir, 3).unwrap(), "line 8\nline 9\nline 10");
        assert_eq!(log_tail(&dir, 99).unwrap().lines().count(), 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_tail_keeps_a_line_that_starts_at_the_read() {
        // A read that starts right after a newline begins a whole line, which must be kept;
        // one that starts inside a line drops that partial line.
        let dir = std::env::temp_dir().join(format!("vox-launcher-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let whole = "y".repeat(LOG_READ as usize - 1);
        std::fs::write(dir.join("vox.log"), format!("head\n{whole}\n")).unwrap();
        assert_eq!(log_tail(&dir, 5).unwrap(), whole);
        std::fs::write(dir.join("vox.log"), format!("xx{whole}\n")).unwrap();
        assert_eq!(log_tail(&dir, 5).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_game_reports_its_lines_and_its_exit_code_and_runs_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let sink: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |e| {
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(e);
        });
        let game = Game::default();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo hello; echo oops >&2; sleep 0.3; exit 3"]);
        game.start(cmd, sink.clone()).unwrap();
        assert!(game.is_running());
        assert!(game.start(Command::new("true"), sink).is_err());
        let mut lines = Vec::new();
        let mut exit = None;
        // The exit may come before the last lines (the pumps are not waited for first), so read
        // until both are in.
        while exit.is_none() || lines.len() < 2 {
            match rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap() {
                Event::Line(l) => lines.push((l.stream, l.line)),
                Event::Exit(x) => exit = Some(x),
            }
        }
        let exit = exit.unwrap();
        lines.sort();
        assert_eq!(
            lines,
            [
                ("stderr", "oops".to_string()),
                ("stdout", "hello".to_string())
            ]
        );
        assert_eq!(exit.code, Some(3));
        assert!(!game.is_running());
        let mut recent = game.recent();
        recent.sort();
        assert_eq!(recent, ["hello", "oops"]);
    }

    #[test]
    fn a_support_bundle_holds_the_pending_record_and_the_end_of_the_logs() {
        let home = std::env::temp_dir().join(format!("vox-launcher-support-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("vox.log"), "10:00:00 started\n10:00:01 PANIC boom\n").unwrap();
        let record = vox_support::crash::CrashRecord {
            kind: vox_support::crash::Kind::Panic,
            time: 1_800_000_000,
            commit: "abc1234".into(),
            thread: "main".into(),
            message: "boom".into(),
            location: "src/x.rs:1:1".into(),
            frames: Vec::new(),
            backtrace: String::new(),
            log_tail: Vec::new(),
        };
        vox_support::crash::write_record(&home, &record).unwrap();
        let shown = vox_support::bundle::preview(&support_bundle(&home).unwrap()).unwrap();
        assert!(shown.summary.starts_with("Vox unknown (commit abc1234, "), "{}", shown.summary);
        assert!(!shown.summary.contains("protocol"), "the launcher does not know the protocol");
        assert!(shown.summary.contains("Last exit: panic"), "{}", shown.summary);
        let names: Vec<&str> = shown.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names[0], "manifest.json");
        assert!(names.contains(&"crash/1800000000.json"), "{names:?}");
        assert!(names.contains(&"log.txt"), "{names:?}");
        assert_eq!(support_path(&home, 5), home.join("support").join("vox-support-5.zip"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
