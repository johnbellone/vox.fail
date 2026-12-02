//! Installing a version: its files from the object store into `versions/<id>`, all at once.
//!
//! The layout is the launcher's (`docs/design/launcher.md`, "Install layout"): `versions/<id>/`
//! holds the files and `versions/<id>.ok` is written last. A version counts as installed only
//! when both are there, so a version that was half copied is never run. An install is staged in
//! `versions/.<id>.tmp` and renamed into place; a staging folder left by an earlier run is
//! replaced. A version it replaces is kept as `versions/.<id>.old` until the new one is in place.
//!
//! Every function takes `versions`, the folder that holds the versions, and refuses a version id
//! that is not [`valid_version_id`](crate::valid_version_id).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::manifest::Manifest;
use crate::store::{self, Store};
use crate::{Error, path, valid_version_id};

/// `versions/<id>.ok`, the marker written after every file is in place.
fn ok_path(versions: &Path, id: &str) -> PathBuf {
    versions.join(format!("{id}.ok"))
}

fn checked_id(id: &str) -> Result<(), Error> {
    if valid_version_id(id) {
        Ok(())
    } else {
        Err(Error::Invalid(format!("{id:?} is not a version id")))
    }
}

/// `base` with a relative POSIX path added one component at a time.
fn join_components(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |p, c| p.join(c))
}

/// Install `m` as `versions/<m.version>` from the objects in `store`, and return that folder.
///
/// `m` must come from [`Manifest::parse`]: the set-level rules (no two paths equal ignoring case,
/// no file under another file) are checked there, and not again here. Callers must not run
/// `install` and [`prune`] at the same time, nor two installs; the launcher runs one at a time.
///
/// Fails, leaving the version it replaces (if any) as it was, if the id is not valid, an object is
/// missing or not the size the manifest says, a path is refused, or a file's bytes do not hash to
/// what the manifest says (a damaged store). An install of an id that is already there replaces it.
pub fn install(store: &Store, versions: &Path, m: &Manifest) -> Result<PathBuf, Error> {
    let id = m.version.as_str();
    checked_id(id)?;
    // Check every object before touching the disk, so a missing one leaves nothing behind.
    for f in &m.files {
        path::check(&f.path)?;
        if !store.has(&f.sha256, f.size) {
            return Err(Error::Invalid(format!(
                "{:?}: object {} is missing or is not {} bytes",
                f.path, f.sha256, f.size
            )));
        }
    }

    fs::create_dir_all(versions)?;
    let staging = versions.join(format!(".{id}.tmp"));
    let dest = versions.join(id);
    let backup = versions.join(format!(".{id}.old"));
    let result =
        stage(store, &staging, m).and_then(|()| swap_in(versions, id, &staging, &dest, &backup));
    if result.is_err() {
        let _ = store::remove_path(&staging);
    }
    result.map(|()| dest)
}

/// Put the staged folder at `dest`, keeping the version it replaces at `backup` until the new one
/// is in place with its marker. On failure the old version is back, with its marker.
fn swap_in(
    versions: &Path,
    id: &str,
    staging: &Path,
    dest: &Path,
    backup: &Path,
) -> Result<(), Error> {
    store::remove_path(backup)?;
    let had_old = fs::symlink_metadata(dest).is_ok();
    if had_old {
        fs::rename(dest, backup)?;
    }
    // The marker goes first, so a version half replaced is not listed as installed.
    let swapped = store::remove_path(&ok_path(versions, id))
        .and_then(|()| fs::rename(staging, dest))
        // the rename reaches the disk before the marker that vouches for it
        .and_then(|()| {
            store::sync_dir(versions);
            write_ok(versions, id)
        });
    if let Err(e) = swapped {
        undo_swap(versions, id, dest, backup, had_old);
        return Err(e.into());
    }
    // The renames are durable only once the folder is synced.
    store::sync_dir(versions);
    // A leftover backup is removed by the next install or prune, so its failure does not fail this one.
    let _ = store::remove_path(backup);
    Ok(())
}

/// Undo a failed [`swap_in`]: drop the new folder and its marker, and put the old version back
/// with a fresh marker. Errors are ignored; a version left unlisted is not run.
fn undo_swap(versions: &Path, id: &str, dest: &Path, backup: &Path, had_old: bool) {
    let _ = store::remove_path(&ok_path(versions, id));
    let _ = store::remove_path(dest);
    if had_old && fs::rename(backup, dest).is_ok() {
        let _ = write_ok(versions, id);
    }
}

