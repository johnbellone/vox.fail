//! Crash records and the run marker, the two things the desktop client leaves in the Vox folder
//! for a support bundle (design section 3).
//!
//! A panic writes a [`CrashRecord`] into `crash/` (write to a temporary name, then rename, so a
//! reader never sees half a file). A run that dies with no panic (a driver crash, a kill, an
//! `abort`) leaves no record, so the client writes `run.json` at start and removes it at a clean
//! exit. A `run.json` still there at the next start, whose process is gone, is a run that did not
//! exit cleanly; it becomes a record here, so the prompt (step S2) has one thing to show. A panic
//! that already wrote its record (and left the marker behind) is that run's record: it is not
//! counted twice.

use crate::manifest::LastExit;
use crate::scrub::{self, Homes};
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The folder under the Vox folder that holds the records.
pub const CRASH_DIR: &str = "crash";
/// The run marker, under the Vox folder.
pub const RUN_FILE: &str = "run.json";
/// How many records are kept: the newest three (design section 2).
pub const KEEP: usize = 3;
/// The most one record file may hold on disk (64 KiB, design section 2).
pub const RECORD_CAP: usize = 64 * 1024;
/// The most backtrace text a record keeps: the frames past it are not useful, and the cap is for
/// a hook that must cap its own work.
pub const BACKTRACE_CAP: usize = 16 * 1024;
/// The most message text a record keeps (4 KiB): a panic message can carry anything.
pub const MESSAGE_CAP: usize = 4 * 1024;
/// A record or marker file bigger than this is not read (a bundle's reader has its own caps).
pub const MAX_READ: u64 = 1024 * 1024;

/// What ended the run that a record describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A panic: the hook wrote the record.
    Panic,
    /// The graphics device was lost (S2 and later write these).
    DeviceLost,
    /// No clean exit and no panic: a stale `run.json`.
    Unknown,
}

impl Kind {
    /// The manifest's word for how the run ended.
    pub fn last_exit(self) -> LastExit {
        match self {
            Kind::Panic => LastExit::Panic,
            Kind::DeviceLost => LastExit::DeviceLost,
            Kind::Unknown => LastExit::Unknown,
        }
    }

    /// How bad the ending was, for choosing between two records at the same moment.
    fn severity(self) -> u8 {
        match self {
            Kind::Unknown => 0,
            Kind::DeviceLost => 1,
            Kind::Panic => 2,
        }
    }
}

