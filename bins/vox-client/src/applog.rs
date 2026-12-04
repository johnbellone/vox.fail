//! The desktop client's log file, and the folder it lives in.
//!
//! Everything the client reports (`vox_world::note!`) and every panic goes to `vox.log` in the
//! Vox folder, as well as to the terminal. The previous run's log is kept as `vox.prev.log`. The
//! Windows release has no console, so this file is the only record there.
//!
//! The Vox folder is next to the program when that folder is writable (a portable copy, or
//! running from source). Otherwise it is `%APPDATA%\Vox` on Windows, `~/Library/Application
//! Support/Vox` on macOS, and `$XDG_DATA_HOME/vox` (or `~/.local/share/vox`) elsewhere.
//! `VOX_HOME` overrides all of them, and `--data-dir <path>` (see [`set_data_dir`]) overrides that.
//!
//! A managed install (a Steam depot, or an app bundle on macOS) skips the program's folder even
//! when it is writable: Steam replaces the depot on an update, and a bundle's contents are signed.
//! Its files go to the player's own folder instead.

use std::{
    io::{Read, Seek, SeekFrom, Write},
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use bevy::tasks::{AsyncComputeTaskPool, IoTaskPool, Task, futures_lite::future, poll_once};
use vox_support::{bundle, crash, manifest, scrub};

/// The most lines of the log a crash record keeps (design section 3).
const LOG_TAIL_LINES: usize = 50;
/// The end of the log the hook reads: far more than fifty lines.
const LOG_TAIL_BYTES: u64 = 64 * 1024;
/// The most lines of a backtrace a record keeps when the text comes from the standard library.
const BACKTRACE_LINES: usize = 128;
/// Whether this system's libc declares `backtrace(3)` and `dladdr(3)`: the `libc` crate does for
/// glibc and Apple's libc, not for musl or Android. Where it does, the frames come from them and
/// the record's text is made from the frames; elsewhere the text is the standard library's.
const FRAMES_OK: bool = cfg!(all(unix, any(target_env = "gnu", target_vendor = "apple")));
/// The most frames `capture_frames` takes. The text is made from them, so this caps the text too:
/// resolving and formatting a frame is the slow part of a backtrace, and a deep recursion has many.
#[cfg(all(unix, any(target_env = "gnu", target_vendor = "apple")))]
const MAX_FRAMES: usize = 64;
/// The most crash records one run writes. A panic in a loop still logs each line, but writes no
/// more files past this (design section 2).
const RECORDS_PER_RUN: usize = 3;

/// The most the log file takes before it stops: 8 MB.
const CAP: u64 = 8 * 1024 * 1024;

/// The systems whose folder conventions [`choose_dir`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Other,
}

fn current_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Other
    }
}

/// Whether the program sits in a managed install: a macOS app bundle (`Something.app/Contents/`
/// in its path), or a Steam install (a `steamapps` folder in its path, or Steam's app id in the
/// environment: `SteamAppId` or `SteamGameId`, which Steam sets when it starts the game). Pure, so
/// each path form can be tested. Both separators count, so a Windows path is recognised on any
/// system.
pub fn is_managed_install(exe: &Path, steam_app_id_env: bool) -> bool {
    let text = exe.to_string_lossy();
    let parts: Vec<&str> = text.split(['/', '\\']).collect();
    let steamapps = parts.contains(&"steamapps");
    let bundle = parts.windows(2).any(|w| w[0].ends_with(".app") && w[1] == "Contents");
    steam_app_id_env || steamapps || bundle
}

/// The Vox folder for the environment given. Pure, so each system's choice can be tested.
/// `env_home` (`VOX_HOME`) wins; then `base` (the program's folder) when it is writable and the
/// install is not `managed`; then the system's own folder for an app's data. With none of those,
/// `base`. Every input is a parameter so each case can be tested without the environment; a struct
/// would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn choose_dir(
    env_home: Option<PathBuf>,
    base: &Path,
    base_writable: bool,
    managed: bool,
    appdata: Option<PathBuf>,
    xdg: Option<PathBuf>,
    home: Option<PathBuf>,
    os: Os,
) -> PathBuf {
    if let Some(p) = env_home {
        return p;
    }
    if base_writable && !managed {
        return base.to_path_buf();
    }
    let own = match os {
        Os::Windows => appdata.map(|a| a.join("Vox")),
        Os::Mac => home.map(|h| h.join("Library").join("Application Support").join("Vox")),
        Os::Other => xdg
            .map(|x| x.join("vox"))
            .or_else(|| home.map(|h| h.join(".local").join("share").join("vox"))),
    };
    own.unwrap_or_else(|| base.to_path_buf())
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(".vox-write-test");
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

/// The folder `--data-dir` named, if it did. Set once, before anything asks for [`user_dir`].
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Make `dir` the Vox folder for this run, as `VOX_HOME` would, but winning over it. Made
/// absolute so that a later change of working folder can't move it. (The browser build has no
/// folder and never calls it.)
#[cfg(not(target_arch = "wasm32"))]
pub fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(std::path::absolute(&dir).unwrap_or(dir));
}

