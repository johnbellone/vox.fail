//! Resource packs kept on this machine: `<data>/packs/<blake3>/`, one folder per pack.
//!
//! A pack is added from a zip the player picks. The zip is read to memory (at most 16 MiB) and
//! unpacked by `vox_format::pack::unpack_kind` as a resource pack: only block tiles, ambience
//! sounds and fonts, each pinned by `pack.json`, nothing that runs. The folder is the record of
//! what is installed; there is no list file to drift from it. A folder that is not a pack named
//! by its own hash is ignored.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use vox_dist::pack::{PackKind, PackManifest};
use vox_format::pack::{ZIP_MAX, unpack_kind};

/// The folder that holds the installed packs.
pub fn packs_dir(root: &Path) -> PathBuf {
    root.join("packs")
}

/// What the page shows of an installed pack.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PackInfo {
    pub hash: String,
    pub id: String,
    pub version: String,
    pub name: String,
    /// The wire protocols the pack works with. The page compares them with the game's.
    pub protocol_min: u32,
    pub protocol_max: u32,
}

/// 64 lowercase hex digits: a pack's folder name.
pub fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Reads the pack in `dir`, which must be named `hash`: `pack.json` must parse, be a resource
/// pack and hash to the folder's name. `None` for anything else.
fn read_info(dir: &Path, hash: &str) -> Option<PackInfo> {
    let file = fs::File::open(dir.join("pack.json")).ok()?;
    let mut bytes = Vec::new();
    // one byte past the limit, so `parse` refuses a file that is too long
    file.take(vox_dist::pack::PACK_JSON_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let (m, found) = PackManifest::parse(&bytes).ok()?;
    if found != hash || m.kind != PackKind::Resource {
        return None;
    }
    Some(PackInfo {
        hash: hash.to_string(),
        id: m.id,
        version: m.version,
        name: m.name,
        protocol_min: m.protocol.min,
        protocol_max: m.protocol.max,
    })
}

/// The installed packs, by name. A missing folder is an empty list.
pub fn list(root: &Path) -> Vec<PackInfo> {
    let Ok(entries) = fs::read_dir(packs_dir(root)) else {
        return Vec::new();
    };
    let mut found: Vec<PackInfo> = entries
        .flatten()
        .filter_map(|e| {
            let hash = e.file_name().into_string().ok()?;
            if !valid_hash(&hash) {
                return None;
            }
            // a link is never followed, so a pack folder cannot point outside
            if !fs::symlink_metadata(e.path()).ok()?.is_dir() {
                return None;
            }
            read_info(&e.path(), &hash)
        })
        .collect();
    found.sort_by(|a, b| (&a.name, &a.hash).cmp(&(&b.name, &b.hash)));
    found
}

/// The hashes of the installed packs.
pub fn installed(root: &Path) -> Vec<String> {
    list(root).into_iter().map(|p| p.hash).collect()
}

/// Checks and unpacks a zip's bytes as a resource pack.
pub fn add_bytes(root: &Path, zip: &[u8]) -> Result<PackInfo, String> {
    let dest = packs_dir(root);
    let (hash, dir) =
        unpack_kind(zip, &dest, PackKind::Resource).map_err(|e| format!("not a resource pack: {e}"))?;
    read_info(&dir, &hash).ok_or_else(|| "the unpacked pack could not be read".to_string())
}

/// Reads the zip at `path`, at most 16 MiB, and adds it.
pub fn add_file(root: &Path, path: &Path) -> Result<PackInfo, String> {
    let file = fs::File::open(path).map_err(|e| format!("could not open the file: {e}"))?;
    let mut bytes = Vec::new();
    file.take(ZIP_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("could not read the file: {e}"))?;
    if bytes.len() > ZIP_MAX {
        return Err(format!("the file is over {} MiB", ZIP_MAX / (1024 * 1024)));
    }
    add_bytes(root, &bytes)
}

/// Deletes an installed pack's folder. Profiles are the caller's to fix.
pub fn remove(root: &Path, hash: &str) -> Result<(), String> {
    if !valid_hash(hash) {
        return Err("that is not a pack".to_string());
    }
    let dir = packs_dir(root).join(hash);
    match fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() => {}
        _ => return Err("that pack is not installed".to_string()),
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("could not remove the pack: {e}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::{SimpleFileOptions, ZipWriter};

    pub fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vox-launcher-packs-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A PNG header for a 128 by 128, 8-bit RGBA picture: the checks read only this.
    fn tile() -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&128u32.to_be_bytes());
        v.extend_from_slice(&128u32.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        v
    }

    /// A zip of a resource pack named `id` holding one tile, and any `extra` files.
    pub fn resource_zip(id: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let tile = tile();
        let mut files: Vec<(&str, &[u8])> = vec![("blocks/tiles/stone.png", tile.as_slice())];
        files.extend_from_slice(extra);
        let pinned: Vec<_> = files
            .iter()
            .map(|(p, b)| {
                serde_json::json!({ "path": p, "sha256": vox_dist::sha256_hex(b), "size": b.len() })
            })
            .collect();
        let json = serde_json::to_vec(&serde_json::json!({
            "schema": 1, "id": id, "version": "1.0.0", "kind": "resource", "name": "Cosy tiles",
            "protocol": { "min": 14, "max": 15 }, "files": pinned,
        }))
        .unwrap();
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().unix_permissions(0o644);
        w.start_file("pack.json", opts).unwrap();
        w.write_all(&json).unwrap();
        for (p, b) in files {
            w.start_file(p, opts).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn a_pack_is_added_listed_and_removed() {
        let root = scratch("add");
        assert!(list(&root).is_empty());
        let info = add_bytes(&root, &resource_zip("cosy-tiles", &[])).unwrap();
        assert_eq!(info.id, "cosy-tiles");
        assert_eq!(info.name, "Cosy tiles");
        assert_eq!((info.protocol_min, info.protocol_max), (14, 15));
        assert!(valid_hash(&info.hash));
        // the folder is named by the hash of its pack.json
        let json = fs::read(packs_dir(&root).join(&info.hash).join("pack.json")).unwrap();
        assert_eq!(vox_dist::pack::pack_hash(&json), info.hash);
        assert_eq!(list(&root), vec![info.clone()]);
        assert_eq!(installed(&root), vec![info.hash.clone()]);
        // adding it again keeps one
        add_bytes(&root, &resource_zip("cosy-tiles", &[])).unwrap();
        assert_eq!(list(&root).len(), 1);
        remove(&root, &info.hash).unwrap();
        assert!(list(&root).is_empty());
        assert!(remove(&root, &info.hash).is_err());
        assert!(remove(&root, "../x").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_zip_file_is_read_with_a_cap() {
        let root = scratch("file");
        let zip = root.join("pack.zip");
        fs::write(&zip, resource_zip("cosy-tiles", &[])).unwrap();
        assert_eq!(add_file(&root, &zip).unwrap().id, "cosy-tiles");
        let big = root.join("big.zip");
        fs::write(&big, vec![0u8; ZIP_MAX + 1]).unwrap();
        assert!(add_file(&root, &big).unwrap_err().contains("over 16 MiB"));
        assert!(add_file(&root, &root.join("missing.zip")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pack_with_a_shader_or_junk_is_refused_and_leaves_nothing() {
        let root = scratch("refuse");
        let bad = resource_zip("cosy-tiles", &[("shaders/block.wesl", b"x")]);
        let err = add_bytes(&root, &bad).unwrap_err();
        assert!(err.contains("not a resource pack"), "{err}");
        assert!(add_bytes(&root, b"not a zip").is_err());
        assert!(list(&root).is_empty());
        // a folder that is not named by its own hash is not a pack
        let fake = packs_dir(&root).join("a".repeat(64));
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join("pack.json"), b"{}").unwrap();
        assert!(list(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
