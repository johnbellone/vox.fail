//! The launcher's downloads: the signed index, a version's manifest, and the files it lists.
//!
//! Everything here is plain functions over a base URL, a release key and two folders, so the
//! tests can run them against a small local server. The Tauri commands in `lib.rs` only call
//! them. The formats and every check on them are in `vox-dist`; this module does the network
//! work, with a hard cap on every read, and keeps the folders (`objects/`, `versions/`,
//! `manifests/`) tidy after an install.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use serde::Serialize;
use vox_dist::store::Store;
use vox_dist::{
    INDEX_MAX, Index, MANIFEST_MAX, Manifest, Platform, VerifyingKey, Version, install,
    valid_version_id, verifying_key_from_hex,
};

/// Where the downloads and the directory's `/api/version` are.
const BASE: &str = "https://vox.fail";

/// What a build without a release key says. Every install and refresh stops there.
pub const NO_KEY: &str = "this build has no release key";

/// The signature file is 128 hex digits and a line ending; this is more than enough.
const SIG_MAX: usize = 200;
/// `/api/version` is `{protocol, current}`.
const VERSION_JSON_MAX: usize = 4096;
/// How long a document or the connection may take. Objects get more, by size (see `get_object`).
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long `/api/version` may take. The directory's container may be asleep; the page then shows
/// the protocol as unknown rather than wait for it.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// The slowest link an object download is still expected to finish on, in bytes a second.
const SLOWEST_BYTES_PER_SEC: u64 = 256 * 1024;
/// `index.json` is uploaded just before its signature (docs/design/launcher.md), so a read in
/// between fails the check; waiting this long and reading both again gets a matching pair.
const RETRY_WAIT: Duration = Duration::from_secs(3);

/// Where to download from and which key to trust.
pub struct Dl {
    base: String,
    key: VerifyingKey,
    /// Whether `http://127.0.0.1` and `http://localhost` are allowed (debug builds and tests).
    allow_local: bool,
    /// The wait before the second try after a signature failure; a field so tests need not wait.
    pub retry_wait: Duration,
}

/// The folders under the launcher's data folder.
pub struct Dirs {
    root: PathBuf,
}

impl Dirs {
    pub fn new(root: PathBuf) -> Dirs {
        Dirs { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }

    fn manifests(&self) -> PathBuf {
        self.root.join("manifests")
    }

    fn manifest_file(&self, id: &str) -> PathBuf {
        self.manifests().join(format!("{id}.json"))
    }

    fn last_file(&self) -> PathBuf {
        self.manifests().join("last.txt")
    }

    /// The `generated` of the newest index accepted so far.
    fn generation_file(&self) -> PathBuf {
        self.manifests().join("index-generated.txt")
    }
}

/// Sent to the page as `install-progress` after each file.
#[derive(Clone, Serialize, Debug, PartialEq, Eq)]
pub struct Progress {
    pub version: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

/// What `versions_state` answers: what the channel offers and what is on disk.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct VersionsState {
    pub channel: String,
    pub version: Option<VersionInfo>,
    pub installed: Vec<String>,
    pub current_installed: bool,
    pub server_protocol: Option<u32>,
    pub compatible: Option<bool>,
    pub error: Option<String>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    pub id: String,
    pub protocol: u32,
}

/// Channel names are 1 to 32 of `a-z`, `0-9` and `-`, as in the index.
pub fn valid_channel(name: &str) -> Result<(), String> {
    let ok = (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err("a channel name is 1 to 32 of a-z, 0-9 and -".to_string())
    }
}

/// Whether `url` may be fetched: https to any host, or in debug builds plain http to the loopback
/// address a test server runs on. The URL is parsed, not matched by its start: a prefix match
/// would take `http://127.0.0.1:1@evil.example/` (host `evil.example`) for a local address.
pub(crate) fn url_ok(url: &str, allow_local: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => true,
        // `host_str` keeps the brackets of an IPv6 address.
        "http" => {
            allow_local
                && matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
                && parsed.username().is_empty()
                && parsed.password().is_none()
        }
        _ => false,
    }
}

