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
//! The log's writing (the sink, its size cap) is `vox_world::appdir::Sink`, shared with Vox Avatar.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use vox_world::appdir::{self, Sink};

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
    let _ = LOG.set(Mutex::new(appdir::open_in(&dir, "vox.log", "vox.prev.log", CAP)));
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