/// Whether Steam started the program: its app id is in the environment.
fn steam_started() -> bool {
    ["SteamAppId", "SteamGameId"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// The Vox folder for this run (made if it is missing).
pub fn user_dir() -> PathBuf {
    let exe = std::env::current_exe().ok();
    let base = exe
        .as_deref()
        .and_then(|e| e.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let env_home = DATA_DIR.get().cloned().or_else(|| std::env::var_os("VOX_HOME").filter(|v| !v.is_empty()).map(PathBuf::from));
    let steam_env = steam_started();
    let managed = exe.as_deref().map_or(steam_env, |e| is_managed_install(e, steam_env));
    // only probe the program's folder when it could be chosen: a managed install's folder is
    // never written to, not even by the probe
    let base_writable = env_home.is_none() && !managed && writable(&base);
    let dir = choose_dir(
        env_home,
        &base,
        base_writable,
        managed,
        std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from),
        std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from),
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from),
        current_os(),
    );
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

/// The folder the run marker and the crash records are in, for `clean_exit`.
static RUN_DIR: OnceLock<PathBuf> = OnceLock::new();

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The build as the manifest names it. The commit, target and profile come from `build.rs`.
fn build_info(steam: bool) -> manifest::Build {
    manifest::Build {
        version: env!("CARGO_PKG_VERSION").into(),
        commit: env!("VOX_COMMIT").into(),
        protocol: vox_core::wire::PROTOCOL,
        target: env!("VOX_TARGET").into(),
        profile: env!("VOX_PROFILE").into(),
        steam,
    }
}

fn machine() -> manifest::Machine {
    manifest::Machine {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        cpus: std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)),
    }
}

/// The end of a log, the most the bundle keeps, or nothing when there is no log yet. Only the end
/// is read: a long log is not read whole just to keep its last part.
fn log_tail(path: &Path) -> Option<String> {
    path.exists().then(|| read_tail(path, bundle::LOG_CAP as u64))
}

/// The last `max` bytes of a file, from a line break on, read without the log's lock: the hook
/// may run while the log is in use.
fn read_tail(path: &Path, max: u64) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        // the first line may have been cut, so it is dropped
        return text.find('\n').map_or(String::new(), |i| text[i + 1..].to_string());
    }
    text
}

/// The frames of the current stack: the file each falls in, where it was loaded, and the offset
/// from there. The offset still locates a frame when the binary has no names (design section 2).
#[cfg(all(unix, any(target_env = "gnu", target_vendor = "apple")))]
fn capture_frames() -> Vec<crash::Frame> {
    let mut ips: [*mut libc::c_void; MAX_FRAMES] = [std::ptr::null_mut(); MAX_FRAMES];
    // SAFETY: backtrace writes at most the number of entries it is given, and that is the array's
    // length, so it never writes past the array.
    let n = unsafe { libc::backtrace(ips.as_mut_ptr(), MAX_FRAMES as libc::c_int) };
    let n = usize::try_from(n).unwrap_or(0).min(MAX_FRAMES);
    ips[..n].iter().filter_map(|&ip| frame_at(ip)).collect()
}

/// Not on other systems (see `FRAMES_OK`): the text backtrace is what there is.
#[cfg(not(all(unix, any(target_env = "gnu", target_vendor = "apple"))))]
fn capture_frames() -> Vec<crash::Frame> {
    Vec::new()
}