/// The base URL and key for this build. A release build has the key it was built with
/// (`VOX_RELEASE_PUBKEY` at build time) and vox.fail; a debug build also reads `VOX_DL_BASE` and
/// `VOX_RELEASE_PUBKEY` at run time, for local testing. A release build ignores both, so nothing
/// in a player's environment can point it at another server or key.
pub fn config() -> Result<Dl, String> {
    let base = base_url();
    let mut key_hex = option_env!("VOX_RELEASE_PUBKEY").map(str::to_string);
    #[cfg(debug_assertions)]
    {
        if let Ok(k) = std::env::var("VOX_RELEASE_PUBKEY") {
            key_hex = Some(k);
        }
    }
    let key_hex = key_hex
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| NO_KEY.to_string())?;
    let key = verifying_key_from_hex(&key_hex).map_err(|e| format!("the release key: {e}"))?;
    Dl::new(&base, key, cfg!(debug_assertions))
}

/// The server's address: vox.fail, or in a debug build `VOX_DL_BASE`. The sign-in (`account`)
/// reads it from here too, so one setting points the launcher at a local server.
pub fn base_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(b) = std::env::var("VOX_DL_BASE") {
        return b;
    }
    BASE.to_string()
}

/// Why a read of the index failed: the network (no retry) or its signature check (one retry).
enum IndexError {
    Net(String),
    Bad(vox_dist::Error),
}

impl Dl {
    pub fn new(base: &str, key: VerifyingKey, allow_local: bool) -> Result<Dl, String> {
        let base = base.trim_end_matches('/').to_string();
        if !url_ok(&base, allow_local) {
            return Err("downloads must come from an https address".to_string());
        }
        Ok(Dl {
            base,
            key,
            allow_local,
            retry_wait: RETRY_WAIT,
        })
    }