/// Build `staging` from `m`: each file is placed from its object, then hashed back.
fn stage(store: &Store, staging: &Path, m: &Manifest) -> Result<(), Error> {
    store::remove_path(staging)?;
    fs::create_dir(staging)?;
    for f in &m.files {
        path::check(&f.path)?;
        let dest = join_components(staging, &f.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::symlink_metadata(&dest).is_ok() {
            return Err(Error::Invalid(format!("{:?} is listed twice", f.path)));
        }
        let src = store
            .object_path(&f.sha256)
            .ok_or_else(|| Error::Invalid(format!("{:?}: {:?} is not a hash", f.path, f.sha256)))?;
        place(&src, &dest, f.exec)?;
        let got = store::hash_file(&dest)?;
        if got != f.sha256 {
            return Err(Error::Invalid(format!(
                "{:?}: the stored object does not match its hash",
                f.path
            )));
        }
    }
    Ok(())
}

/// Put the object at `src` at `dest`.
///
/// A file that is not executable is hard-linked, which costs no disk. The object is read-only
/// already, so the link needs no change of mode. An executable one is copied: a link shares its
/// object's mode, so setting the execute bit on it would change the object and every other version
/// that links to it. An object in another mode (a store from before objects were read-only, at
/// 0o644) is copied too: the link would share a mode the install does not want. The object keeps
/// its mode either way. On Windows there is no mode to differ, only the read-only flag that every
/// link shares with its object, and deleting any link clears it for all. A link without the flag
/// is locked again in place, not copied; `stage` hashes the bytes right after, so an object that
/// was changed while it was writable is still caught.
fn place(src: &Path, dest: &Path, exec: bool) -> Result<(), Error> {
    if !exec && fs::hard_link(src, dest).is_ok() {
        if link_mode_ok(dest)? {
            // The object was synced when the store wrote it, so the link needs no sync.
            return Ok(());
        }
        store::remove_path(dest)?;
    }
    copy(src, dest)?;
    set_mode(dest, exec)?;
    Ok(())
}

/// Copy `src` to a new file at `dest`, synced. It is written before its mode is set, because a
/// read-only file cannot be written (or flushed, on Windows).
fn copy(src: &Path, dest: &Path) -> io::Result<()> {
    let mut out = File::create_new(dest)?;
    io::copy(&mut File::open(src)?, &mut out)?;
    out.sync_all()
}

/// Whether a hard link to an object has the mode objects are stored in (read-only, 0o444), so it
/// needs no change. An object in another mode is copied instead (see [`place`]).
#[cfg(unix)]
fn link_mode_ok(p: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::metadata(p)?.permissions().mode() & 0o777 == 0o444)
}

/// On Windows the read-only flag is kept by the file, so every hard link to an object has it too.
/// Removing any link to the object (an old version's, a staging folder's) cleared the flag for all
/// of them, so a link without it is locked again here, and the object with it. Copying instead
/// would double the disk use after the first update.
#[cfg(not(unix))]
fn link_mode_ok(p: &Path) -> io::Result<bool> {
    store::lock_read_only(p)?;
    Ok(true)
}

/// 0o755 for an executable file, 0o444 for any other, as objects are: read-only, so nothing
/// changes them in place. On Windows there are no such bits, and every installed file is set
/// read-only, as its object is.
#[cfg(unix)]
fn set_mode(p: &Path, exec: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        p,
        fs::Permissions::from_mode(if exec { 0o755 } else { 0o444 }),
    )
}

#[cfg(not(unix))]
fn set_mode(p: &Path, _: bool) -> io::Result<()> {
    let mut perm = fs::metadata(p)?.permissions();
    perm.set_readonly(true);
    fs::set_permissions(p, perm)
}

