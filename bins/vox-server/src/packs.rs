//! The pack folder a server reads its packs from (resource-packs.md sections 4 and 6): files named
//! by their BLAKE3 hash (`<hash>`), signed manifests named by their pack id, head pointers at
//! `heads/<publisher hex>/<name>`, and the high-water marks in `highwater`. A reference is
//! resolved to one manifest, which is verified, accepted and checked against the mark before any
//! of its files is opened; the mark moves up only after all of that passes. Nothing here goes to
//! the network: fetching what the folder lacks is step R3.2.

use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use vox_core::pack::{
    self, FileCheck, HighWater, MAX_BODY_BYTES, MAX_MARK_BYTES, PackRef, Trust, Verified,
    check_name, key_hex,
};

/// The Ed25519 signature at the end of a signed manifest. `vox_core::pack` keeps its own copy
/// private, so the folder reader states it again for the read cap.
const SIG_BYTES: u64 = 64;

/// The high-water file, beside the pack files.
const HIGHWATER: &str = "highwater";

/// A folder of packs and the high-water marks this server has accepted from it.
pub struct PackStore {
    dir: PathBuf,
    highwater: HighWater,
}

impl PackStore {
    /// Opens the folder, made if missing, and reads its marks. A missing `highwater` file means
    /// no marks yet. A file that does not read back as the marks `HighWater::to_text` writes is
    /// an error: treating it as empty would let an old manifest in again.
    pub fn open(dir: &Path) -> Result<PackStore, String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("can't make the pack folder {}: {e}", dir.display()))?;
        let path = dir.join(HIGHWATER);
        let highwater = match File::open(&path) {
            Ok(f) => {
                let mut text = String::new();
                // one byte past the cap, so an oversized file is refused by `from_text`, not read whole
                f.take(MAX_MARK_BYTES as u64 + 1)
                    .read_to_string(&mut text)
                    .map_err(|e| format!("can't read {}: {e}", path.display()))?;
                HighWater::from_text(&text)?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => HighWater::default(),
            Err(e) => return Err(format!("can't open {}: {e}", path.display())),
        };
        Ok(PackStore {
            dir: dir.to_path_buf(),
            highwater,
        })
    }

    /// Loads the pack a reference names: the file named by its pin, or else the head pointer of
    /// its publisher and name. The steps run in this order, each before the next relies on it:
    /// the manifest is read with a size cap and verified (its publisher trusted, its signature
    /// checked); `accepts` takes it for the reference (publisher, name, pin or minimum version);
    /// the high-water mark refuses it if it is below what this store has accepted; each of its
    /// files is streamed through [`FileCheck`], and a missing one is named. Only then does the
    /// mark move up, and it is written to disk before the store keeps it, so a refused pack never
    /// moves the mark.
    pub fn load(&mut self, r: &PackRef, trust: &Trust) -> Result<Loaded, String> {
        // the name becomes a path under heads/, so it is checked before it is joined
        check_name(&r.name)?;
        let manifest_path = match r.pin {
            Some(pin) => self.dir.join(pin.to_hex()),
            None => self
                .dir
                .join("heads")
                .join(key_hex(&r.publisher))
                .join(&r.name),
        };
        let bytes = read_capped(&manifest_path, MAX_BODY_BYTES as u64 + SIG_BYTES)
            .map_err(|e| format!("{}: no manifest in the pack folder ({e})", r.name))?;
        let v = pack::verify(&bytes, |k| trust.trusts(k))?;
        pack::accepts(r, &v, trust)?;
        self.highwater.check(&v)?;
        for e in &v.manifest.entries {
            self.check_entry(e)?;
        }
        let mut marks = self.highwater.clone();
        marks.note(&v);
        write_atomic(&self.dir.join(HIGHWATER), marks.to_text().as_bytes())?;
        self.highwater = marks;
        Ok(Loaded {
            verified: v,
            dir: self.dir.clone(),
        })
    }

    /// Streams one entry's file through its length and hash check. The file is read in pieces, so
    /// a file longer than its entry says is refused as soon as it passes that length.
    fn check_entry(&self, e: &pack::Entry) -> Result<(), String> {
        let hex = key_hex(&e.hash);
        let mut f = File::open(self.dir.join(&hex)).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                format!(
                    "the file {hex} for {} is missing from the pack folder",
                    e.path
                )
            } else {
                format!("can't open {hex} for {}: {err}", e.path)
            }
        })?;
        let mut check = FileCheck::new(e);
        let mut buf = [0u8; 64 << 10];
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|err| format!("can't read {hex} for {}: {err}", e.path))?;
            if n == 0 {
                break;
            }
            check
                .update(&buf[..n])
                .map_err(|err| format!("{}: {err}", e.path))?;
        }
        check.finish().map_err(|err| format!("{}: {err}", e.path))
    }
}