/// The backtrace text of a record: one line per frame, from the frames when they could be taken,
/// otherwise the standard library's (its `Backtrace` resolves every frame it has, with no cap, so
/// it is only the fallback).
fn backtrace_text(frames: &[crash::Frame]) -> String {
    if FRAMES_OK {
        return frames
            .iter()
            .enumerate()
            .map(|(i, f)| format!("{i:>4}: {} at {}+{:#x}", f.name.as_deref().unwrap_or("?"), f.module, f.offset))
            .collect::<Vec<_>>()
            .join("\n");
    }
    std::backtrace::Backtrace::force_capture()
        .to_string()
        .lines()
        .take(BACKTRACE_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(all(unix, any(target_env = "gnu", target_vendor = "apple")))]
fn frame_at(ip: *mut libc::c_void) -> Option<crash::Frame> {
    // SAFETY: `info` is plain C data, all zeros is a valid value, and dladdr fills it in or returns
    // 0 without touching it.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: `ip` is an address `backtrace` returned; dladdr only reads the address and writes
    // into `info`, which lives for the call.
    if unsafe { libc::dladdr(ip, &mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: dladdr sets dli_fname to a NUL-terminated string that lives as long as the library
    // does, so it is valid to read here.
    let module = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_string_lossy().into_owned();
    let name = if info.dli_sname.is_null() {
        None
    } else {
        // SAFETY: as above; dli_sname is checked for null first.
        Some(unsafe { std::ffi::CStr::from_ptr(info.dli_sname) }.to_string_lossy().into_owned())
    };
    let base = info.dli_fbase as usize as u64;
    let addr = ip as usize as u64;
    Some(crash::Frame { module, base, offset: addr.wrapping_sub(base), name })
}

/// The crash record for a panic: its message and where it happened, the thread, the backtrace
/// and the end of the log. Taken inside the hook, so it does not panic and takes no lock.
fn panic_record(dir: &Path, info: &PanicHookInfo<'_>) -> crash::CrashRecord {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the panic's message is not text".to_string());
    let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    // the frames first: the text is made from them, so a deep stack is capped before it is formatted
    let frames = capture_frames();
    let backtrace = backtrace_text(&frames);
    crash::CrashRecord {
        kind: crash::Kind::Panic,
        time: now_secs(),
        commit: env!("VOX_COMMIT").into(),
        thread: std::thread::current().name().unwrap_or("unnamed").to_string(),
        message: crash::truncate_head(&message, crash::MESSAGE_CAP),
        location,
        frames,
        backtrace,
        log_tail: bundle::last_lines(&read_tail(&dir.join("vox.log"), LOG_TAIL_BYTES), LOG_TAIL_LINES),
    }
}

/// Writes the crash record of a panic. A failure is said on stderr: the rest of the hook still
/// runs, so the panic is still logged.
fn write_panic_record(dir: &Path, info: &PanicHookInfo<'_>) {
    if let Err(e) = crash::write_record(dir, &panic_record(dir, info)) {
        eprintln!("could not write the crash record: {e}");
    }
}

/// The panic hook. It writes the crash record into the Vox folder, then the `PANIC` lines to the
/// log (which stays the first thing a person reads), then runs the previous hook, which prints to
/// stderr. A record that cannot be written says so on stderr, and the rest still runs.
fn panic_hook(
    dir: PathBuf,
    previous: Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>,
) -> Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static> {
    // the records this run has tried to write, counted by the hook itself (one per install)
    let tried = AtomicUsize::new(0);
    Box::new(move |info| {
        if tried.fetch_add(1, Ordering::Relaxed) < RECORDS_PER_RUN {
            write_panic_record(&dir, info);
        }
        for line in info.to_string().lines() {
            write(&format!("PANIC {line}"));
        }
        previous(info);
    })
}

/// Opens the log, sends `vox_world::note!` to it, and writes panics to it. Call once, first
/// thing in `main`.
pub fn init() {
    let dir = user_dir();
    let _ = LOG.set(Mutex::new(open_in(&dir, CAP)));
    vox_world::files::set_logger(write);
    // a run that dies with no panic leaves its run.json; the next start turns it into a crash
    // record (crash::begin_run), so the player can be asked about it
    let marker = crash::RunMarker {
        started: now_secs(),
        commit: env!("VOX_COMMIT").into(),
        version: env!("CARGO_PKG_VERSION").into(),
        pid: std::process::id(),
    };
    match crash::begin_run(&dir, &marker) {
        Ok(true) => {}
        Ok(false) => vox_world::note!("[crash] another run is using this folder; this run is not recorded"),
        Err(e) => vox_world::note!("[crash] could not record this run: {e}"),
    }
    let pending = crash::pending(&dir).len();
    if pending > 0 {
        vox_world::note!("[crash] {pending} crash record(s) from earlier runs are waiting in {}", dir.join(crash::CRASH_DIR).display());
    }
    let _ = RUN_DIR.set(dir.clone());
    // a panic is what a player most needs to send back, and a windowless build shows none; the
    // previous hook still runs (it prints to stderr)
    let previous = std::panic::take_hook();
    std::panic::set_hook(panic_hook(dir.clone(), previous));
    let shown = scrub::scrub(&dir.join("vox.log").display().to_string(), &scrub::Homes::from_env(&dir, &std::env::temp_dir()));
    vox_world::note!("[log] {shown}");
}

/// Called when the game exits normally: removes `run.json`, so the next start does not take this
/// run for a crash.
pub fn clean_exit() {
    let Some(dir) = RUN_DIR.get() else {
        return;
    };
    if let Err(e) = crash::end_run(dir) {
        vox_world::note!("[crash] could not remove run.json: {e}");
    }
}

/// The support bundle of `dir`'s logs and crash records, as the zip's bytes. The game's menu and
/// `--support-bundle` both build it this way.
pub fn support_bytes(dir: &Path) -> Result<Vec<u8>, String> {
    let records = crash::pending(dir);
    let last_exit = crash::latest(&records).map_or(manifest::LastExit::Clean, |r| r.kind.last_exit());
    let input = bundle::Input {
        manifest: manifest::Manifest {
            schema: manifest::SCHEMA,
            made: now_secs(),
            build: build_info(steam_started()),
            machine: machine(),
            last_exit,
            started: None,
        },
        crashes: records,
        log: log_tail(&dir.join("vox.log")),
        log_prev: log_tail(&dir.join("vox.prev.log")),
        homes: scrub::Homes::from_env(dir, &std::env::temp_dir()),
    };
    bundle::build(&input).map_err(|e| e.to_string())
}

/// `--support-bundle <path>`: writes a bundle of this folder's logs and crash records to `out`.
/// It runs without a window and before the log opens, since opening it moves `vox.log` to
/// `vox.prev.log`. Returns the bundle's size.
pub fn support_bundle(out: &Path) -> Result<usize, String> {
    let bytes = support_bytes(&user_dir())?;
    std::fs::write(out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(bytes.len())
}

/// The work the Send a report screen runs off the main thread, and the bytes it last showed.
#[derive(Default)]
pub struct SupportJobs {
    /// whether the first frame has looked for a waiting crash record
    started: bool,
    /// the bytes the screen last showed; Save writes these, not a fresh build
    shown: Option<Vec<u8>>,
    /// a bundle being built for the screen
    build: Option<Task<Result<Built, String>>>,
    /// a file being written by Save
    save: Option<Task<Result<String, String>>>,
    /// the bundle being sent (the player pressed Send): the `shown` generation it was, and the id
    /// the directory answered
    send: Option<Task<(u64, Result<String, String>)>>,
    /// counts the bundles the screen has shown, so an answer for an older one is not shown beside
    /// a newer one's contents
    generation: u64,
}

/// A bundle as the screen shows it, with the bytes it was read from.
pub struct Built {
    preview: bundle::Preview,
    bytes: Vec<u8>,
    /// each file's name and text, read back from `bytes` (Show everything)
    texts: Vec<(String, String)>,
}

/// Runs `job` on the async compute pool. A later frame takes its result with `finished`.
fn spawn<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    AsyncComputeTaskPool::get().spawn(async move { job() })
}

/// The result of a job that has finished, taken once. A job still running is left for a later
/// frame, so the main thread never waits for it.
fn finished<T>(job: &mut Option<Task<T>>) -> Option<T> {
    let result = future::block_on(poll_once(job.as_mut()?))?;
    *job = None;
    Some(result)
}

/// The Send a report screen's work in the game (docs/design/support-bundles.md, section 5): the
/// summary and file list it shows, Save, and remembering the records it showed as seen. The bundle
/// is built and written on a task, and Save writes the bytes the screen showed. A waiting crash
/// record opens the screen once, when the player is in a world. The menu cannot do these itself,
/// since it does not know the game's folder or logs, so it asks through `Menus::support_requests`.
pub fn support_report(
    mut menus: bevy::prelude::ResMut<vox_world::menu::Menus>,
    w: bevy::prelude::Res<vox_world::client::WorldClient>,
    mut jobs: bevy::prelude::Local<SupportJobs>,
) {
    use vox_world::menu::SupportRequest;
    let Some(dir) = RUN_DIR.get().cloned() else {
        return;
    };
    if !jobs.started {
        jobs.started = true;
        if !crash::unseen(&dir).is_empty() {
            menus.report.once = true;
        }
    }
    if menus.take_report_once(vox_world::menu::in_world(&w)) {
        menus.support_requests.push(SupportRequest::Refresh);
    }
    let mut changed = false;
    for request in std::mem::take(&mut menus.support_requests) {
        changed = true;
        match request {
            SupportRequest::Refresh => {
                let dir = dir.clone();
                jobs.build = Some(spawn(move || build(&dir)));
            }
            SupportRequest::Save => match jobs.shown.clone() {
                Some(bytes) => {
                    let dir = dir.clone();
                    jobs.save = Some(spawn(move || write_save(&dir, &bytes)));
                }
                None => menus.report.error = Some("The report is not ready yet. Try again when its contents show.".into()),
            },
            SupportRequest::Seen => {
                if let Err(e) = remember_seen(&dir) {
                    vox_world::note!("[crash] {e}");
                }
            }
            // only the bytes the screen showed go, and only once per screen (`can_send`)
            SupportRequest::Send => match jobs.shown.clone() {
                Some(bytes) if vox_world::menu::can_send(&menus.report) => {
                    menus.report.sending = true;
                    let generation = jobs.generation;
                    // a network wait of up to 30 s: the IO pool, not the compute pool builds use
                    jobs.send = Some(IoTaskPool::get().spawn(async move { (generation, send(&bytes)) }));
                }
                Some(_) => {}
                None => menus.report.error = Some("The report is not ready yet. Try again when its contents show.".into()),
            },
        }
    }
    if let Some(done) = finished(&mut jobs.build) {
        match done {
            Ok(built) => {
                menus.report.summary = built.preview.summary;
                menus.report.files = built.preview.files.into_iter().map(|f| (f.name, f.bytes)).collect();
                menus.report.texts = std::sync::Arc::new(built.texts);
                menus.report.error = None;
                menus.report.shown = true;
                // a new bundle is a new report: an id kept for the old one does not describe it
                menus.report.sent = None;
                jobs.shown = Some(built.bytes);
                jobs.generation = jobs.generation.wrapping_add(1);
            }
            Err(e) => menus.report.error = Some(e),
        }
        changed = true;
    }
    if let Some((generation, done)) = finished(&mut jobs.send) {
        menus.report.sending = false;
        // the screen has shown another bundle since: this answer is not about what it shows
        let done = if generation == jobs.generation { done } else { Err("The earlier report was sent; this one was not.".into()) };
        match done {
            Ok(id) => {
                let page = format!("{}/?report=bug&support={id}", vox_world::packs::directory());
                menus.report.sent = Some(vox_world::menu::SupportSent { id, page });
                menus.report.error = None;
            }
            Err(e) => menus.report.error = Some(e),
        }
        changed = true;
    }
    if let Some(done) = finished(&mut jobs.save) {
        match done {
            Ok(path) => {
                menus.report.saved = Some(path);
                menus.report.error = None;
            }
            Err(e) => menus.report.error = Some(e),
        }
        changed = true;
    }
    if changed {
        menus.changed();
    }
}

/// Builds the bundle of `dir` and reads it back, for the screen.
fn build(dir: &Path) -> Result<Built, String> {
    let bytes = support_bytes(dir)?;
    let preview = bundle::preview(&bytes).map_err(|e| format!("the support bundle does not read back: {e:?}"))?;
    // the same bytes, read back for Show everything; a byte that is not UTF-8 shows as the replacement character
    let texts = bundle::read(&bytes)
        .map_err(|e| format!("the support bundle does not read back: {e:?}"))?
        .entries
        .into_iter()
        .map(|(name, data)| (name, String::from_utf8_lossy(&data).into_owned()))
        .collect();
    Ok(Built { preview, bytes, texts })
}

/// Writes `bytes` to `support/vox-support-<time>.zip` in `dir`, the game's folder, and answers with
/// the path, which the screen shows. The bytes are the ones the screen showed, so what is saved is
/// what the player read.
fn write_save(dir: &Path, bytes: &[u8]) -> Result<String, String> {
    let folder = dir.join("support");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let path = folder.join(format!("vox-support-{}.zip", now_secs()));
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/// Remembers the newest record the screen showed as seen, so the banner and the game stop asking
/// about it. Nothing is marked when no record is unseen.
fn remember_seen(dir: &Path) -> Result<(), String> {
    let unseen = crash::unseen(dir);
    match crash::latest(&unseen) {
        Some(newest) => crash::mark_seen(dir, newest.time).map_err(|e| format!("could not remember the seen record: {e}")),
        None => Ok(()),
    }
}

/// How long a send may take from its start to the answer (the same as the launcher's).
const SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// The most of the answer that is read: `{"id":"S-XXXXXXXX"}` is about 20 bytes.
const ANSWER_MAX: u64 = 4096;

/// The address a bundle is sent to: `<directory>/api/support`. Only https, as the launcher's: a
/// bundle holds a log and a machine description, and is not sent in the clear.
pub fn send_url(base: &str) -> Result<String, String> {
    let base = base.trim_end_matches('/');
    if !base.starts_with("https://") {
        return Err("reports are sent only over https".into());
    }
    Ok(format!("{base}/api/support"))
}

/// A support id as the directory makes it: `S-` and eight crockford base32 characters (no I, L, O
/// or U), upper case. Checked strictly, since the id goes into a URL and into the screen's text.
pub fn parse_support_id(text: &str) -> Option<String> {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let bytes = text.as_bytes();
    let ok = bytes.len() == 10 && bytes.starts_with(b"S-") && bytes[2..].iter().all(|b| ALPHABET.contains(b));
    ok.then(|| text.to_string())
}

/// The directory's answer to a bundle, in words the screen can show: the id on 200, and the
/// refusals as design section 6 gives them (413 too big, 429 try later, 415 and 400 not a bundle).
pub fn support_answer(status: u16, body: &[u8]) -> Result<String, String> {
    const NOT_AN_ID: &str = "vox.fail's answer was not a support id";
    match status {
        200 => {
            let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| NOT_AN_ID.to_string())?;
            value.get("id").and_then(|v| v.as_str()).and_then(parse_support_id).ok_or_else(|| NOT_AN_ID.to_string())
        }
        413 => Err("The report is too big to send (the limit is 2 MiB). Save it to a file instead.".into()),
        429 => Err("vox.fail is taking reports from this address too fast. Try again later, or save the file.".into()),
        400 | 415 => Err("vox.fail did not take this report. Save it to a file instead.".into()),
        503 => Err("Reports cannot be kept just now. Try again later, or save the file.".into()),
        other => Err(format!("vox.fail answered {other}. Try again later, or save the file.")),
    }
}

/// Sends the bundle the screen showed to the directory (design section 6): `POST /api/support`, the
/// zip as the body, and the id it answers with. The directory is the one the game reads packs from
/// (`--directory`, else vox.fail). Runs on a task; nothing is sent unless the player pressed Send.
fn send(bytes: &[u8]) -> Result<String, String> {
    let url = send_url(&vox_world::packs::directory())?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // the bundle and its id go over https only: no redirect may take them elsewhere
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(SEND_TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .post(&url)
        .header("Content-Type", "application/zip")
        .send(bytes)
        .map_err(|e| format!("could not reach vox.fail: {e}"))?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(ANSWER_MAX).read_to_vec().unwrap_or_default();
    support_answer(status, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    const ALL: [Os; 3] = [Os::Windows, Os::Mac, Os::Other];

    #[test]
    fn vox_home_wins_on_every_system() {
        for os in ALL {
            let got = choose_dir(Some(p("/custom")), &p("/prog"), true, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), os);
            assert_eq!(got, p("/custom"), "{os:?}");
        }
    }

    #[test]
    fn a_writable_program_folder_is_used_on_every_system() {
        for os in ALL {
            let got = choose_dir(None, &p("/prog"), true, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), os);
            assert_eq!(got, p("/prog"), "{os:?}");
        }
    }

    #[test]
    fn windows_uses_appdata_when_the_program_folder_is_read_only() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/users/a/AppData")), Some(p("/xdg")), Some(p("/home/a")), Os::Windows);
        assert_eq!(got, p("/users/a/AppData").join("Vox"));
    }

    #[test]
    fn mac_uses_application_support_when_the_program_folder_is_read_only() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/users/a")), Os::Mac);
        assert_eq!(got, p("/users/a").join("Library").join("Application Support").join("Vox"));
    }

    #[test]
    fn other_systems_use_xdg_data_home_then_local_share() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), Os::Other);
        assert_eq!(got, p("/xdg").join("vox"));
        let got = choose_dir(None, &p("/prog"), false, false, None, None, Some(p("/home/a")), Os::Other);
        assert_eq!(got, p("/home/a").join(".local").join("share").join("vox"));
    }

    #[test]
    fn a_read_only_program_folder_with_nowhere_else_falls_back_to_it() {
        for os in ALL {
            let got = choose_dir(None, &p("/prog"), false, false, None, None, None, os);
            assert_eq!(got, p("/prog"), "{os:?}");
        }
    }

    #[test]
    fn appdata_is_not_used_off_windows() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), None, None, Os::Other);
        assert_eq!(got, p("/prog"));
    }

    #[test]
    fn a_managed_install_skips_a_writable_program_folder_for_the_player_folder() {
        let got = choose_dir(None, &p("/steam/common/Vox"), true, true, Some(p("/appdata")), None, None, Os::Windows);
        assert_eq!(got, p("/appdata").join("Vox"));
        let got = choose_dir(None, &p("/Vox.app/Contents/MacOS"), true, true, None, None, Some(p("/users/a")), Os::Mac);
        assert_eq!(got, p("/users/a").join("Library").join("Application Support").join("Vox"));
        let got = choose_dir(None, &p("/steam/common/Vox"), true, true, None, Some(p("/xdg")), None, Os::Other);
        assert_eq!(got, p("/xdg").join("vox"));
    }

    #[test]
    fn a_managed_install_with_no_player_folder_falls_back_to_the_program_folder() {
        for os in ALL {
            let got = choose_dir(None, &p("/steam/common/Vox"), true, true, None, None, None, os);
            assert_eq!(got, p("/steam/common/Vox"), "{os:?}");
        }
    }

    #[test]
    fn vox_home_still_wins_for_a_managed_install() {
        let got = choose_dir(Some(p("/custom")), &p("/steam/common/Vox"), true, true, Some(p("/appdata")), None, None, Os::Windows);
        assert_eq!(got, p("/custom"));
    }

    #[test]
    fn a_mac_app_bundle_is_a_managed_install() {
        assert!(is_managed_install(&p("/Applications/Vox.app/Contents/MacOS/vox-client"), false));
        assert!(is_managed_install(&p("/home/a/Apps/Vox.app/Contents/MacOS/vox-client"), false));
    }

    #[test]
    fn a_steamapps_folder_is_a_managed_install_with_either_separator() {
        assert!(is_managed_install(&p("/home/a/.steam/steam/steamapps/common/Vox/vox-client"), false));
        assert!(is_managed_install(&p(r"C:\Program Files (x86)\Steam\steamapps\common\Vox\vox-client.exe"), false));
        assert!(is_managed_install(&p("C:/Program Files (x86)/Steam/steamapps/common/Vox/vox-client.exe"), false));
    }

    #[test]
    fn a_plain_folder_is_not_a_managed_install() {
        assert!(!is_managed_install(&p("/home/a/vox/vox-client"), false));
        assert!(!is_managed_install(&p(r"D:\Games\Vox\vox-client.exe"), false));
        // a folder named like a bundle, but not one: the Contents must follow the .app
        assert!(!is_managed_install(&p("/home/a/Vox.app-notes/Contents/x"), false));
        assert!(!is_managed_install(&p("/home/a/Contents/Vox.app/x"), false));
    }

    #[test]
    fn steams_app_id_in_the_environment_makes_a_managed_install() {
        assert!(is_managed_install(&p("/home/a/vox/vox-client"), true));
    }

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

    /// The tests that swap the process's panic hook take this lock, so that one test's panics do
    /// not land in another's records (the hook is global; the tests run in parallel).
    static HOOK_TESTS: Mutex<()> = Mutex::new(());

    /// The hook's record, for a panic on a named thread that is not the main one.
    #[test]
    fn a_panic_on_another_thread_leaves_a_readable_crash_record() {
        let _guard = HOOK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("hook");
        std::fs::write(dir.join("vox.log"), "10:00:00 started\n10:00:01 working\n").unwrap();
        // the previous hook is the default one: it still prints, so a failing assertion is seen
        let previous = std::panic::take_hook();
        std::panic::set_hook(panic_hook(dir.clone(), previous));
        let worker = std::thread::Builder::new().name("audio".into()).spawn(|| panic!("the audio thread broke")).unwrap();
        let joined = worker.join();
        // take_hook gives back ours and leaves the default hook in place
        let _ = std::panic::take_hook();
        assert!(joined.is_err());

        let records = crash::pending(&dir);
        assert_eq!(records.len(), 1, "{records:?}");
        let r = &records[0];
        assert_eq!(r.kind, crash::Kind::Panic);
        assert_eq!(r.message, "the audio thread broke");
        assert_eq!(r.thread, "audio");
        assert!(r.location.contains("applog.rs:"), "{}", r.location);
        assert!(r.log_tail.iter().any(|l| l.contains("working")), "{:?}", r.log_tail);
        assert!(!r.backtrace.is_empty());
        if cfg!(unix) {
            assert!(!r.frames.is_empty());
            assert!(r.frames.iter().all(|f| !f.module.is_empty()));
        }
        // the record is on disk and reads back as the same thing
        let on_disk = std::fs::read_dir(dir.join(crash::CRASH_DIR)).unwrap().count();
        assert_eq!(on_disk, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic in a loop writes three records and no more; each message is cut to 4 KiB.
    #[test]
    fn a_run_writes_at_most_three_crash_records_and_a_long_message_is_cut() {
        let _guard = HOOK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("many");
        std::fs::write(dir.join("vox.log"), "10:00:00 started\n").unwrap();
        let previous = std::panic::take_hook();
        std::panic::set_hook(panic_hook(dir.clone(), previous));
        let long = "x".repeat(10_000);
        for i in 0..5 {
            let text = format!("loop {i} {long}");
            // catch_unwind runs the hook on this thread, one panic after another
            assert!(std::panic::catch_unwind(move || panic!("{text}")).is_err());
        }
        let _ = std::panic::take_hook();

        let records = crash::pending(&dir);
        assert_eq!(records.len(), 3, "{records:?}");
        assert!(records.iter().all(|r| r.message.len() <= crash::MESSAGE_CAP), "{}", records[0].message.len());
        assert!(records.iter().all(|r| r.message.starts_with("loop ")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clean_exit_leaves_no_run_json_behind() {
        let dir = temp_dir("run");
        let marker = crash::RunMarker { started: 1, commit: "unknown".into(), version: "0.4.0".into(), pid: std::process::id() };
        crash::begin_run(&dir, &marker).unwrap();
        assert!(dir.join(crash::RUN_FILE).exists());
        crash::end_run(&dir).unwrap();
        assert!(!dir.join(crash::RUN_FILE).exists());
        assert!(crash::pending(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_support_id_is_checked_strictly() {
        assert_eq!(parse_support_id("S-0123ABCD").as_deref(), Some("S-0123ABCD"));
        assert_eq!(parse_support_id("S-ZZZZZZZZ").as_deref(), Some("S-ZZZZZZZZ"));
        // lower case, a letter crockford leaves out, the wrong length, a missing prefix
        for bad in ["S-0123abcd", "S-0123ILOU", "S-0123ABC", "S-0123ABCDE", "X-0123ABCD", "S0123ABCD", ""] {
            assert!(parse_support_id(bad).is_none(), "{bad} should be refused");
        }
    }

    #[test]
    fn an_injected_support_id_is_refused() {
        for bad in [
            "S-0123ABCD\n",
            " S-0123ABCD",
            "S-0123ABCD&x=1",
            "S-0123ABCD?report=bug",
            "S-0123ABCD/../x",
            "S-0123ABCD\u{0}",
            "S-0123ABCD\u{e9}",
        ] {
            assert!(parse_support_id(bad).is_none(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn the_answer_is_the_id_or_a_plain_refusal() {
        assert_eq!(support_answer(200, br#"{"id":"S-0123ABCD"}"#).unwrap(), "S-0123ABCD");
        // a 200 that does not hold a valid id is an error, not an id
        for bad in [&br#"{"id":"S-0123abcd"}"#[..], br#"{"id":"x"}"#, br#"{}"#, b"not json", b""] {
            assert!(support_answer(200, bad).is_err(), "{bad:?}");
        }
        assert!(support_answer(413, b"").unwrap_err().contains("too big"));
        assert!(support_answer(429, b"").unwrap_err().contains("Try again later"));
        assert!(support_answer(415, b"").is_err());
        assert!(support_answer(500, b"").unwrap_err().contains("500"));
    }

    #[test]
    fn a_bundle_is_sent_only_over_https_to_the_support_route() {
        assert_eq!(send_url("https://vox.fail").unwrap(), "https://vox.fail/api/support");
        assert_eq!(send_url("https://vox.fail/").unwrap(), "https://vox.fail/api/support");
        assert!(send_url("http://vox.fail").is_err());
        assert!(send_url("ftp://vox.fail").is_err());
    }

    #[test]
    fn save_writes_the_bytes_the_screen_showed() {
        let dir = temp_dir("save-shown");
        let shown = b"shown bytes".to_vec();
        let path = PathBuf::from(write_save(&dir, &shown).unwrap());
        assert_eq!(path.parent(), Some(dir.join("support").as_path()));
        assert_eq!(std::fs::read(&path).unwrap(), shown);
    }

    #[test]
    fn a_report_is_built_with_the_bytes_it_shows_and_a_missing_log_is_none() {
        let dir = temp_dir("build-report");
        assert!(log_tail(&dir.join("vox.log")).is_none());
        let built = build(&dir).unwrap();
        assert!(!built.preview.summary.is_empty());
        // the screen's summary is read back from the same bytes that Save would write
        assert_eq!(bundle::preview(&built.bytes).unwrap(), built.preview);
        // Show everything reads the same bytes: the summary file's text is what the preview says
        let summary = built.texts.iter().find(|(name, _)| name == bundle::SUMMARY).expect("a summary");
        assert_eq!(summary.1, built.preview.summary);
    }

    #[test]
    fn a_shown_report_marks_its_newest_record_seen() {
        let dir = temp_dir("seen-report");
        remember_seen(&dir).unwrap();
        let record = crash::CrashRecord {
            kind: crash::Kind::Panic,
            time: 1_000,
            commit: "unknown".into(),
            thread: "main".into(),
            message: "boom".into(),
            location: String::new(),
            frames: Vec::new(),
            backtrace: String::new(),
            log_tail: Vec::new(),
        };
        crash::write_record(&dir, &record).unwrap();
        assert_eq!(crash::unseen(&dir).len(), 1);
        remember_seen(&dir).unwrap();
        assert!(crash::unseen(&dir).is_empty());
    }

    #[test]
    fn the_tail_of_a_long_log_starts_on_a_whole_line() {
        let dir = temp_dir("tail");
        let mut text = String::new();
        for i in 0..20_000 {
            text.push_str(&format!("10:00:00 line {i}\n"));
        }
        std::fs::write(dir.join("vox.log"), &text).unwrap();
        let tail = read_tail(&dir.join("vox.log"), 1000);
        assert!(tail.starts_with("10:00:00 line "), "{tail:?}");
        assert!(tail.ends_with("line 19999\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