/// Write `versions/<id>.ok` (the id and a newline) through a temporary file, so the marker
/// appears whole or not at all.
fn write_ok(versions: &Path, id: &str) -> io::Result<()> {
    let tmp = versions.join(format!(".{id}.ok.tmp"));
    // A leftover from an earlier run is unlinked, not followed; create_new then refuses anything
    // else that is there.
    store::remove_path(&tmp)?;
    let result = File::create_new(&tmp)
        .and_then(|mut f| {
            writeln!(f, "{id}")?;
            f.sync_all()
        })
        .and_then(|()| fs::rename(&tmp, ok_path(versions, id)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Whether `id` is installed: its `.ok` marker and its folder are both there.
pub fn is_installed(versions: &Path, id: &str) -> bool {
    valid_version_id(id) && ok_path(versions, id).is_file() && versions.join(id).is_dir()
}

/// The installed version ids, sorted. A folder that cannot be read counts as none.
pub fn installed(versions: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(versions) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| is_installed(versions, id))
        .collect();
    ids.sort();
    ids
}

/// The program to start: `versions/<id>/<entry>`, with the entry's `/`s as folders.
///
/// Fails if the version id or the entry is not one the format allows, so a manifest built by hand
/// cannot point the launcher outside its folder.
pub fn entry_path(versions: &Path, m: &Manifest) -> Result<PathBuf, Error> {
    checked_id(&m.version)?;
    path::check(&m.entry)?;
    Ok(join_components(&versions.join(&m.version), &m.entry))
}

/// Remove an installed version. Its `.ok` marker goes first, so a version half removed is not
/// listed as installed.
pub fn remove(versions: &Path, id: &str) -> Result<(), Error> {
    checked_id(id)?;
    store::remove_path(&ok_path(versions, id))?;
    store::remove_path(&versions.join(id))?;
    Ok(())
}

/// Remove every version in `versions` whose id is not in `keep`, and every leftover of an
/// install: staging and backup folders (`.*.tmp`, `.*.old`). A version folder or marker with no
/// other part is removed too, as is a version whose folder or marker is missing. Returns the ids
/// removed, sorted.
///
/// Callers must not run `prune` and [`install`] at the same time: an install's staging folder
/// would look like a leftover. The launcher runs one at a time.
pub fn prune(versions: &Path, keep: &[&str]) -> Result<Vec<String>, Error> {
    let rd = match fs::read_dir(versions) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut ids = BTreeSet::new();
    for entry in rd {
        let entry = entry?;
        // A name that is not UTF-8 cannot be an id or one of our leftovers, so it is left alone.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') && (name.ends_with(".tmp") || name.ends_with(".old")) {
            store::remove_path(&entry.path())?;
            continue;
        }
        // `<id>.ok` is a marker (a file); `<id>` is the version's folder.
        let (id, marker) = match name.strip_suffix(".ok") {
            Some(id) => (id, true),
            None => (name.as_str(), false),
        };
        if !valid_version_id(id) || keep.contains(&id) {
            continue;
        }
        let kind = entry.file_type()?;
        if (marker && kind.is_file()) || (!marker && kind.is_dir()) {
            ids.insert(id.to_string());
        }
    }
    // `remove` takes the marker first, so a version half removed is not listed as installed.
    for id in &ids {
        remove(versions, id)?;
    }
    Ok(ids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TempDir;
    use crate::{Platform, PlatformRef, sha256_hex};

    /// Three files: the program (executable), one in a subfolder, and one deeper down.
    fn sample() -> [(&'static str, &'static [u8], bool); 3] {
        [
            ("vox-client", b"#!exe bytes", true),
            ("assets/a.glb", b"glb bytes", false),
            ("data/x/b.json", b"{}", false),
        ]
    }

    /// A manifest for `version` with `files` as (path, bytes, exec). The first executable file
    /// is the entry. Its objects must already be in the store.
    fn manifest(version: &str, files: &[(&str, &[u8], bool)]) -> Manifest {
        let list: Vec<String> = files
            .iter()
            .map(|(p, bytes, exec)| {
                format!(
                    r#"{{ "path": "{p}", "sha256": "{}", "size": {}, "exec": {exec} }}"#,
                    sha256_hex(bytes),
                    bytes.len()
                )
            })
            .collect();
        let entry = files
            .iter()
            .find(|f| f.2)
            .map(|f| f.0)
            .expect("a test manifest needs an executable file");
        let json = format!(
            r#"{{ "schema": 1, "version": "{version}", "platform": "linux-x64", "entry": "{entry}",
                 "files": [{}] }}"#,
            list.join(",")
        );
        let bytes = json.into_bytes();
        let pin = PlatformRef {
            sha256: sha256_hex(&bytes),
            size: bytes.len() as u64,
        };
        Manifest::parse(&bytes, &pin, version, Platform::LinuxX64).unwrap()
    }

    /// Put every file's bytes into the store under `root`.
    fn stock(root: &Path, files: &[(&str, &[u8], bool)]) -> Store {
        let store = Store::open(root).unwrap();
        for (_, bytes, _) in files {
            store.put_bytes(&sha256_hex(bytes), bytes).unwrap();
        }
        store
    }

    #[test]
    fn install_checks_contents_and_modes() {
        let dir = TempDir::new("install");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let m = manifest("v0.3.0", &sample());

        let path = install(&store, &versions, &m).unwrap();
        assert_eq!(path, versions.join("v0.3.0"));
        assert_eq!(fs::read(path.join("vox-client")).unwrap(), b"#!exe bytes");
        assert_eq!(fs::read(path.join("assets/a.glb")).unwrap(), b"glb bytes");
        assert_eq!(fs::read(path.join("data/x/b.json")).unwrap(), b"{}");
        assert_eq!(
            fs::read_to_string(versions.join("v0.3.0.ok")).unwrap(),
            "v0.3.0\n"
        );
        assert!(!versions.join(".v0.3.0.tmp").exists());
        assert!(!versions.join(".v0.3.0.ok.tmp").exists());
        assert_eq!(entry_path(&versions, &m).unwrap(), path.join("vox-client"));
        assert!(is_installed(&versions, "v0.3.0"));
        assert_eq!(installed(&versions), ["v0.3.0"]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &str| fs::metadata(path.join(p)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("vox-client"), 0o755);
            assert_eq!(mode("assets/a.glb"), 0o444);
            assert_eq!(mode("data/x/b.json"), 0o444);
        }
    }

    #[test]
    fn install_twice_is_fine() {
        let dir = TempDir::new("twice");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let m = manifest("v0.3.0", &sample());
        install(&store, &versions, &m).unwrap();
        install(&store, &versions, &m).unwrap();
        assert_eq!(
            fs::read(versions.join("v0.3.0/assets/a.glb")).unwrap(),
            b"glb bytes"
        );
        assert_eq!(installed(&versions), ["v0.3.0"]);
    }

    #[test]
    fn missing_object_fails_and_leaves_nothing() {
        let dir = TempDir::new("missing");
        let versions = dir.0.join("versions");
        let store = Store::open(&dir.0).unwrap();
        // Everything but the last file's object.
        for (_, bytes, _) in &sample()[..2] {
            store.put_bytes(&sha256_hex(bytes), bytes).unwrap();
        }
        let m = manifest("v0.3.0", &sample());
        let err = install(&store, &versions, &m).unwrap_err();
        assert!(
            matches!(&err, Error::Invalid(d) if d.contains("data/x/b.json")),
            "{err}"
        );
        assert!(!versions.join("v0.3.0").exists());
        assert!(!versions.join(".v0.3.0.tmp").exists());
        assert!(installed(&versions).is_empty());
    }

    #[test]
    fn damaged_object_fails_the_post_install_hash() {
        let dir = TempDir::new("damaged");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        // Same length as "{}", so the size check passes and only the hash can catch it. The
        // object is read-only, so it is removed before the damaged bytes are written.
        let obj = store.object_path(&sha256_hex(b"{}")).unwrap();
        store::remove_path(&obj).unwrap();
        fs::write(&obj, b"[]").unwrap();

        let err = install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
        assert!(!versions.join("v0.3.0").exists());
        assert!(!versions.join("v0.3.0.ok").exists());
        assert!(!versions.join(".v0.3.0.tmp").exists());
    }

    #[test]
    fn leftover_staging_folder_is_replaced() {
        let dir = TempDir::new("staging");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let staging = versions.join(".v0.3.0.tmp");
        fs::create_dir_all(staging.join("junk")).unwrap();
        fs::write(staging.join("stale.txt"), b"old").unwrap();

        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();
        assert!(!staging.join("stale.txt").exists());
        assert!(!staging.exists());
        assert!(is_installed(&versions, "v0.3.0"));
    }

    #[cfg(unix)]
    #[test]
    fn leftover_staging_symlink_is_unlinked_not_followed() {
        let dir = TempDir::new("symlink");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let elsewhere = dir.0.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious"), b"keep me").unwrap();
        fs::create_dir_all(&versions).unwrap();
        std::os::unix::fs::symlink(&elsewhere, versions.join(".v0.3.0.tmp")).unwrap();

        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();
        assert_eq!(fs::read(elsewhere.join("precious")).unwrap(), b"keep me");
        assert!(is_installed(&versions, "v0.3.0"));
    }

    #[test]
    fn bad_version_id_is_refused() {
        let dir = TempDir::new("badid");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let mut m = manifest("v0.3.0", &sample());
        m.version = "../evil".into();
        assert!(matches!(
            install(&store, &versions, &m),
            Err(Error::Invalid(_))
        ));
        assert!(!dir.0.join("evil").exists());
        assert!(!is_installed(&versions, "../evil"));
        assert!(remove(&versions, "../evil").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn executable_copy_does_not_change_a_shared_object() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("shared");
        let versions = dir.0.join("versions");
        let shared: &[u8] = b"same bytes";
        let exe: &[u8] = b"exe";
        let store = stock(&dir.0, &[("main", exe, true), ("data.bin", shared, false)]);
        // v0.1.0 links the object as a plain file; v0.2.0 needs it executable.
        let a = manifest(
            "v0.1.0",
            &[("main", exe, true), ("data.bin", shared, false)],
        );
        let b = manifest("v0.2.0", &[("data.bin", shared, true)]);
        install(&store, &versions, &a).unwrap();
        install(&store, &versions, &b).unwrap();

        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(versions.join("v0.1.0/data.bin")), 0o444);
        assert_eq!(mode(versions.join("v0.2.0/data.bin")), 0o755);
        assert_eq!(mode(store.object_path(&sha256_hex(shared)).unwrap()), 0o444);
    }

    #[cfg(unix)]
    #[test]
    fn plain_files_are_links_to_read_only_objects() {
        use std::os::unix::fs::MetadataExt;
        let dir = TempDir::new("links");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();

        let object = store.object_path(&sha256_hex(b"glb bytes")).unwrap();
        let installed = versions.join("v0.3.0/assets/a.glb");
        // Same inode: a hard link, not a copy.
        assert_eq!(
            fs::metadata(&object).unwrap().ino(),
            fs::metadata(&installed).unwrap().ino()
        );
        assert!(fs::metadata(&installed).unwrap().permissions().readonly());
    }

    #[cfg(windows)]
    #[test]
    fn installs_lock_objects_that_a_removal_made_writable() {
        let dir = TempDir::new("relink");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();
        install(&store, &versions, &manifest("v0.4.0", &sample())).unwrap();
        // Removing v0.3.0 clears the flag its links share with the objects.
        remove(&versions, "v0.3.0").unwrap();
        let obj = store.object_path(&sha256_hex(b"glb bytes")).unwrap();
        assert!(!fs::metadata(&obj).unwrap().permissions().readonly());
        // The next install locks the object again, and links to it: the flag shows on both.
        install(&store, &versions, &manifest("v0.5.0", &sample())).unwrap();
        let linked = versions.join("v0.5.0/assets/a.glb");
        assert!(fs::metadata(&obj).unwrap().permissions().readonly());
        assert!(fs::metadata(&linked).unwrap().permissions().readonly());
        // Writing through the link would be refused.
        assert!(fs::OpenOptions::new().append(true).open(&linked).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn old_store_object_in_0o644_is_copied_and_left_alone() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = TempDir::new("oldstore");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        // A store from before objects were read-only.
        let object = store.object_path(&sha256_hex(b"glb bytes")).unwrap();
        fs::set_permissions(&object, fs::Permissions::from_mode(0o644)).unwrap();

        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();
        let installed = versions.join("v0.3.0/assets/a.glb");
        assert_ne!(
            fs::metadata(&object).unwrap().ino(),
            fs::metadata(&installed).unwrap().ino()
        );
        assert_eq!(fs::read(&installed).unwrap(), b"glb bytes");
        assert_eq!(
            fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            fs::metadata(&object).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn reinstall_and_remove_work_over_read_only_files() {
        let dir = TempDir::new("readonly-reinstall");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        let m = manifest("v0.3.0", &sample());
        install(&store, &versions, &m).unwrap();
        let installed = versions.join("v0.3.0/assets/a.glb");
        assert!(fs::metadata(&installed).unwrap().permissions().readonly());

        install(&store, &versions, &m).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"glb bytes");
        assert!(is_installed(&versions, "v0.3.0"));

        remove(&versions, "v0.3.0").unwrap();
        assert!(!versions.join("v0.3.0").exists());
        assert!(!is_installed(&versions, "v0.3.0"));
    }

    #[test]
    fn prune_keeps_named_versions_and_removes_leftovers() {
        let dir = TempDir::new("prune");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        for id in ["v0.1.0", "v0.2.0", "v0.3.0"] {
            install(&store, &versions, &manifest(id, &sample())).unwrap();
        }
        fs::create_dir_all(versions.join(".v0.9.0.tmp").join("junk")).unwrap();

        // The installed files are read-only; prune must still remove them.
        assert!(
            fs::metadata(versions.join("v0.1.0/assets/a.glb"))
                .unwrap()
                .permissions()
                .readonly()
        );
        let removed = prune(&versions, &["v0.2.0"]).unwrap();
        assert_eq!(removed, ["v0.1.0", "v0.3.0"]);
        assert_eq!(installed(&versions), ["v0.2.0"]);
        assert!(!versions.join("v0.1.0").exists());
        assert!(!versions.join("v0.1.0.ok").exists());
        assert!(!versions.join(".v0.9.0.tmp").exists());
        assert!(versions.join("v0.2.0/vox-client").is_file());
    }

    #[test]
    fn prune_with_no_versions_folder_is_fine() {
        let dir = TempDir::new("noversions");
        assert_eq!(
            prune(&dir.0.join("versions"), &[]).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn failed_reinstall_keeps_the_old_version() {
        let dir = TempDir::new("reinstall-fail");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();

        // The second install of v0.3.0 names a file whose object is not in the store.
        let mut more = sample().to_vec();
        more.push(("extra.bin", b"not stored", false));
        let err = install(&store, &versions, &manifest("v0.3.0", &more)).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");

        assert!(is_installed(&versions, "v0.3.0"));
        assert_eq!(
            fs::read(versions.join("v0.3.0/assets/a.glb")).unwrap(),
            b"glb bytes"
        );
        assert!(!versions.join("v0.3.0/extra.bin").exists());
        assert!(!versions.join(".v0.3.0.old").exists());
    }

    #[test]
    fn successful_reinstall_leaves_no_backup() {
        let dir = TempDir::new("reinstall-ok");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        install(&store, &versions, &manifest("v0.3.0", &sample())).unwrap();
        // A backup left by a run that died is replaced, not kept.
        fs::create_dir_all(versions.join(".v0.3.0.old")).unwrap();

        let mut more = sample().to_vec();
        more.push(("extra.bin", b"new file", false));
        for (_, bytes, _) in &more {
            store.put_bytes(&sha256_hex(bytes), bytes).unwrap();
        }
        install(&store, &versions, &manifest("v0.3.0", &more)).unwrap();

        assert!(versions.join("v0.3.0/extra.bin").is_file());
        assert!(!versions.join(".v0.3.0.old").exists());
        assert!(!versions.join(".v0.3.0.ok.tmp").exists());
        assert!(is_installed(&versions, "v0.3.0"));
    }

    #[test]
    fn entry_path_refuses_a_bad_entry_or_id() {
        let dir = TempDir::new("entry");
        let versions = dir.0.join("versions");
        let mut m = manifest("v0.3.0", &sample());
        m.entry = "../vox-client".into();
        assert!(matches!(entry_path(&versions, &m), Err(Error::Invalid(_))));
        m.entry = "vox-client".into();
        m.version = "v1.ok".into();
        assert!(matches!(entry_path(&versions, &m), Err(Error::Invalid(_))));
    }

    #[test]
    fn prune_removes_markerless_folders_and_backups() {
        let dir = TempDir::new("prune-stray");
        let versions = dir.0.join("versions");
        let store = stock(&dir.0, &sample());
        install(&store, &versions, &manifest("v0.2.0", &sample())).unwrap();
        // A folder with no marker, a marker with no folder, and a leftover backup.
        fs::create_dir_all(versions.join("v0.1.0")).unwrap();
        fs::write(versions.join("v0.0.9.ok"), b"v0.0.9\n").unwrap();
        fs::create_dir_all(versions.join(".v0.2.0.old")).unwrap();

        let removed = prune(&versions, &[]).unwrap();
        assert_eq!(removed, ["v0.0.9", "v0.1.0", "v0.2.0"]);
        assert_eq!(fs::read_dir(&versions).unwrap().count(), 0);
    }
}