/// A pack that loaded and verified. Its files stay in the folder; [`Loaded::file`] reads one and
/// checks it again, since the folder may change after the load.
#[derive(Debug)]
pub struct Loaded {
    pub verified: Verified,
    dir: PathBuf,
}

impl Loaded {
    /// The bytes of the file at logical path `path` (`textures/a.png`), checked against its entry.
    /// Refused if the pack has no such path, or the file is missing or no longer matches.
    pub fn file(&self, path: &str) -> Result<Vec<u8>, String> {
        let e = self
            .verified
            .manifest
            .entries
            .iter()
            .find(|e| e.path == path)
            .ok_or_else(|| {
                format!(
                    "the pack {} has no file {path}",
                    self.verified.manifest.name
                )
            })?;
        let hex = key_hex(&e.hash);
        // the entry's length is capped when the manifest is decoded, so this read is bounded
        let bytes =
            read_capped(&self.dir.join(&hex), e.len).map_err(|err| format!("{path}: {err}"))?;
        pack::check_file(e, &bytes).map_err(|err| format!("{path}: {err}"))?;
        Ok(bytes)
    }
}

/// Reads a file of at most `cap` bytes. A longer one is refused, and at most `cap + 1` bytes are
/// ever read.
fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    let f = File::open(path).map_err(|e| format!("can't open {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{} is longer than {cap} bytes", path.display()));
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` through a temporary file in the same folder, then renames it over
/// `path`, so a crash leaves the old marks or the new ones, never a half-written file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let mut f = File::create(&tmp).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("can't move {} into place: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::auth::{SigningKey, key_from_seed};
    use vox_core::pack::{Entry, FORMAT, Kind, Manifest, PackId, pack_id, sign};

    /// A folder for one test, emptied first. Each test has its own tag, so they can run together.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vox-packs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// The test publisher. Its key is the official one, so `Trust` takes it without a list and
    /// its packs may use the `vox` prefix.
    fn official() -> SigningKey {
        key_from_seed([7; 32])
    }

    fn trust_for(key: &SigningKey) -> Trust {
        Trust {
            official: key.verifying_key().to_bytes(),
            list: None,
        }
    }

    fn reference(key: &SigningKey, name: &str) -> PackRef {
        PackRef {
            name: name.into(),
            publisher: key.verifying_key().to_bytes(),
            min_version: 0,
            pin: None,
            urls: Vec::new(),
        }
    }

    /// Two files for a pack. `tag` changes their bytes, so two versions hold different files.
    fn files(tag: u8) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("textures/a.png", vec![tag; 4]),
            ("textures/b.png", vec![tag; 6]),
        ]
    }

    /// The signed manifest for `files` at `version`, and its pack id. Each entry's hash is the
    /// file's BLAKE3, which `pack_id` computes (it is BLAKE3 over its input).
    fn build(
        key: &SigningKey,
        name: &str,
        version: u32,
        files: &[(&str, Vec<u8>)],
    ) -> (Vec<u8>, PackId) {
        let entries = files
            .iter()
            .map(|(path, bytes)| Entry {
                path: (*path).into(),
                kind: Kind::Texture,
                format: "png".into(),
                px: 0,
                len: bytes.len() as u64,
                hash: pack_id(bytes).0,
            })
            .collect();
        let m = Manifest {
            format: FORMAT,
            name: name.into(),
            version,
            publisher: key.verifying_key().to_bytes(),
            depends: Vec::new(),
            entries,
            mirrors: Vec::new(),
        };
        let signed = sign(&m, key);
        let id = pack_id(&signed);
        (signed, id)
    }

    /// Puts a pack's files (by hash) and its signed manifest (by id) into `dir`.
    fn put(dir: &Path, files: &[(&str, Vec<u8>)], signed: &[u8], id: PackId) {
        fs::create_dir_all(dir).unwrap();
        for (_, bytes) in files {
            fs::write(dir.join(pack_id(bytes).to_hex()), bytes).unwrap();
        }
        fs::write(dir.join(id.to_hex()), signed).unwrap();
    }

    /// Points the head of `name` by `key` at `signed`.
    fn set_head(dir: &Path, key: &SigningKey, name: &str, signed: &[u8]) {
        let p = dir
            .join("heads")
            .join(key_hex(&key.verifying_key().to_bytes()));
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join(name), signed).unwrap();
    }

    #[test]
    fn a_good_pack_loads_and_its_files_read_back() {
        let dir = scratch("good");
        let key = official();
        let f = files(1);
        let (signed, id) = build(&key, "vox-textures", 1, &f);
        put(&dir, &f, &signed, id);
        set_head(&dir, &key, "vox-textures", &signed);
        let mut store = PackStore::open(&dir).unwrap();
        let loaded = store
            .load(&reference(&key, "vox-textures"), &trust_for(&key))
            .unwrap();
        assert_eq!(loaded.verified.manifest.version, 1);
        assert_eq!(loaded.verified.id, id);
        assert_eq!(loaded.file("textures/b.png").unwrap(), f[1].1);
        assert!(loaded.file("textures/c.png").is_err());
        // the accepted mark is written beside the files
        let text = fs::read_to_string(dir.join(HIGHWATER)).unwrap();
        assert_eq!(
            text,
            format!(
                "{} vox-textures 1\n",
                key_hex(&key.verifying_key().to_bytes())
            )
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pin_loads_that_exact_file_whatever_the_head_says() {
        let dir = scratch("pin");
        let key = official();
        let (f1, f2) = (files(1), files(2));
        let (s1, id1) = build(&key, "vox-textures", 1, &f1);
        let (s2, id2) = build(&key, "vox-textures", 2, &f2);
        put(&dir, &f1, &s1, id1);
        put(&dir, &f2, &s2, id2);
        set_head(&dir, &key, "vox-textures", &s2);
        let mut r = reference(&key, "vox-textures");
        r.pin = Some(id1);
        let mut store = PackStore::open(&dir).unwrap();
        let loaded = store.load(&r, &trust_for(&key)).unwrap();
        assert_eq!(loaded.verified.manifest.version, 1);
        // a pin to a manifest the folder lacks is refused, and the error says which pack
        let mut missing = reference(&key, "vox-textures");
        missing.pin = Some(pack_id(b"not a manifest"));
        let err = store.load(&missing, &trust_for(&key)).unwrap_err();
        assert!(err.starts_with("vox-textures: no manifest"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_file_is_refused_and_named() {
        let dir = scratch("missing");
        let key = official();
        let f = files(1);
        let (signed, id) = build(&key, "vox-textures", 1, &f);
        put(&dir, &f, &signed, id);
        set_head(&dir, &key, "vox-textures", &signed);
        let hex = pack_id(&f[1].1).to_hex();
        fs::remove_file(dir.join(&hex)).unwrap();
        let mut store = PackStore::open(&dir).unwrap();
        let err = store
            .load(&reference(&key, "vox-textures"), &trust_for(&key))
            .unwrap_err();
        assert!(err.contains(&hex), "{err}");
        // a refused pack does not write the mark
        assert!(!dir.join(HIGHWATER).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_changed_file_is_refused_and_so_is_one_changed_after_the_load() {
        let dir = scratch("changed");
        let key = official();
        let f = files(1);
        let (signed, id) = build(&key, "vox-textures", 1, &f);
        put(&dir, &f, &signed, id);
        set_head(&dir, &key, "vox-textures", &signed);
        let hex = pack_id(&f[0].1).to_hex();
        let r = reference(&key, "vox-textures");
        let t = trust_for(&key);
        let mut store = PackStore::open(&dir).unwrap();
        // the same length, other bytes
        fs::write(dir.join(&hex), vec![9u8; 4]).unwrap();
        let err = store.load(&r, &t).unwrap_err();
        assert!(err.contains("does not match"), "{err}");
        // longer than the entry says
        fs::write(dir.join(&hex), vec![1u8; 5]).unwrap();
        assert!(store.load(&r, &t).is_err());
        // back to the right bytes: it loads, and a change after the load is caught by `file`
        fs::write(dir.join(&hex), &f[0].1).unwrap();
        let loaded = store.load(&r, &t).unwrap();
        fs::write(dir.join(&hex), vec![9u8; 4]).unwrap();
        let err = loaded.file("textures/a.png").unwrap_err();
        assert!(err.contains("does not match"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_version_below_the_minimum_is_refused() {
        let dir = scratch("minimum");
        let key = official();
        let f = files(1);
        let (signed, id) = build(&key, "vox-textures", 2, &f);
        put(&dir, &f, &signed, id);
        set_head(&dir, &key, "vox-textures", &signed);
        let mut store = PackStore::open(&dir).unwrap();
        let mut r = reference(&key, "vox-textures");
        r.min_version = 3;
        let err = store.load(&r, &trust_for(&key)).unwrap_err();
        assert!(err.contains("needs 3"), "{err}");
        // the refusal left the store usable, and the mark unmoved
        assert!(!dir.join(HIGHWATER).exists());
        assert!(
            store
                .load(&reference(&key, "vox-textures"), &trust_for(&key))
                .is_ok()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_version_below_the_mark_is_refused_after_a_restart() {
        let dir = scratch("mark");
        let key = official();
        let (f1, f2) = (files(1), files(2));
        let (s1, id1) = build(&key, "vox-textures", 1, &f1);
        let (s2, id2) = build(&key, "vox-textures", 2, &f2);
        put(&dir, &f1, &s1, id1);
        put(&dir, &f2, &s2, id2);
        set_head(&dir, &key, "vox-textures", &s2);
        let r = reference(&key, "vox-textures");
        let t = trust_for(&key);
        {
            let mut store = PackStore::open(&dir).unwrap();
            assert_eq!(store.load(&r, &t).unwrap().verified.manifest.version, 2);
        }
        // the host now answers the older signed manifest from the head, and the store restarts
        set_head(&dir, &key, "vox-textures", &s1);
        let mut store = PackStore::open(&dir).unwrap();
        let err = store.load(&r, &t).unwrap_err();
        assert!(err.contains("accepted version 2"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pack_from_an_untrusted_key_is_refused() {
        let dir = scratch("untrusted");
        let key = official();
        let f = files(1);
        let (signed, id) = build(&key, "vox-textures", 1, &f);
        put(&dir, &f, &signed, id);
        set_head(&dir, &key, "vox-textures", &signed);
        // a trust that names some other key as the official one
        let other = trust_for(&key_from_seed([8; 32]));
        let mut store = PackStore::open(&dir).unwrap();
        let err = store
            .load(&reference(&key, "vox-textures"), &other)
            .unwrap_err();
        assert!(err.contains("not trusted"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_changed_manifest_is_refused() {
        let dir = scratch("manifest");
        let key = official();
        let f = files(1);
        let (mut signed, id) = build(&key, "vox-textures", 1, &f);
        put(&dir, &f, &signed, id);
        // one byte of the signed body changes (inside the name)
        signed[10] ^= 1;
        set_head(&dir, &key, "vox-textures", &signed);
        let mut store = PackStore::open(&dir).unwrap();
        let err = store
            .load(&reference(&key, "vox-textures"), &trust_for(&key))
            .unwrap_err();
        assert!(err.contains("signed"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_is_not_a_pack_name_is_refused_before_any_read() {
        let dir = scratch("name");
        let key = official();
        let mut store = PackStore::open(&dir).unwrap();
        let err = store
            .load(&reference(&key, "../vox-textures"), &trust_for(&key))
            .unwrap_err();
        assert!(err.contains("pack name"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_high_water_file_stops_the_store() {
        let dir = scratch("marks");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(HIGHWATER), "not a mark\n").unwrap();
        assert!(PackStore::open(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
