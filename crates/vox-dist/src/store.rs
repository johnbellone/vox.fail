//! The object store: downloaded files kept under their SHA-256, so a file that is the same in two
//! versions is downloaded once and linked into both (`docs/design/launcher.md`, "Game versions").
//!
//! [`Store::put`] hashes the bytes as it writes them to a temporary file, and renames the file
//! into place only when its size and hash are right. A failed write leaves nothing behind.
//! Installs link to objects, so an object must never be changed in place: every version that
//! links to it would change with it.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::{Error, FILE_MAX, is_hash};

/// Bytes are copied and hashed in pieces of this size, so a 1 GiB file is never held in memory.
const CHUNK: usize = 64 * 1024;

/// The objects under one launcher folder (`objects/<sha256>`).
#[derive(Debug)]
pub struct Store {
    objects: PathBuf,
}

impl Store {
    /// The store under `root`, made (with `root/objects`) if it is not there yet.
    pub fn open(root: &Path) -> Result<Store, Error> {
        let objects = root.join("objects");
        fs::create_dir_all(&objects)?;
        Ok(Store { objects })
    }

    /// Where the object `sha` is, or None if `sha` is not a hash (so it cannot name a file).
    pub fn object_path(&self, sha: &str) -> Option<PathBuf> {
        is_hash(sha).then(|| self.objects.join(sha))
    }

    /// Whether the object `sha` is here as a regular file of exactly `size` bytes. Its bytes are
    /// not read; an install hashes them when it links them.
    pub fn has(&self, sha: &str, size: u64) -> bool {
        let Some(path) = self.object_path(sha) else {
            return false;
        };
        // symlink_metadata, so a link in the store is not followed.
        matches!(fs::symlink_metadata(&path), Ok(m) if m.is_file() && m.len() == size)
    }

    /// Store the `size` bytes that `reader` gives as the object `sha`, and return its path.
    ///
    /// Fails, storing nothing, if `size` is over the file limit, the reader gives more or fewer
    /// than `size` bytes, or their hash is not `sha`.
    pub fn put(&self, sha: &str, size: u64, reader: impl Read) -> Result<PathBuf, Error> {
        let dest = self
            .object_path(sha)
            .ok_or_else(|| Error::Invalid(format!("{sha:?} is not a SHA-256 hash")))?;
        if size > FILE_MAX {
            return Err(Error::Limit(format!(
                "object {sha} is {size} bytes, the limit is {FILE_MAX}"
            )));
        }
        let tmp = self
            .objects
            .join(format!(".tmp-{sha}-{}-{}", std::process::id(), next_id()));
        let result = write_checked(&tmp, sha, size, reader).and_then(|()| {
            // A rename replaces an object already there (a damaged one, say) with the checked bytes.
            // Windows will not rename over a read-only file, so its flag is cleared first.
            clear_read_only(&dest)?;
            fs::rename(&tmp, &dest)?;
            sync_dir(&self.objects);
            Ok(dest)
        });
        if result.is_err() {
            // remove_path, not remove_file: the temporary file is read-only by now, which Windows
            // will not delete.
            let _ = remove_path(&tmp);
        }
        result
    }

    /// [`Store::put`] for bytes already in memory.
    pub fn put_bytes(&self, sha: &str, bytes: &[u8]) -> Result<PathBuf, Error> {
        self.put(sha, bytes.len() as u64, bytes)
    }

    /// Delete every object whose hash is not in `keep`, and every temporary file a `put` left.
    /// Returns how many things were removed.
    ///
    /// Call it when no `put` is running: a write in progress is a temporary file too.
    ///
    /// On Windows, deleting a version's links clears the read-only flag it shares with each
    /// object (see [`clear_read_only`]), so the objects kept are locked again here.
    pub fn remove_unreferenced(&self, keep: &HashSet<String>) -> Result<usize, Error> {
        let mut removed = 0;
        for entry in fs::read_dir(&self.objects)? {
            let entry = entry?;
            let name = entry.file_name();
            // Names that are neither objects nor temporary files are not ours to delete.
            let Some(name) = name.to_str() else {
                continue;
            };
            let stale_tmp = name.starts_with(".tmp-");
            if !stale_tmp && is_hash(name) && keep.contains(name) {
                // Best effort: an object that cannot be locked is still a good object, and an
                // install locks it again before it links it.
                let _ = lock_read_only(&entry.path());
                continue;
            }
            if !stale_tmp && !is_hash(name) {
                continue;
            }
            remove_path(&entry.path())?;
            removed += 1;
        }
        Ok(removed)
    }
}

