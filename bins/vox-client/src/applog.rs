//! The desktop client's log file, and the folder it lives in.
//!
//! Everything the client reports (`vox_world::note!`) and every panic goes to `vox.log` in the
//! Vox folder, as well as to the terminal. The previous run's log is kept as `vox.prev.log`. The
//! Windows release has no console, so this file is the only record there.
//!
//! The Vox folder is next to the program when that folder is writable (a portable copy, or
//! running from source). Otherwise it is `%APPDATA%\Vox` on Windows, `~/Library/Application
//! Support/Vox` on macOS, and `$XDG_DATA_HOME/vox` (or `~/.local/share/vox`) elsewhere. The rule
//! is shared with Vox Avatar in `vox_world::appdir`, which keeps its files in an `Avatar` folder
//! inside it.
//! `VOX_HOME` overrides all of them, and `--data-dir <path>` (see [`set_data_dir`]) overrides that.
//!
//! A managed install (a Steam depot, or an app bundle on macOS) skips the program's folder even
//! when it is writable: Steam replaces the depot on an update, and a bundle's contents are signed.
//! Its files go to the player's own folder instead.
//!
//! Layout: `vox.log` and `vox.prev.log`, then the game's settings (`controls.json`,
//! `voice.json`, `settings.toml`), saved levels and the saved sign-in code, all in that folder.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use vox_world::appdir;

/// The most the log file takes before it stops: 8 MB.
const CAP: u64 = 8 * 1024 * 1024;

/// The folder `--data-dir` named, if it did. Set once, before anything asks for [`user_dir`].
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Make `dir` the Vox folder for this run, as `VOX_HOME` would, but winning over it. Made
/// absolute so that a later change of working folder can't move it. (The browser build has no
/// folder and never calls it.)
#[cfg(not(target_arch = "wasm32"))]
pub fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(std::path::absolute(&dir).unwrap_or(dir));
}

/// The Vox folder for this run (made if it is missing). The rule is in `vox_world::appdir`.
pub fn user_dir() -> PathBuf {
    let exe = std::env::current_exe().ok();
    let base = exe
        .as_deref()
        .and_then(|e| e.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let env_home = DATA_DIR.get().cloned().or_else(|| std::env::var_os("VOX_HOME").filter(|v| !v.is_empty()).map(PathBuf::from));
    let managed = appdir::is_managed_here(exe.as_deref());
    let dir = appdir::vox_dir_from_env(env_home, &base, managed);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The log file, with its size cap. Each line is written straight through (no buffer), so a
/// crash loses nothing already logged.
pub struct Sink {
    file: Option<std::fs::File>,
    written: u64,
    cap: u64,
    full: bool,
}

impl Sink {
    pub fn new(file: Option<std::fs::File>, cap: u64) -> Sink {
        Sink { file, written: 0, cap, full: false }
    }

    /// Appends one line. Once a line would pass the cap, writes a single `log full` line and
    /// nothing after it (that one line may go a little past the cap).
    pub fn push(&mut self, stamp: &str, msg: &str) {
        if self.full {
            return;
        }
        let line = format!("{}\n", format_line(stamp, msg));
        if self.written + line.len() as u64 > self.cap {
            self.full = true;
            self.put(&format!("{stamp} log full: later lines are only on the screen\n"));
        } else {
            self.put(&line);
        }
    }

    fn put(&mut self, text: &str) {
        let Some(f) = self.file.as_mut() else {
            return;
        };
        if f.write_all(text.as_bytes()).is_ok() {
            self.written += text.len() as u64;
        }
    }
}

/// One log line, without its newline: the time, then the message with control characters
/// removed (tab kept). Messages can carry text from the network, so an escape code or a line
/// break in one must not break or forge lines in the file.
pub fn format_line(stamp: &str, msg: &str) -> String {
    let clean: String = msg.chars().filter(|c| !c.is_control() || *c == '\t').collect();
    format!("{stamp} {clean}")
}

/// Opens `vox.log` in `dir` for this run, moving the previous run's log to `vox.prev.log`.
pub fn open_in(dir: &Path, cap: u64) -> Sink {
    let path = dir.join("vox.log");
    let _ = std::fs::rename(&path, dir.join("vox.prev.log"));
    Sink::new(std::fs::File::create(&path).ok(), cap)
}

static LOG: OnceLock<Mutex<Sink>> = OnceLock::new();

fn stamp() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// Writes a line to the terminal and to `vox.log`. This is the target of
/// `vox_world::files::set_logger`.
pub fn write(msg: &str) {
    // writeln, not println: a windowless process may have no stdout, and println would panic
    let _ = writeln!(std::io::stdout(), "{msg}");
    if let Some(log) = LOG.get() {
        log.lock().unwrap_or_else(|e| e.into_inner()).push(&stamp(), msg);
    }
}

/// Opens the log, sends `vox_world::note!` to it, and writes panics to it. Call once, first
/// thing in `main`.
pub fn init() {
    let dir = user_dir();
    let _ = LOG.set(Mutex::new(open_in(&dir, CAP)));
    vox_world::files::set_logger(write);
    // a panic is what a player most needs to send back, and a windowless build shows none; the
    // previous hook still runs (it prints to stderr)
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        for line in info.to_string().lines() {
            write(&format!("PANIC {line}"));
        }
        previous(info);
    }));
    vox_world::note!("[log] {}", dir.join("vox.log").display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_line_strips_escape_codes_and_line_breaks_and_keeps_the_text() {
        let line = format_line("12:00:00", "ok\x1b[2J\nnext\r\tline");
        assert_eq!(line, "12:00:00 ok[2Jnext\tline");
        assert!(!line.contains('\n') && !line.contains('\r') && !line.contains('\x1b'));
    }

    #[test]
    fn format_line_keeps_plain_text_and_unicode() {
        assert_eq!(format_line("01:02:03", "Café → Vox 7780"), "01:02:03 Café → Vox 7780");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vox-applog-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lines_go_to_the_file_and_the_previous_run_is_kept() {
        let dir = temp_dir("rotate");
        std::fs::write(dir.join("vox.log"), "old run\n").unwrap();
        let mut sink = open_in(&dir, 1 << 20);
        assert_eq!(std::fs::read_to_string(dir.join("vox.prev.log")).unwrap(), "old run\n");
        sink.push("10:00:00", "first");
        sink.push("10:00:01", "second \x1b[31mred");
        assert_eq!(std::fs::read_to_string(dir.join("vox.log")).unwrap(), "10:00:00 first\n10:00:01 second [31mred\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_rotation_replaces_the_previous_log() {
        let dir = temp_dir("twice");
        std::fs::write(dir.join("vox.log"), "run one\n").unwrap();
        drop(open_in(&dir, 1 << 20));
        drop(open_in(&dir, 1 << 20));
        assert_eq!(std::fs::read_to_string(dir.join("vox.prev.log")).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_stops_the_file_after_one_log_full_line() {
        let dir = temp_dir("cap");
        // each line is 16 bytes with its newline, so the fourth would pass 60
        let mut sink = open_in(&dir, 60);
        for i in 0..10 {
            sink.push("10:00:00", &format!("line {i}"));
        }
        let text = std::fs::read_to_string(dir.join("vox.log")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            vec![
                "10:00:00 line 0",
                "10:00:00 line 1",
                "10:00:00 line 2",
                "10:00:00 log full: later lines are only on the screen",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