    fn client(&self) -> Result<Client, String> {
        let allow_local = self.allow_local;
        // A redirect may not leave https (or the loopback address a test uses).
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 3 {
                attempt.error("too many redirects")
            } else if url_ok(attempt.url().as_str(), allow_local) {
                attempt.follow()
            } else {
                attempt.error("a redirect left https")
            }
        });
        let mut builder = Client::builder()
            .connect_timeout(TIMEOUT)
            // The blocking client's default total timeout is 30 s; each request sets its own.
            .timeout(None::<Duration>)
            .redirect(policy);
        if self.allow_local && !self.base.starts_with("https://") {
            // A proxy setting must not stand between the launcher and a local test server.
            builder = builder.no_proxy();
        }
        builder.build().map_err(|e| format!("http client: {e}"))
    }

    fn get(&self, client: &Client, path: &str, timeout: Duration) -> Result<Response, String> {
        let response = client
            .get(format!("{}{path}", self.base))
            .timeout(timeout)
            .send()
            .map_err(|e| format!("could not fetch {path}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("{path}: the server answered {}", response.status()));
        }
        Ok(response)
    }

    /// A small document, read up to `max` bytes. One byte more is read to tell "exactly `max`"
    /// from "too long", so a server cannot make the launcher hold an unbounded body.
    fn get_capped(&self, client: &Client, path: &str, max: usize) -> Result<Vec<u8>, String> {
        self.get_capped_within(client, path, max, TIMEOUT)
    }

    fn get_capped_within(
        &self,
        client: &Client,
        path: &str,
        max: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let response = self.get(client, path, timeout)?;
        let mut bytes = Vec::new();
        response
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("could not read {path}: {e}"))?;
        if bytes.len() > max {
            return Err(format!("{path} is longer than {max} bytes"));
        }
        Ok(bytes)
    }

    fn fetch_index_once(&self, client: &Client) -> Result<Index, IndexError> {
        let bytes = self
            .get_capped(client, "/dl/index.json", INDEX_MAX)
            .map_err(IndexError::Net)?;
        let sig = self
            .get_capped(client, "/dl/index.json.sig", SIG_MAX)
            .map_err(IndexError::Net)?;
        let sig = String::from_utf8(sig).map_err(|_| {
            IndexError::Bad(vox_dist::Error::Signature(
                "index.json.sig is not text".to_string(),
            ))
        })?;
        Index::parse_verified(&bytes, &sig, &self.key).map_err(IndexError::Bad)
    }

    /// The signed index, refused if it is older than one this launcher has already accepted (see
    /// `accept_generation`). On a signature failure it waits and reads both files once more (they
    /// are uploaded one after the other), then gives up.
    pub fn fetch_index(&self, dirs: &Dirs) -> Result<Index, String> {
        let client = self.client()?;
        let mut result = self.fetch_index_once(&client);
        if matches!(result, Err(IndexError::Bad(vox_dist::Error::Signature(_)))) {
            std::thread::sleep(self.retry_wait);
            result = self.fetch_index_once(&client);
        }
        let index = result.map_err(|e| match e {
            IndexError::Net(msg) => msg,
            IndexError::Bad(e) => format!("the version index was refused: {e}"),
        })?;
        accept_generation(dirs, index.generated)?;
        Ok(index)
    }

    /// The protocol the worlds speak, from the directory. An error means "unknown"; the caller
    /// does not stop play for it.
    pub fn fetch_protocol(&self) -> Result<u32, String> {
        let client = self.client()?;
        let bytes =
            self.get_capped_within(&client, "/api/version", VERSION_JSON_MAX, VERSION_TIMEOUT)?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("/api/version: {e}"))?;
        value
            .get("protocol")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .ok_or_else(|| "/api/version has no protocol".to_string())
    }

    fn fetch_manifest(
        &self,
        client: &Client,
        version: &Version,
        platform: Platform,
    ) -> Result<(Manifest, Vec<u8>), String> {
        let pinned = version
            .platform(platform)
            .ok_or_else(|| no_build(platform))?;
        let path = format!("/dl/v/{}/{}.json", version.id, platform.as_str());
        let bytes = self.get_capped(client, &path, MANIFEST_MAX)?;
        let manifest = Manifest::parse(&bytes, pinned, &version.id, platform)
            .map_err(|e| format!("the manifest was refused: {e}"))?;
        Ok((manifest, bytes))
    }

    /// Streams one object into the store, which checks its size and hash as it goes.
    fn fetch_object(
        &self,
        client: &Client,
        store: &Store,
        sha: &str,
        size: u64,
    ) -> Result<(), String> {
        if !vox_dist::is_hash(sha) {
            return Err("a file is not named by a hash".to_string());
        }
        // A total timeout for the whole body: 30 s and more for a larger file, since the blocking
        // client has no per-read timeout.
        let timeout = TIMEOUT + Duration::from_secs(size / SLOWEST_BYTES_PER_SEC);
        let response = self.get(client, &format!("/dl/o/{sha}"), timeout)?;
        store
            .put(sha, size, response)
            .map(|_| ())
            .map_err(|e| format!("a downloaded file was refused: {e}"))
    }
}

fn no_build(platform: Platform) -> String {
    format!("this version has no build for {}", platform.as_str())
}

/// The version a channel points at, if it has a build for `platform`.
pub fn channel_version<'a>(
    index: &'a Index,
    channel: &str,
    platform: Platform,
) -> Result<&'a Version, String> {
    let version = index
        .channel(channel)
        .ok_or_else(|| format!("there is no {channel} channel"))?;
    if version.platform(platform).is_none() {
        return Err(no_build(platform));
    }
    Ok(version)
}

/// What the page shows for a channel. Network failures go in `error`, so the page still lists
/// what is installed.
pub fn state(
    dl: Result<&Dl, String>,
    dirs: &Dirs,
    channel: &str,
    platform: Platform,
) -> VersionsState {
    let mut state = VersionsState {
        channel: channel.to_string(),
        version: None,
        installed: install::installed(&dirs.versions()),
        current_installed: false,
        server_protocol: None,
        compatible: None,
        error: None,
    };
    let dl = match dl {
        Ok(dl) => dl,
        Err(e) => {
            state.error = Some(e);
            return state;
        }
    };
    // The index first: `/api/version` may wake a sleeping container, and the page should not wait
    // for that before it knows the channel.
    let found = dl.fetch_index(dirs).and_then(|index| {
        channel_version(&index, channel, platform).map(|v| (v.id.clone(), v.protocol))
    });
    state.server_protocol = dl.fetch_protocol().ok();
    match found {
        Ok((id, protocol)) => {
            // A version with no kept manifest cannot start (`load_installed`), so it is not
            // offered as Play.
            state.current_installed =
                install::is_installed(&dirs.versions(), &id) && dirs.manifest_file(&id).is_file();
            state.compatible = state.server_protocol.map(|p| p == protocol);
            state.version = Some(VersionInfo { id, protocol });
        }
        Err(e) => state.error = Some(e),
    }
    state
}