/// Write `reader`'s bytes to `tmp` as they are hashed. Fails unless exactly `size` bytes came and
/// their hash is `sha`. The file is synced before the caller renames it.
fn write_checked(tmp: &Path, sha: &str, size: u64, reader: impl Read) -> Result<(), Error> {
    let mut file = File::create_new(tmp)?;
    let mut hasher = Sha256::new();
    // One byte past `size` is read, so a reader with too many bytes is seen as such.
    let mut limited = reader.take(size + 1);
    let mut buf = vec![0u8; CHUNK];
    let mut written: u64 = 0;
    loop {
        let n = read_some(&mut limited, &mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > size {
            return Err(Error::Invalid(format!(
                "object {sha} is more than {size} bytes"
            )));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])?;
    }
    if written != size {
        return Err(Error::Invalid(format!(
            "object {sha} is {written} bytes, expected {size}"
        )));
    }
    if to_hex(&hasher.finalize()) != sha {
        return Err(Error::Invalid(format!(
            "object {sha} does not match its hash"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Objects are plain files; the mode is set here so installs can link them as they are.
        file.set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    // Synced while still writable (a read-only file cannot be flushed on Windows), then locked.
    file.sync_all()?;
    // An object is read-only, so nothing can change it in place: an install links to it, and a
    // write through one link would change every version that shares it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o444))?;
    }
    #[cfg(not(unix))]
    {
        let mut perm = file.metadata()?.permissions();
        perm.set_readonly(true);
        file.set_permissions(perm)?;
    }
    Ok(())
}

/// Remove a file, a symlink (the link itself, not what it points at) or a folder tree. Nothing
/// there already is not an error.
pub(crate) fn remove_path(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            #[cfg(windows)]
            {
                clear_read_only_tree(p)?;
            }
            fs::remove_dir_all(p)
        }
        Ok(_) => remove_file_or_link(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// `remove_file`, and on Windows `remove_dir` when that fails: a symlink to a folder, or a
/// junction, is removed as a folder. `remove_dir` takes only the link, never what it points at.
fn remove_file_or_link(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        clear_read_only(p)?;
        fs::remove_file(p).or_else(|e| fs::remove_dir(p).map_err(|_| e))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(p)
    }
}

/// Clear the read-only flag on a regular file, so Windows lets it be deleted or renamed over. A
/// hard link shares its object's flag, so this also makes the object writable until it is stored
/// again. Links and folders are left alone. On unix, deleting or renaming needs write access to
/// the folder only, so nothing is done there.
#[cfg(windows)]
pub(crate) fn clear_read_only(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_file() && m.permissions().readonly() => {
            let mut perm = m.permissions();
            perm.set_readonly(false);
            // Through the path, which is a file here (a symlink was not matched above).
            fs::set_permissions(p, perm)
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub(crate) fn clear_read_only(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Set the read-only flag on a regular file that lacks it, the reverse of [`clear_read_only`]. A
/// hard link shares its object's flag, so locking a link locks the object and every other link.
/// Links and folders are left alone. Unix keeps objects read-only by mode, which deleting a link
/// never changes, so nothing is done there.
#[cfg(not(unix))]
pub(crate) fn lock_read_only(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_file() && !m.permissions().readonly() => {
            let mut perm = m.permissions();
            perm.set_readonly(true);
            fs::set_permissions(p, perm)
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
pub(crate) fn lock_read_only(_: &Path) -> io::Result<()> {
    Ok(())
}

/// [`clear_read_only`] for every file under `dir`, so `remove_dir_all` can delete them.
#[cfg(windows)]
fn clear_read_only_tree(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        // symlink_metadata: a link is not followed into what it points at.
        if fs::symlink_metadata(&p)?.is_dir() {
            clear_read_only_tree(&p)?;
        } else {
            clear_read_only(&p)?;
        }
    }
    Ok(())
}

/// Make the renames in `dir` durable. Best effort, on unix only: a folder cannot be synced on
/// Windows, and the files in it were already synced, so an error here is ignored.
pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// `read`, where a signal that interrupts the call is not an error.
pub(crate) fn read_some(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match r.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// SHA-256 of a file's bytes, read in pieces.
pub(crate) fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = read_some(&mut file, &mut buf)?;
        if n == 0 {
            return Ok(to_hex(&hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

/// Lowercase hex of `bytes`, the form every hash in the formats takes.
pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A number no other temporary name in this process has had.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A scratch folder for tests, removed when dropped.
#[cfg(test)]
pub(crate) struct TempDir(pub(crate) PathBuf);

#[cfg(test)]
impl TempDir {
    pub(crate) fn new(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "vox-dist-{tag}-{}-{}",
            std::process::id(),
            next_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256_hex;

    fn count(store: &Store) -> usize {
        fs::read_dir(&store.objects).unwrap().count()
    }

    #[test]
    fn put_good_bytes() {
        let dir = TempDir::new("put");
        let store = Store::open(&dir.0).unwrap();
        let bytes = b"hello vox";
        let sha = sha256_hex(bytes);
        let n = bytes.len() as u64;
        assert!(!store.has(&sha, n));
        let path = store.put(&sha, n, &bytes[..]).unwrap();
        assert_eq!(path, store.objects.join(&sha));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o444
            );
        }
        assert!(store.has(&sha, n));
        assert!(!store.has(&sha, n + 1));
        assert_eq!(count(&store), 1);

        let other = b"second";
        let sha2 = store.put_bytes(&sha256_hex(other), other).unwrap();
        assert_eq!(fs::read(sha2).unwrap(), other);
        assert_eq!(count(&store), 2);
    }

    #[test]
    fn put_wrong_hash_fails_and_leaves_no_temp() {
        let dir = TempDir::new("wronghash");
        let store = Store::open(&dir.0).unwrap();
        let bytes = b"hello vox";
        let other = sha256_hex(b"something else");
        assert!(store.put(&other, bytes.len() as u64, &bytes[..]).is_err());
        assert_eq!(count(&store), 0);
    }

    #[test]
    fn put_wrong_sizes_fail_and_leave_no_temp() {
        let dir = TempDir::new("sizes");
        let store = Store::open(&dir.0).unwrap();
        let bytes = b"hello vox";
        let sha = sha256_hex(bytes);
        let n = bytes.len() as u64;
        // The reader gives more bytes than the size says.
        let err = store.put(&sha, n - 1, &bytes[..]).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
        // The reader gives fewer bytes than the size says.
        let err = store.put(&sha, n + 1, &bytes[..]).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
        assert_eq!(count(&store), 0);
    }

    #[test]
    fn put_over_file_limit_is_refused() {
        let dir = TempDir::new("limit");
        let store = Store::open(&dir.0).unwrap();
        let sha = sha256_hex(b"x");
        let err = store.put(&sha, FILE_MAX + 1, &b"x"[..]).unwrap_err();
        assert!(matches!(err, Error::Limit(_)), "{err}");
        assert_eq!(count(&store), 0);
    }

    #[test]
    fn object_path_rejects_non_hash() {
        let dir = TempDir::new("path");
        let store = Store::open(&dir.0).unwrap();
        assert!(store.object_path("abc").is_none());
        assert!(
            store
                .object_path(&sha256_hex(b"x").to_uppercase())
                .is_none()
        );
        assert!(store.object_path("../../etc/passwd").is_none());
        assert!(store.object_path(&sha256_hex(b"x")).is_some());
    }

    #[test]
    fn put_over_a_read_only_object_replaces_it() {
        let dir = TempDir::new("replace");
        let store = Store::open(&dir.0).unwrap();
        let bytes = b"damaged then fixed";
        let sha = sha256_hex(bytes);
        let path = store.put_bytes(&sha, bytes).unwrap();
        // Replace it with damaged bytes that are read-only, as a stored object is.
        remove_path(&path).unwrap();
        fs::write(&path, b"damaged bytes").unwrap();
        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&path, perm).unwrap();
        store.put_bytes(&sha, bytes).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
    }

    #[cfg(windows)]
    #[test]
    fn remove_unreferenced_locks_the_objects_it_keeps() {
        let dir = TempDir::new("relock");
        let store = Store::open(&dir.0).unwrap();
        let path = store.put_bytes(&sha256_hex(b"aaa"), b"aaa").unwrap();
        // As if a link's deletion had cleared the flag the link shared with the object.
        clear_read_only(&path).unwrap();
        assert!(!fs::metadata(&path).unwrap().permissions().readonly());
        let keep: HashSet<String> = [sha256_hex(b"aaa")].into_iter().collect();
        assert_eq!(store.remove_unreferenced(&keep).unwrap(), 0);
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
    }

    #[test]
    fn remove_unreferenced_keeps_referenced_objects() {
        let dir = TempDir::new("gc");
        let store = Store::open(&dir.0).unwrap();
        let sa = store.put_bytes(&sha256_hex(b"aaa"), b"aaa").unwrap();
        let sb = store.put_bytes(&sha256_hex(b"bbb"), b"bbb").unwrap();
        let sc = store.put_bytes(&sha256_hex(b"ccc"), b"ccc").unwrap();
        fs::write(store.objects.join(".tmp-stale-1-1"), b"x").unwrap();

        // The objects are read-only; removing them must still work.
        assert!(fs::metadata(&sb).unwrap().permissions().readonly());
        let keep: HashSet<String> = [sha256_hex(b"aaa")].into_iter().collect();
        assert_eq!(store.remove_unreferenced(&keep).unwrap(), 3);
        assert!(sa.is_file());
        assert!(!sb.exists());
        assert!(!sc.exists());
        assert_eq!(count(&store), 1);
    }
}