/// One frame of a backtrace. `module` is the file the address falls in; `offset` is the address
/// minus `base` (where the file was loaded), so the frame can be looked up later even when the
/// binary has no names. `name` is the symbol, when the binary has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub module: String,
    pub base: u64,
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One crash, as written to `crash/<time>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashRecord {
    pub kind: Kind,
    /// Unix seconds.
    pub time: u64,
    pub commit: String,
    /// The thread's name, or `unnamed`.
    pub thread: String,
    pub message: String,
    /// `file:line:column`, or empty.
    pub location: String,
    pub frames: Vec<Frame>,
    /// The backtrace as text.
    pub backtrace: String,
    /// The last lines of `vox.log` when the crash happened.
    pub log_tail: Vec<String>,
}

impl CrashRecord {
    /// The record for a run whose `run.json` was still there at the next start. The time is the
    /// run's start, the only time there is.
    pub fn stale_run(marker: &RunMarker) -> CrashRecord {
        CrashRecord {
            kind: Kind::Unknown,
            time: marker.started,
            commit: marker.commit.clone(),
            thread: String::new(),
            message: format!(
                "the run started at {} (pid {}) ended without a clean exit; no panic was recorded",
                marker.started, marker.pid
            ),
            location: String::new(),
            frames: Vec::new(),
            backtrace: String::new(),
            log_tail: Vec::new(),
        }
    }

    /// The record with every text field scrubbed. Scrubbing happens here, before anything is
    /// written into a bundle, so a record can never carry an unscrubbed field.
    pub fn scrubbed(&self, homes: &Homes) -> CrashRecord {
        let s = |t: &str| scrub::scrub(t, homes);
        CrashRecord {
            kind: self.kind,
            time: self.time,
            commit: s(&self.commit),
            thread: s(&self.thread),
            message: s(&self.message),
            location: s(&self.location),
            frames: self
                .frames
                .iter()
                .map(|f| Frame {
                    module: s(&f.module),
                    base: f.base,
                    offset: f.offset,
                    name: f.name.as_deref().map(s),
                })
                .collect(),
            backtrace: s(&self.backtrace),
            log_tail: self.log_tail.iter().map(|l| s(l)).collect(),
        }
    }

    /// The record as pretty JSON, with no cap.
    pub fn to_json(&self) -> Vec<u8> {
        // plain strings and numbers: serialising cannot fail
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    /// The record as JSON no longer than `max` bytes. The text is cut first to its caps (the
    /// message, the backtrace); when it is still too long, the oldest log lines go, then the end
    /// of the backtrace (the frames nearest the panic are the useful ones, so the start stays),
    /// then the frames, then the message and the location.
    pub fn capped_json(&self, max: usize) -> Vec<u8> {
        let mut r = self.clone();
        r.commit = truncate_head(&r.commit, 256);
        r.thread = truncate_head(&r.thread, 256);
        r.message = truncate_head(&r.message, MESSAGE_CAP);
        r.backtrace = truncate_head(&r.backtrace, BACKTRACE_CAP);
        loop {
            let json = r.to_json();
            if json.len() <= max {
                return json;
            }
            let over = json.len() - max;
            if !r.log_tail.is_empty() {
                drop_oldest(&mut r.log_tail, over);
            } else if r.backtrace.len() > 1024 {
                r.backtrace = truncate_head(&r.backtrace, r.backtrace.len() / 2);
            } else if !r.backtrace.is_empty() {
                r.backtrace.clear();
            } else if r.frames.len() > 1 {
                let keep = r.frames.len() / 2;
                r.frames.truncate(keep);
            } else if !r.frames.is_empty() {
                r.frames.clear();
            } else if r.message.len() > 256 {
                r.message = truncate_head(&r.message, r.message.len() / 2);
            } else if r.location.len() > 256 {
                r.location = truncate_head(&r.location, r.location.len() / 2);
            } else {
                // nothing left to take away: the record is as small as it gets
                return json;
            }
        }
    }

    /// Reads a record back.
    pub fn from_json(bytes: &[u8]) -> Result<CrashRecord, String> {
        serde_json::from_slice(bytes).map_err(|e| e.to_string())
    }
}

/// Removes the oldest lines until about `bytes` are gone (and at least one). Each line's size is
/// its length plus a little for the JSON around it; the caller loops, so a rough count is enough.
fn drop_oldest(lines: &mut Vec<String>, bytes: usize) {
    let mut gone = 0usize;
    let mut n = 0;
    while n < lines.len() && (n == 0 || gone < bytes) {
        gone += lines[n].len() + 8;
        n += 1;
    }
    lines.drain(..n);
}

/// The first `max` bytes of `text`, cut back to a character boundary.
pub fn truncate_head(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// The most serious of `records`, judged by time first and then by kind: the record of the last
/// thing that happened to the run. `None` when there are none.
pub fn latest(records: &[CrashRecord]) -> Option<&CrashRecord> {
    records.iter().max_by_key(|r| (r.time, r.kind.severity()))
}

/// `run.json`: written at start, removed at a clean exit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMarker {
    /// Unix seconds when the run started.
    pub started: u64,
    pub commit: String,
    pub version: String,
    pub pid: u32,
}

/// Whether a process with this id is running. Unix asks the system with signal 0, which sends
/// nothing. Pid 0 and an id too big for the system's type are never running (for `kill`, they
/// would name a process group, or every process, rather than one).
///
/// Known limit: on Windows this answers `false`, so a run that is still going there looks like a
/// stale one. Checking it needs `OpenProcess` (the `windows-sys` crate), which this crate does
/// not depend on.
#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 is a permission and existence check; no signal is delivered.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM: the process exists, and belongs to someone this one may not signal
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// See the unix version. Windows has no `kill(pid, 0)`, so this says `false` (a known limit).
#[cfg(not(unix))]
pub fn pid_alive(_pid: u32) -> bool {
    false
}

/// How long after a marker's start a process may have started and still be the marker's run. The
/// marker is written a moment after the start, and the boot time is estimated to about a second.
pub const START_SLACK: u64 = 5;

/// When the process started, in unix seconds, where the system says so (Linux, from `/proc`).
/// `None` elsewhere: there the start time is not compared (a known limit, see [`marker_running`]).
#[cfg(target_os = "linux")]
pub fn process_started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the command name is in parentheses and may hold spaces, so the fields count from its last `)`
    let after = stat.get(stat.rfind(')')? + 1..)?;
    // after the name come state (field 3), ppid (4) and so on; the start time, in clock ticks since
    // boot, is field 22
    let ticks: u64 = after.split_whitespace().nth(19)?.parse().ok()?;
    let uptime: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()?;
    // SAFETY: sysconf only reads a system constant; it takes no pointers.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 {
        return None;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some((now - uptime + ticks as f64 / hz as f64) as u64)
}

/// See the Linux version.
#[cfg(not(target_os = "linux"))]
pub fn process_started(_pid: u32) -> Option<u64> {
    None
}

/// Whether the marker's run is still going: its process is alive and, where the start time can be
/// read, it started no later than the marker (plus [`START_SLACK`]). A pid reused by a process
/// started later (after a reboot, say) is not the run, so the run is stale.
///
/// Known limit: where [`process_started`] cannot read the start time (Windows, macOS), a reused
/// pid looks like a live run. That run is then not recorded until the process ends, so a crash
/// can be missed after a reboot on those systems.
fn marker_running(marker: &RunMarker) -> bool {
    pid_alive(marker.pid) && process_started(marker.pid).is_none_or(|start| start <= marker.started + START_SLACK)
}

/// The marker's process, when the marker is not this process's and that process is gone: the run
/// that did not exit cleanly. `None` when there is no marker, or the run is ours or still going.
/// An unreadable marker counts as a stale run with no start time.
fn stale_marker(dir: &Path) -> Option<RunMarker> {
    let path = dir.join(RUN_FILE);
    if !path.exists() {
        return None;
    }
    let marker = read_marker(&path).unwrap_or_default();
    (marker.pid != std::process::id() && !marker_running(&marker)).then_some(marker)
}

/// Whether `dir` holds a panic record from `started` on: that record already tells the run's
/// crash, so the stale marker of the same run adds nothing.
fn panic_since(dir: &Path, started: u64) -> bool {
    record_files(&dir.join(CRASH_DIR))
        .iter()
        .filter_map(|p| read_record(p))
        .any(|r| r.kind == Kind::Panic && r.time >= started)
}

/// Records the start of a run in `dir`. A stale `run.json` (a run that did not exit cleanly) is
/// written into `crash/` first, unless a panic record of that run is already there; then this
/// run's marker replaces it. If the record cannot be written the old marker stays, so the next
/// start still sees the run.
///
/// Returns `false`, and changes nothing, when another process that is still running holds the
/// marker (a second client on the same folder). That run is not recorded: its own marker is the
/// one that counts.
pub fn begin_run(dir: &Path, marker: &RunMarker) -> io::Result<bool> {
    let path = dir.join(RUN_FILE);
    if path.exists() {
        let old = read_marker(&path).unwrap_or_default();
        if old.pid != std::process::id() && marker_running(&old) {
            return Ok(false);
        }
        if let Some(stale) = stale_marker(dir).filter(|s| !panic_since(dir, s.started)) {
            write_record(dir, &CrashRecord::stale_run(&stale))?;
        }
    }
    write_atomic(&path, &serde_json::to_vec_pretty(marker).unwrap_or_default())?;
    Ok(true)
}

/// Removes `run.json`: the run exited cleanly. A missing file is fine. A marker that names
/// another process still running is left alone (that run is not this one's to clear).
pub fn end_run(dir: &Path) -> io::Result<()> {
    let path = dir.join(RUN_FILE);
    if read_marker(&path).is_some_and(|m| m.pid != std::process::id() && marker_running(&m)) {
        return Ok(());
    }
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Writes `record` into `dir/crash/`, named by its time (a second name if that one is taken),
/// then keeps only the newest [`KEEP`] records. Returns the file written.
pub fn write_record(dir: &Path, record: &CrashRecord) -> io::Result<PathBuf> {
    let cdir = dir.join(CRASH_DIR);
    std::fs::create_dir_all(&cdir)?;
    // the name is reserved by creating it, which fails if another write took it first (two
    // panics in one second must not share a file); the write then renames over the reservation
    let mut n = 1;
    let path = loop {
        let name = if n == 1 { format!("{}.json", record.time) } else { format!("{}-{n}.json", record.time) };
        let path = cdir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => break path,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = write_atomic(&path, &record.capped_json(RECORD_CAP)) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    let files = record_files(&cdir);
    let extra = files.len().saturating_sub(KEEP);
    for old in files.iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
    Ok(path)
}

/// The crash records that have not been reported, oldest first. Each record file is read; a
/// stale `run.json` (see [`begin_run`]: a run that did not exit cleanly, whose panic record is not
/// already here) is added as a record too. The marker of the running process, and one of a
/// process still running, are not crashes and are left out.
///
/// Nothing is removed here: a record leaves the list when a send (steps S2 and S3) removes it.
pub fn pending(dir: &Path) -> Vec<CrashRecord> {
    let mut out: Vec<CrashRecord> = record_files(&dir.join(CRASH_DIR)).iter().filter_map(|p| read_record(p)).collect();
    if let Some(stale) = stale_marker(dir).filter(|s| !out.iter().any(|r| r.kind == Kind::Panic && r.time >= s.started)) {
        out.push(CrashRecord::stale_run(&stale));
    }
    out.sort_by_key(|r| r.time);
    out
}

/// `crash/seen.txt`: the unix time of the newest record the player has seen or dismissed. The
/// launcher's banner and the game's one-time screen both use it, so a dismissal holds for both.
pub const SEEN_FILE: &str = "seen.txt";

/// The time the player last saw or dismissed a record (0 when never). A record newer than this is
/// waiting for them.
pub fn seen_until(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join(CRASH_DIR).join(SEEN_FILE)).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0)
}

/// Remembers that the records up to `time` were seen or dismissed. The mark only moves forward.
pub fn mark_seen(dir: &Path, time: u64) -> io::Result<()> {
    let cdir = dir.join(CRASH_DIR);
    std::fs::create_dir_all(&cdir)?;
    let mark = seen_until(dir).max(time);
    write_atomic(&cdir.join(SEEN_FILE), mark.to_string().as_bytes())
}

/// The pending records newer than the seen mark, oldest first: the ones the player has not been
/// shown yet.
pub fn unseen(dir: &Path) -> Vec<CrashRecord> {
    let seen = seen_until(dir);
    pending(dir).into_iter().filter(|r| r.time > seen).collect()
}

/// The record files in `cdir`, oldest first. Names are `<time>.json` or `<time>-<n>.json`; a
/// temporary file (its name starts with a dot) is not a record.
fn record_files(cdir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(cdir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.ends_with(".json") && !name.starts_with('.')
        })
        .collect();
    files.sort_by_key(|p| sort_key(p));
    files
}

/// `(time, n)` from a record's name, so the files sort oldest first.
fn sort_key(path: &Path) -> (u64, u64) {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut parts = stem.splitn(2, '-');
    let time = parts.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let n = parts.next().and_then(|t| t.parse().ok()).unwrap_or(1);
    (time, n)
}

/// The bytes of a file, when it is no bigger than [`MAX_READ`]. A bigger one is not read at all.
fn read_capped(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_READ + 1).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 <= MAX_READ).then_some(buf)
}

fn read_record(path: &Path) -> Option<CrashRecord> {
    CrashRecord::from_json(&read_capped(path)?).ok()
}

fn read_marker(path: &Path) -> Option<RunMarker> {
    serde_json::from_slice(&read_capped(path)?).ok()
}

/// A counter for the temporary names, so no two writes in this process share one.
static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Writes `bytes` to a temporary name beside `path`, then renames it over `path`, so a reader
/// sees the old file or the new one, never half of one. The temporary name is unique to this
/// write (process and counter), so two writes at once cannot rename each other's half-written
/// file; a failed rename removes its temporary file.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("record");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{name}.{}-{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    let renamed = std::fs::rename(&tmp, path);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    renamed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vox-support-crash-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn record(time: u64) -> CrashRecord {
        CrashRecord {
            kind: Kind::Panic,
            time,
            commit: "abc1234".into(),
            thread: "audio".into(),
            message: "index out of bounds".into(),
            location: "crates/vox-world/src/lib.rs:10:5".into(),
            frames: vec![Frame { module: "/opt/vox-client".into(), base: 0x40_0000, offset: 0x1234, name: Some("main".into()) }],
            backtrace: "   0: vox_client::main\n".into(),
            log_tail: vec!["10:00:00 started".into(), "10:00:01 PANIC boom".into()],
        }
    }

    fn marker(pid: u32) -> RunMarker {
        RunMarker { started: 1_799_999_000, commit: "abc1234".into(), version: "0.4.0".into(), pid }
    }

    /// A process id no system hands out (past every pid limit, and inside `i32`): not running.
    const DEAD_PID: u32 = 2_000_000_000;

    #[test]
    fn a_crash_record_round_trips_through_json() {
        let r = record(1_800_000_000);
        assert_eq!(CrashRecord::from_json(&r.to_json()).unwrap(), r);
        let json = String::from_utf8(r.to_json()).unwrap();
        assert!(json.contains("\"kind\": \"panic\""), "{json}");
    }

    #[test]
    fn a_record_without_a_name_on_a_frame_still_reads() {
        let mut r = record(5);
        r.frames[0].name = None;
        let json = String::from_utf8(r.to_json()).unwrap();
        assert!(!json.contains("\"name\""));
        assert_eq!(CrashRecord::from_json(json.as_bytes()).unwrap(), r);
    }

    #[test]
    fn a_capped_record_drops_log_lines_then_backtrace_and_stays_under_the_cap() {
        let mut r = record(5);
        r.log_tail = (0..50).map(|i| format!("10:00:00 line {i} {}", "x".repeat(2000))).collect();
        r.backtrace = "frame\n".repeat(20_000);
        let json = r.capped_json(RECORD_CAP);
        assert!(json.len() <= RECORD_CAP, "{}", json.len());
        let back = CrashRecord::from_json(&json).unwrap();
        // the newest line survives: the oldest went first
        assert!(back.log_tail.last().unwrap().contains("line 49"));
        assert!(back.backtrace.len() <= BACKTRACE_CAP);
    }

    #[test]
    fn a_huge_message_is_cut_to_4_kib_and_a_record_stays_under_the_cap() {
        let mut r = record(5);
        r.message = "m".repeat(100_000);
        r.location = "l".repeat(100_000);
        let json = r.capped_json(RECORD_CAP);
        assert!(json.len() <= RECORD_CAP, "{}", json.len());
        let back = CrashRecord::from_json(&json).unwrap();
        assert!(back.message.len() <= MESSAGE_CAP);
        // the location is cut only as far as the record needs, so it is shorter, not gone
        assert!(back.location.len() < r.location.len());
    }

    #[test]
    fn a_hook_style_record_on_a_panicking_thread_is_readable_from_disk() {
        let dir = temp_dir("panic-thread");
        let r = record(1_800_000_100);
        let rc = r.clone();
        let dir2 = dir.clone();
        // the panic happens on another thread, as a worker's would; the record is written by the
        // caller that would be the hook
        let handle = std::thread::spawn(move || {
            let _ = write_record(&dir2, &rc);
            panic!("worker died");
        });
        assert!(handle.join().is_err());
        let pending_list = pending(&dir);
        assert_eq!(pending_list.len(), 1);
        assert_eq!(pending_list[0], r);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_are_kept_to_the_newest_three() {
        let dir = temp_dir("keep");
        for t in 1..=5 {
            write_record(&dir, &record(1000 + t)).unwrap();
        }
        let times: Vec<u64> = pending(&dir).iter().map(|r| r.time).collect();
        assert_eq!(times, vec![1003, 1004, 1005]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_temporary_file_is_left_behind_by_a_write() {
        let dir = temp_dir("temp-files");
        for t in 1..=4 {
            write_record(&dir, &record(2000 + t)).unwrap();
        }
        begin_run(&dir, &marker(std::process::id())).unwrap();
        let names: Vec<String> = std::fs::read_dir(dir.join(CRASH_DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| n.ends_with(".json") && !n.starts_with('.')), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clean_exit_removes_run_json() {
        let dir = temp_dir("clean");
        assert!(begin_run(&dir, &marker(std::process::id())).unwrap());
        assert!(dir.join(RUN_FILE).exists());
        end_run(&dir).unwrap();
        assert!(!dir.join(RUN_FILE).exists());
        // a second clean exit with nothing to remove is fine too
        end_run(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_run_json_becomes_a_pending_record() {
        let dir = temp_dir("stale");
        // a run by a process that is gone and never exited cleanly
        let other = marker(DEAD_PID);
        std::fs::write(dir.join(RUN_FILE), serde_json::to_vec(&other).unwrap()).unwrap();
        let before = pending(&dir);
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].kind, Kind::Unknown);
        assert_eq!(before[0].kind.last_exit(), LastExit::Unknown);
        assert!(before[0].message.contains("without a clean exit"));
        // starting again writes it into crash/ and replaces the marker with this run's
        assert!(begin_run(&dir, &marker(std::process::id())).unwrap());
        assert!(dir.join(CRASH_DIR).is_dir());
        let after = pending(&dir);
        assert_eq!(after.len(), 1, "the record is kept once, and this run's marker is not a crash");
        assert_eq!(after[0].time, other.started);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panic_and_its_stale_marker_make_one_record_and_the_panic_is_the_last_exit() {
        let dir = temp_dir("panic-stale");
        // the panic's record, written by the hook a few seconds into the run
        let started = marker(DEAD_PID).started;
        write_record(&dir, &record(started + 5)).unwrap();
        // and the marker the hook left, because the process died of the panic
        std::fs::write(dir.join(RUN_FILE), serde_json::to_vec(&marker(DEAD_PID)).unwrap()).unwrap();

        let records = pending(&dir);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].kind, Kind::Panic);
        assert_eq!(latest(&records).unwrap().kind.last_exit(), LastExit::Panic);

        // the next start writes nothing more for that run: still one record
        assert!(begin_run(&dir, &marker(std::process::id())).unwrap());
        let records = pending(&dir);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].kind, Kind::Panic);
        assert_eq!(std::fs::read_dir(dir.join(CRASH_DIR)).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_latest_record_is_the_later_one_and_at_the_same_time_the_more_severe() {
        let unknown = |time| CrashRecord { kind: Kind::Unknown, ..record(time) };
        let panicked = |time| record(time);
        let list = [unknown(10), panicked(10), unknown(11)];
        assert_eq!(latest(&list).unwrap().kind, Kind::Unknown);
        assert_eq!(latest(&list).unwrap().time, 11);
        let same = [unknown(10), panicked(10)];
        assert_eq!(latest(&same).unwrap().kind, Kind::Panic);
        assert!(latest(&[]).is_none());
    }

    #[test]
    fn a_pid_that_is_not_running_is_not_alive_and_ours_is() {
        assert!(!pid_alive(0));
        assert!(!pid_alive(u32::MAX));
        assert!(!pid_alive(DEAD_PID));
        if cfg!(unix) {
            assert!(pid_alive(std::process::id()));
        }
    }

    #[test]
    fn a_live_run_of_another_process_is_not_a_crash_and_is_not_replaced() {
        if !cfg!(unix) {
            return;
        }
        let dir = temp_dir("live");
        let mut child = std::process::Command::new("sleep").arg("30").spawn().expect("sleep");
        let live = marker(child.id());
        std::fs::write(dir.join(RUN_FILE), serde_json::to_vec(&live).unwrap()).unwrap();

        assert!(pending(&dir).is_empty(), "a running process is not a crash");
        // a second client on the folder does not take the marker, and is not recorded
        assert!(!begin_run(&dir, &marker(std::process::id())).unwrap());
        let still = read_marker(&dir.join(RUN_FILE)).unwrap();
        assert_eq!(still.pid, child.id());
        assert!(!dir.join(CRASH_DIR).exists(), "no false record was written");
        // nor does its clean exit remove the other run's marker
        end_run(&dir).unwrap();
        assert!(dir.join(RUN_FILE).exists());

        // once that process is gone, its marker is a stale run after all
        child.kill().unwrap();
        child.wait().unwrap();
        let after = pending(&dir);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].kind, Kind::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_marker_past_the_read_cap_is_not_read_and_counts_as_a_stale_run() {
        let dir = temp_dir("big-marker");
        std::fs::write(dir.join(RUN_FILE), vec![b' '; (MAX_READ as usize) + 10]).unwrap();
        let records = pending(&dir);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].time, 0, "no start time could be read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_commit_is_scrubbed_in_the_record() {
        let mut r = record(7);
        r.commit = "/home/jo/build".into();
        let homes = Homes::default();
        assert_eq!(r.scrubbed(&homes).commit, "~/build");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_reused_pid_is_not_the_marker_run() {
        // this process is alive and started before now, so a marker written now names it; a
        // marker written long before it started names a pid that was reused
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let pid = std::process::id();
        assert!(process_started(pid).is_some());
        assert!(marker_running(&RunMarker { started: now, pid, ..Default::default() }));
        assert!(!marker_running(&RunMarker { started: now - 1000, pid, ..Default::default() }));
    }

    #[test]
    fn a_seen_mark_hides_records_up_to_it_and_only_moves_forward() {
        let dir = temp_dir("seen");
        write_record(&dir, &record(1_799_999_100)).unwrap();
        assert_eq!(unseen(&dir).len(), 1);
        mark_seen(&dir, 1_799_999_100).unwrap();
        assert_eq!(seen_until(&dir), 1_799_999_100);
        assert!(unseen(&dir).is_empty(), "a dismissed record is not shown again");
        mark_seen(&dir, 1_799_999_000).unwrap();
        assert_eq!(seen_until(&dir), 1_799_999_100, "an older mark does not move it back");
        write_record(&dir, &record(1_799_999_200)).unwrap();
        assert_eq!(unseen(&dir).len(), 1, "a newer record is waiting");
        // the mark file is not a record
        assert_eq!(pending(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_folder_has_nothing_pending() {
        let dir = temp_dir("none").join("absent");
        assert!(pending(&dir).is_empty());
    }
}