/// Installs `id` from the index for `platform`: its manifest, every file not already in the
/// store, then the version folder. Calls `progress` after each file. Then tidies up: keeps the
/// new version and the one last started, drops older ones and their manifests, and drops store
/// objects no kept manifest lists. Returns a note if only the tidying failed (the version is
/// installed then).
pub fn install_version(
    dl: &Dl,
    dirs: &Dirs,
    index: &Index,
    id: &str,
    platform: Platform,
    progress: &dyn Fn(Progress),
) -> Result<Option<String>, String> {
    let version = index
        .version(id)
        .ok_or_else(|| format!("{id} is not in the index"))?;
    let client = dl.client()?;
    let (manifest, manifest_bytes) = dl.fetch_manifest(&client, version, platform)?;
    let store = Store::open(dirs.root()).map_err(|e| format!("the download folder: {e}"))?;
    let total = manifest.total_size();
    let mut done = 0u64;
    for file in &manifest.files {
        if !store.has(&file.sha256, file.size) {
            dl.fetch_object(&client, &store, &file.sha256, file.size)?;
        }
        done += file.size;
        progress(Progress {
            version: id.to_string(),
            done_bytes: done,
            total_bytes: total,
        });
    }
    install::install(&store, &dirs.versions(), &manifest)
        .map_err(|e| format!("could not install {id}: {e}"))?;
    // Kept so a later start finds the entry, and so tidying knows which objects are in use.
    fs::create_dir_all(dirs.manifests()).map_err(|e| format!("the manifest folder: {e}"))?;
    write_replacing(&dirs.manifest_file(id), &manifest_bytes)
        .map_err(|e| format!("could not keep the manifest: {e}"))?;
    Ok(tidy(dirs, &store, id).err())
}

/// Writes `bytes` to a temporary file beside `path`, then renames it over, so a reader sees the
/// old file or the new one. The temporary name is unique to this process and call, so two writers
/// of the same file (the index check and a start can both run) never share one temporary file.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// The `generated` of the newest index accepted so far; 0 if there is none, or the file cannot be
/// read (the next accepted index then sets it again).
fn index_generation(dirs: &Dirs) -> u64 {
    fs::read_to_string(dirs.generation_file())
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Refuses an index older than the newest one accepted, so an old signed index replayed from the
/// edge cannot point a channel back at an older version. Equal is accepted: the same index may be
/// read again. A newer one is recorded, and if that fails the index is refused, because the record
/// is what protects the next read.
fn accept_generation(dirs: &Dirs, generated: u64) -> Result<(), String> {
    let seen = index_generation(dirs);
    if generated < seen {
        return Err("the download index is older than one already seen".to_string());
    }
    if generated > seen {
        fs::create_dir_all(dirs.manifests()).map_err(|e| format!("the manifest folder: {e}"))?;
        write_replacing(&dirs.generation_file(), generated.to_string().as_bytes())
            .map_err(|e| format!("could not record the index's age: {e}"))?;
    }
    Ok(())
}

/// The id of the version started last, if one was and it is a valid id.
pub fn last_started(dirs: &Dirs) -> Option<String> {
    let text = fs::read_to_string(dirs.last_file()).ok()?;
    let id = text.trim();
    valid_version_id(id).then(|| id.to_string())
}

/// Records the version just started, so the next install keeps it for rollback.
pub fn record_started(dirs: &Dirs, id: &str) -> Result<(), String> {
    if !valid_version_id(id) {
        return Err("not a version id".to_string());
    }
    fs::create_dir_all(dirs.manifests()).map_err(|e| e.to_string())?;
    write_replacing(&dirs.last_file(), id.as_bytes()).map_err(|e| e.to_string())
}

/// Removes every version but `new_id` and the last started one, the manifests of the removed
/// ones, and the objects no kept manifest lists.
fn tidy(dirs: &Dirs, store: &Store, new_id: &str) -> Result<(), String> {
    let mut keep = vec![new_id.to_string()];
    if let Some(last) = last_started(dirs)
        && last != new_id
    {
        keep.push(last);
    }
    let keep_refs: Vec<&str> = keep.iter().map(String::as_str).collect();
    install::prune(&dirs.versions(), &keep_refs)
        .map_err(|e| format!("removing old versions: {e}"))?;
    if let Ok(entries) = fs::read_dir(dirs.manifests()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json")
                && valid_version_id(id)
                && !keep.iter().any(|k| k == id)
            {
                let _ = fs::remove_file(entry.path());
            } else if name.ends_with(".tmp")
                // a temporary file left by a write that died; installs run one at a time and
                // only an hour-old one is taken, so a write in progress is never touched
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let mut hashes = HashSet::new();
    for id in &keep {
        let manifest = fs::read(dirs.manifest_file(id))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok());
        if let Some(manifest) = manifest {
            hashes.extend(manifest.files.into_iter().map(|f| f.sha256));
        }
    }
    store
        .remove_unreferenced(&hashes)
        .map_err(|e| format!("removing unused files: {e}"))?;
    Ok(())
}

/// The kept manifest of an installed version, checked again against what the index pins. Fails
/// if the version is not installed, so a start never runs a half install.
pub fn load_installed(
    dirs: &Dirs,
    index: &Index,
    id: &str,
    platform: Platform,
) -> Result<Manifest, String> {
    if !install::is_installed(&dirs.versions(), id) {
        return Err(format!("{id} is not installed"));
    }
    let version = index
        .version(id)
        .ok_or_else(|| format!("{id} is not in the index"))?;
    let pinned = version
        .platform(platform)
        .ok_or_else(|| no_build(platform))?;
    let bytes = fs::read(dirs.manifest_file(id)).map_err(|_| format!("{id} is not installed"))?;
    Manifest::parse(&bytes, pinned, id, platform).map_err(|e| format!("the kept manifest: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    const ENTRY: &[u8] = b"#!/bin/sh\necho vox\n";
    const DATA: &[u8] = b"{\"blocks\":[]}\n";
    const ID: &str = "v0.3.0";

    type Routes = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    /// A folder under the system's temporary folder, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "vox-launcher-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A tiny HTTP/1.1 server on 127.0.0.1 that answers from a table and records each path.
    struct Server {
        base: String,
        routes: Routes,
        hits: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        fn start(routes: HashMap<String, Vec<u8>>) -> Server {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let routes: Routes = Arc::new(Mutex::new(routes));
            let hits = Arc::new(Mutex::new(Vec::new()));
            let (r, h) = (routes.clone(), hits.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (r, h) = (r.clone(), h.clone());
                    std::thread::spawn(move || answer(stream, &r, &h));
                }
            });
            Server { base, routes, hits }
        }

        fn hits_on(&self, prefix: &str) -> usize {
            lock(&self.hits)
                .iter()
                .filter(|p| p.starts_with(prefix))
                .count()
        }

        fn set(&self, path: &str, body: Vec<u8>) {
            lock(&self.routes).insert(path.to_string(), body);
        }
    }

    fn answer(stream: std::net::TcpStream, routes: &Routes, hits: &Mutex<Vec<String>>) {
        let mut reader = BufReader::new(&stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            return;
        }
        // Read the headers through the blank line.
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line == "\r\n" => break,
                Ok(_) => {}
            }
        }
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        lock(hits).push(path.clone());
        let body = lock(routes).get(&path).cloned();
        let mut out = &stream;
        let _ = match body {
            Some(body) => {
                let _ = write!(
                    out,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                out.write_all(&body)
            }
            None => write!(
                out,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        };
    }

    /// The manifest of the one linux-x64 version: an executable entry and a data file.
    fn manifest_bytes() -> Vec<u8> {
        let (entry_sha, data_sha) = (vox_dist::sha256_hex(ENTRY), vox_dist::sha256_hex(DATA));
        serde_json::to_vec(&serde_json::json!({
            "schema": 1, "version": ID, "platform": "linux-x64", "entry": "vox-client",
            "files": [
                { "path": "vox-client", "sha256": entry_sha, "size": ENTRY.len(), "exec": true },
                { "path": "data/blocks.json", "sha256": data_sha, "size": DATA.len(), "exec": false },
            ],
        }))
        .unwrap()
    }

    /// An index dated `generated`, with stable pointing at the version whose manifest is `manifest`.
    fn index_doc(generated: u64, manifest: &[u8]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "schema": 1, "generated": generated,
            "channels": { "stable": ID },
            "versions": [{
                "id": ID, "protocol": 14, "released": 1795700000,
                "platforms": { "linux-x64": {
                    "sha256": vox_dist::sha256_hex(manifest), "size": manifest.len() } },
            }],
        }))
        .unwrap()
    }

    /// The release tree for one linux-x64 version: its index, manifest, objects and the API answer.
    fn tree() -> HashMap<String, Vec<u8>> {
        let (entry_sha, data_sha) = (vox_dist::sha256_hex(ENTRY), vox_dist::sha256_hex(DATA));
        let manifest = manifest_bytes();
        let index = index_doc(1795700000, &manifest);
        let sig = hex(&signing_key().sign(&index).to_bytes());
        HashMap::from([
            ("/dl/index.json".to_string(), index),
            ("/dl/index.json.sig".to_string(), sig.into_bytes()),
            (format!("/dl/v/{ID}/linux-x64.json"), manifest),
            (format!("/dl/o/{entry_sha}"), ENTRY.to_vec()),
            (format!("/dl/o/{data_sha}"), DATA.to_vec()),
            (
                "/api/version".to_string(),
                br#"{"protocol":14,"current":"v0.3.0"}"#.to_vec(),
            ),
        ])
    }

    fn dl_for(server: &Server) -> Dl {
        let mut dl = Dl::new(&server.base, signing_key().verifying_key(), true).unwrap();
        dl.retry_wait = Duration::ZERO;
        dl
    }

    fn install_stable(dl: &Dl, dirs: &Dirs) -> Result<Option<String>, String> {
        let index = dl.fetch_index(dirs)?;
        install_version(dl, dirs, &index, ID, Platform::LinuxX64, &|_| {})
    }

    #[test]
    fn installs_a_version_and_finds_its_entry() {
        let server = Server::start(tree());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let dl = dl_for(&server);
        let progress = Mutex::new(Vec::new());
        let index = dl.fetch_index(&dirs).unwrap();
        let note = install_version(&dl, &dirs, &index, ID, Platform::LinuxX64, &|p| {
            lock(&progress).push(p)
        })
        .unwrap();
        assert_eq!(note, None);
        assert!(install::is_installed(&dirs.versions(), ID));
        let manifest = load_installed(&dirs, &index, ID, Platform::LinuxX64).unwrap();
        let entry = install::entry_path(&dirs.versions(), &manifest).unwrap();
        assert!(entry.is_file(), "no entry at {}", entry.display());
        assert_eq!(fs::read(&entry).unwrap(), ENTRY);
        let progress = lock(&progress);
        assert_eq!(progress.len(), 2);
        let total = (ENTRY.len() + DATA.len()) as u64;
        assert_eq!(progress[1].done_bytes, total);
        assert_eq!(progress[1].total_bytes, total);
        assert_eq!(server.hits_on("/dl/o/"), 2);
    }

    #[test]
    fn a_second_install_downloads_no_object() {
        let server = Server::start(tree());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let dl = dl_for(&server);
        install_stable(&dl, &dirs).unwrap();
        install_stable(&dl, &dirs).unwrap();
        assert_eq!(server.hits_on("/dl/o/"), 2);
        assert!(install::is_installed(&dirs.versions(), ID));
    }

    #[test]
    fn a_tampered_object_fails_and_leaves_the_version_uninstalled() {
        let server = Server::start(tree());
        // Same length, other bytes: only the hash check can catch it.
        let mut bad = ENTRY.to_vec();
        bad[0] ^= 1;
        server.set(&format!("/dl/o/{}", vox_dist::sha256_hex(ENTRY)), bad);
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let err = install_stable(&dl_for(&server), &dirs).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert!(!install::is_installed(&dirs.versions(), ID));
        assert!(install::installed(&dirs.versions()).is_empty());
        assert!(!dirs.manifest_file(ID).exists());
    }

    #[test]
    fn a_bad_signature_fails_after_one_retry() {
        let server = Server::start(tree());
        let other = hex(&signing_key().sign(b"something else").to_bytes());
        server.set("/dl/index.json.sig", other.into_bytes());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let err = dl_for(&server).fetch_index(&dirs).unwrap_err();
        assert!(err.contains("signature"), "{err}");
        assert_eq!(
            server.hits_on("/dl/index.json"),
            4,
            "two tries, two files each"
        );
    }

    #[test]
    fn a_signature_that_arrives_late_is_accepted_on_the_retry() {
        let server = Server::start(tree());
        let good = lock(&server.routes)["/dl/index.json.sig"].clone();
        server.set("/dl/index.json.sig", b"00".to_vec());
        let mut dl = dl_for(&server);
        let routes = server.routes.clone();
        // The first try reads the bad signature; put the right one up before the second.
        let fixer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            lock(&routes).insert("/dl/index.json.sig".to_string(), good);
        });
        dl.retry_wait = Duration::from_millis(400);
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        assert!(dl.fetch_index(&dirs).is_ok());
        fixer.join().unwrap();
    }

    #[test]
    fn an_index_over_the_cap_is_refused() {
        let server = Server::start(tree());
        server.set("/dl/index.json", vec![b' '; INDEX_MAX + 1]);
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let err = dl_for(&server).fetch_index(&dirs).unwrap_err();
        assert!(err.contains("longer than"), "{err}");
    }

    #[test]
    fn an_index_older_than_one_seen_is_refused() {
        let server = Server::start(tree());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let dl = dl_for(&server);
        let manifest = manifest_bytes();
        let serve = |generated: u64| {
            let index = index_doc(generated, &manifest);
            let sig = hex(&signing_key().sign(&index).to_bytes());
            server.set("/dl/index.json", index);
            server.set("/dl/index.json.sig", sig.into_bytes());
        };
        serve(100);
        dl.fetch_index(&dirs).unwrap();
        serve(99);
        let err = dl.fetch_index(&dirs).unwrap_err();
        assert!(err.contains("older than one already seen"), "{err}");
        serve(100);
        dl.fetch_index(&dirs).unwrap();
        serve(101);
        dl.fetch_index(&dirs).unwrap();
        assert_eq!(index_generation(&dirs), 101);
    }

    #[test]
    fn tidying_drops_old_manifests_and_unused_objects() {
        let server = Server::start(tree());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        fs::create_dir_all(dirs.manifests()).unwrap();
        fs::write(dirs.manifest_file("v0.0.9"), b"{}").unwrap();
        let stray = tmp.0.join("objects").join("a".repeat(64));
        fs::create_dir_all(tmp.0.join("objects")).unwrap();
        fs::write(&stray, b"x").unwrap();
        install_stable(&dl_for(&server), &dirs).unwrap();
        assert!(!dirs.manifest_file("v0.0.9").exists());
        assert!(!stray.exists());
        assert!(dirs.manifest_file(ID).exists());
        assert!(
            Store::open(dirs.root())
                .unwrap()
                .has(&vox_dist::sha256_hex(ENTRY), ENTRY.len() as u64)
        );
    }

    #[test]
    fn the_last_started_version_is_recorded_and_checked() {
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        assert_eq!(last_started(&dirs), None);
        record_started(&dirs, ID).unwrap();
        assert_eq!(last_started(&dirs).as_deref(), Some(ID));
        assert!(record_started(&dirs, "../x").is_err());
        fs::write(dirs.last_file(), b"not an id").unwrap();
        assert_eq!(last_started(&dirs), None);
    }

    #[test]
    fn state_reports_the_channel_and_the_worlds_protocol() {
        let server = Server::start(tree());
        let tmp = TempDir::new();
        let dirs = Dirs::new(tmp.0.clone());
        let dl = dl_for(&server);
        let before = state(Ok(&dl), &dirs, "stable", Platform::LinuxX64);
        assert_eq!(
            before.version,
            Some(VersionInfo {
                id: ID.into(),
                protocol: 14
            })
        );
        assert_eq!(before.server_protocol, Some(14));
        assert_eq!(before.compatible, Some(true));
        assert!(!before.current_installed);
        assert_eq!(before.error, None);
        install_stable(&dl, &dirs).unwrap();
        let after = state(Ok(&dl), &dirs, "stable", Platform::LinuxX64);
        assert!(after.current_installed);
        assert_eq!(after.installed, vec![ID.to_string()]);
        // Without the kept manifest a start would fail, so the page must offer Install.
        fs::remove_file(dirs.manifest_file(ID)).unwrap();
        assert!(!state(Ok(&dl), &dirs, "stable", Platform::LinuxX64).current_installed);

        server.set(
            "/api/version",
            br#"{"protocol":15,"current":null}"#.to_vec(),
        );
        assert_eq!(
            state(Ok(&dl), &dirs, "stable", Platform::LinuxX64).compatible,
            Some(false)
        );
        // Offline or broken: unknown, not incompatible.
        server.set("/api/version", b"not json".to_vec());
        let unknown = state(Ok(&dl), &dirs, "stable", Platform::LinuxX64);
        assert_eq!((unknown.server_protocol, unknown.compatible), (None, None));
        assert_eq!(unknown.error, None);

        let missing = state(Ok(&dl), &dirs, "beta", Platform::LinuxX64);
        assert!(missing.error.unwrap().contains("no beta channel"));
        let no_key = state(Err(NO_KEY.to_string()), &dirs, "stable", Platform::LinuxX64);
        assert_eq!(no_key.error.as_deref(), Some(NO_KEY));
    }

    #[test]
    fn only_https_or_local_test_addresses_are_allowed() {
        let key = signing_key().verifying_key();
        assert!(Dl::new("https://vox.fail", key, false).is_ok());
        assert!(Dl::new("http://vox.fail", key, true).is_err());
        assert!(Dl::new("http://127.0.0.1:8080", key, false).is_err());
        assert!(Dl::new("http://127.0.0.1:8080", key, true).is_ok());
        assert!(Dl::new("http://localhost", key, true).is_ok());
        assert!(Dl::new("http://localhost.evil.example", key, true).is_err());
        assert!(Dl::new("http://127.0.0.1.evil.example", key, true).is_err());
        assert!(Dl::new("http://127.0.0.1:1@evil.example/", key, true).is_err());
        assert!(Dl::new("http://user@127.0.0.1:8080", key, true).is_err());
        assert!(Dl::new("http://[::1]:8080", key, true).is_ok());
        assert!(Dl::new("https://evil.example", key, false).is_ok());
        assert!(Dl::new("ftp://127.0.0.1", key, true).is_err());
    }

    #[test]
    fn channel_names_are_checked() {
        for ok in ["stable", "beta", "a-1", &"a".repeat(32)] {
            assert!(valid_channel(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Stable", "a b", "a/b", "a_b", &"a".repeat(33)] {
            assert!(valid_channel(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn two_writers_of_one_file_both_succeed_and_it_keeps_one_value() {
        let dir = TempDir::new();
        let path = dir.0.join("last");
        let (a, b): (&[u8], &[u8]) = (b"first-version", b"second-version");
        let writers: Vec<_> = [a, b]
            .into_iter()
            .map(|bytes| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        write_replacing(&path, bytes).expect("write_replacing");
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let kept = fs::read(&path).unwrap();
        assert!(kept == a || kept == b, "{kept:?}");
        // Nothing is left behind: every temporary file was renamed over the target.
        let stray: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| n != "last")
            .collect();
        assert!(stray.is_empty(), "{stray:?}");
    }
}
