//! Packs: the resource and content packs a player can add to the game
//! (`docs/design/launcher.md`, "Packs", "pack.json (as built)").
//!
//! A pack is a folder, `packs/<blake3>/`, holding `pack.json` and the files it lists. The pack's
//! name is the BLAKE3-256 of the exact bytes of `pack.json`. `pack.json` pins every file by
//! SHA-256, so that one hash covers the whole pack.
//!
//! [`PackManifest::parse`] checks the size, then hashes the bytes, then reads the JSON and checks
//! every rule on it. [`check_dir`] checks an unpacked folder against a parsed manifest: exactly
//! the listed files, no links, and the sizes and hashes they pin. A resource pack may only name
//! the textures, ambience and fonts that [`resource_path_ok`] allows; a content pack takes any
//! path [`path::check`] allows, until its own rules exist.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::{Error, path, sha256_hex};

/// `pack.json`, at most this many bytes.
pub const PACK_JSON_MAX: usize = 1024 * 1024;
/// Files listed in one pack.
pub const PACK_FILES_MAX: usize = 2_000;
/// One file of a pack, in bytes.
pub const PACK_FILE_MAX: u64 = 16 * 1024 * 1024;
/// All the files of one pack, in bytes.
pub const PACK_TOTAL_MAX: u64 = 256 * 1024 * 1024;
/// A resource pack's block tiles (`blocks/tiles/*.png`) are this many pixels square.
pub const TILE_SIZE: u32 = 128;

/// The file every pack folder holds, and the only one that is not listed in itself.
const PACK_JSON: &str = "pack.json";
/// The first eight bytes of every PNG file.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// What a pack adds. A resource pack changes how the game looks or sounds; a content pack adds
/// data the rules read (blocks, props, biomes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackKind {
    Resource,
    Content,
}

/// A pack's `pack.json`. Unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackManifest {
    /// Must be 1.
    pub schema: u32,
    /// Lowercase letters, digits and `-`, 3 to 32 of them.
    pub id: String,
    pub version: String,
    pub kind: PackKind,
    /// The name a player sees.
    pub name: String,
    /// The wire protocol versions the pack works with.
    pub protocol: ProtocolRange,
    pub files: Vec<PackFile>,
}

/// The protocol versions a pack works with, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct ProtocolRange {
    pub min: u32,
    pub max: u32,
}

/// One file of a pack, pinned by its SHA-256 and size.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackFile {
    /// A relative POSIX path, checked by [`path::check`].
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// The BLAKE3-256 of `bytes`, as 64 lowercase hex digits. A pack is named by this of its `pack.json`.
pub fn pack_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Whether `p` is a path a resource pack may name: `blocks/tiles/<name>.png` (also
/// `<name>.height.png` and `<name>.glow.png`), `sounds/ambience/<name>.wav`, or `fonts/<name>.ttf`,
/// where `<name>` is 1 to 64 of `a-z`, `0-9` and `_` (a font's may also hold capitals and `-`, as
/// the base font's does). Anything else, shaders included, is refused.
pub fn resource_path_ok(p: &str) -> bool {
    if let Some(rest) = p.strip_prefix("blocks/tiles/") {
        let Some(stem) = rest.strip_suffix(".png") else {
            return false;
        };
        let base = stem
            .strip_suffix(".height")
            .or_else(|| stem.strip_suffix(".glow"))
            .unwrap_or(stem);
        is_name(base)
    } else if let Some(rest) = p.strip_prefix("sounds/ambience/") {
        rest.strip_suffix(".wav").is_some_and(is_name)
    } else if let Some(rest) = p.strip_prefix("fonts/") {
        // fonts keep the names they ship with (`PressStart2P-Regular.ttf`)
        rest.strip_suffix(".ttf").is_some_and(|n| {
            (1..=64).contains(&n.len())
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    } else {
        false
    }
}

/// A resource file's name: 1 to 64 of `a-z`, `0-9` and `_`. No dot, so no double extension.
fn is_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A pack id: 3 to 32 of `a-z`, `0-9` and `-`, not starting or ending with `-`.
fn valid_id(id: &str) -> bool {
    (3..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// A pack version: 1 to 32 of `A-Z`, `a-z`, `0-9`, `.`, `+` or `-`.
fn valid_version(v: &str) -> bool {
    (1..=32).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

/// A display name: 1 to 64 characters, none of them control characters.
fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.chars().count()) && !n.chars().any(char::is_control)
}

impl PackManifest {
    /// Check the size of `bytes`, hash them, then parse and check them. Returns the manifest and
    /// the pack's name (the BLAKE3 of `bytes`). The caller compares the name with the folder it
    /// was read from.
    pub fn parse(bytes: &[u8]) -> Result<(PackManifest, String), Error> {
        if bytes.len() > PACK_JSON_MAX {
            return Err(Error::Limit(format!(
                "pack.json is {} bytes, the limit is {PACK_JSON_MAX}",
                bytes.len()
            )));
        }
        let hash = pack_hash(bytes);
        let m: PackManifest =
            serde_json::from_slice(bytes).map_err(|e| Error::Json(format!("pack.json: {e}")))?;
        m.check()?;
        Ok((m, hash))
    }

    /// Whether the pack works with wire protocol `protocol`.
    pub fn supports(&self, protocol: u32) -> bool {
        (self.protocol.min..=self.protocol.max).contains(&protocol)
    }

    fn check(&self) -> Result<(), Error> {
        if self.schema != 1 {
            return Err(Error::Invalid(format!(
                "pack.json has schema {}, this launcher reads 1",
                self.schema
            )));
        }
        if !valid_id(&self.id) {
            return Err(Error::Invalid(format!(
                "id {:?} is not 3 to 32 of a-z, 0-9 and -, not starting or ending with -",
                self.id
            )));
        }
        if !valid_version(&self.version) {
            return Err(Error::Invalid(format!(
                "version {:?} is not 1 to 32 of A-Z, a-z, 0-9, . + or -",
                self.version
            )));
        }
        if !valid_name(&self.name) {
            return Err(Error::Invalid(
                "name is not 1 to 64 characters without control characters".into(),
            ));
        }
        if self.protocol.min > self.protocol.max {
            return Err(Error::Invalid(format!(
                "protocol min {} is more than max {}",
                self.protocol.min, self.protocol.max
            )));
        }
        if self.files.len() > PACK_FILES_MAX {
            return Err(Error::Limit(format!(
                "pack lists {} files, the limit is {PACK_FILES_MAX}",
                self.files.len()
            )));
        }
        let mut total: u64 = 0;
        for f in &self.files {
            path::check(&f.path)?;
            if f.path == PACK_JSON {
                return Err(Error::Invalid(format!("{PACK_JSON} cannot list itself")));
            }
            if self.kind == PackKind::Resource && !resource_path_ok(&f.path) {
                return Err(Error::Invalid(format!(
                    "{:?} is not a path a resource pack may name (textures, ambience and fonts only)",
                    f.path
                )));
            }
            if !crate::is_hash(&f.sha256) {
                return Err(Error::Invalid(format!(
                    "file {:?}: sha256 is not 64 lowercase hex digits",
                    f.path
                )));
            }
            if f.size > PACK_FILE_MAX {
                return Err(Error::Limit(format!(
                    "file {:?} is {} bytes, the limit is {PACK_FILE_MAX}",
                    f.path, f.size
                )));
            }
            total = total
                .checked_add(f.size)
                .ok_or_else(|| Error::Limit("the pack's total size overflows".into()))?;
            if total > PACK_TOTAL_MAX {
                return Err(Error::Limit(format!(
                    "the pack is over {PACK_TOTAL_MAX} bytes in total"
                )));
            }
        }
        path::check_set(self.files.iter().map(|f| f.path.as_str()))?;
        Ok(())
    }
}

/// Check an unpacked pack folder against its manifest. The folder must hold `pack.json` and
/// exactly the listed files: no other file, no other folder, and no links anywhere. Each listed
/// file must have the size and SHA-256 that the manifest pins. In a resource pack, each block tile
/// must also be a PNG of [`TILE_SIZE`] by [`TILE_SIZE`] pixels; its header is read, not decoded.
///
/// `pack.json` itself is not re-read here: the caller reads it, parses it with
/// [`PackManifest::parse`] and matches the pack's name to the folder.
pub fn check_dir(dir: &Path, m: &PackManifest) -> Result<(), Error> {
    let listed: HashSet<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    // The folders above each listed path are the only folders a pack may have.
    let mut folders = HashSet::new();
    for p in m.files.iter().map(|f| f.path.as_str()) {
        folders.extend(p.match_indices('/').map(|(i, _)| &p[..i]));
    }
    let mut found = HashSet::new();
    walk(dir, "", &folders, &mut found)?;

    if !found.contains(PACK_JSON) {
        return Err(Error::Invalid(format!("{PACK_JSON} is missing")));
    }
    if let Some(extra) = found
        .iter()
        .find(|n| n.as_str() != PACK_JSON && !listed.contains(n.as_str()))
    {
        return Err(Error::Invalid(format!(
            "{extra:?} is not listed in pack.json"
        )));
    }
    for f in &m.files {
        if !found.contains(f.path.as_str()) {
            return Err(Error::Invalid(format!(
                "{:?} is listed in pack.json but missing",
                f.path
            )));
        }
        check_file(&dir.join(&f.path), f, m.kind)?;
    }
    Ok(())
}

/// Walk `dir` without following links. Every regular file goes into `found` by its path with
/// `/` between components. A link, a folder no listed path lies under, or anything that is not a
/// file or folder is refused.
fn walk(
    dir: &Path,
    rel: &str,
    folders: &HashSet<&str>,
    found: &mut HashSet<String>,
) -> Result<(), Error> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            return Err(Error::Invalid(format!("a name in {rel:?} is not UTF-8")));
        };
        let p = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        // `file_type` does not follow links, so a link shows up here as a link.
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(Error::Invalid(format!(
                "{p:?} is a link; a pack cannot contain links"
            )));
        }
        if kind.is_dir() {
            if !folders.contains(p.as_str()) {
                return Err(Error::Invalid(format!(
                    "folder {p:?} is not listed in pack.json"
                )));
            }
            walk(&entry.path(), &p, folders, found)?;
        } else if kind.is_file() {
            found.insert(p);
            // a folder stuffed with files is refused before it costs memory
            if found.len() > PACK_FILES_MAX + 1 {
                return Err(Error::Limit("the pack folder holds too many files".into()));
            }
        } else {
            return Err(Error::Invalid(format!("{p:?} is not a file or a folder")));
        }
    }
    Ok(())
}

/// One listed file: a regular file of the pinned size, with the pinned hash, and a tile's
/// PNG header for a resource pack.
fn check_file(full: &Path, f: &PackFile, kind: PackKind) -> Result<(), Error> {
    let meta = fs::symlink_metadata(full)?;
    if !meta.is_file() {
        return Err(Error::Invalid(format!(
            "{:?} is not a regular file",
            f.path
        )));
    }
    if meta.len() != f.size {
        return Err(Error::Invalid(format!(
            "{:?} is {} bytes, pack.json says {}",
            f.path,
            meta.len(),
            f.size
        )));
    }
    let bytes = fs::read(full)?;
    if sha256_hex(&bytes) != f.sha256 {
        return Err(Error::Invalid(format!(
            "{:?} does not match its sha256 in pack.json",
            f.path
        )));
    }
    if kind == PackKind::Resource && f.path.starts_with("blocks/tiles/") {
        check_tile(&bytes, &f.path)?;
    }
    Ok(())
}

/// The PNG signature, then the IHDR chunk's type, then its width and height as big-endian u32s.
/// Those are the first 24 bytes; nothing past them is read, so the picture is not decoded.
fn check_tile(bytes: &[u8], path: &str) -> Result<(), Error> {
    let Some(head) = bytes.get(..24) else {
        return Err(Error::Invalid(format!(
            "{path:?} is not a PNG (shorter than a PNG header)"
        )));
    };
    if head[..8] != PNG_SIGNATURE || head[8..12] != 13u32.to_be_bytes() || head[12..16] != *b"IHDR" {
        return Err(Error::Invalid(format!("{path:?} is not a PNG")));
    }
    let w = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
    let h = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
    if w != TILE_SIZE || h != TILE_SIZE {
        return Err(Error::Invalid(format!(
            "{path:?} is {w}x{h} pixels, a tile must be {TILE_SIZE}x{TILE_SIZE}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TempDir;

    const SHA: &str = "cd00000000000000000000000000000000000000000000000000000000000002";

    /// A resource pack's `pack.json` text, `files` given as (path, sha256, size).
    fn json<S: AsRef<str>, H: AsRef<str>>(files: &[(S, H, u64)]) -> String {
        let list: Vec<String> = files
            .iter()
            .map(|(p, sha, size)| {
                format!(
                    r#"{{ "path": "{}", "sha256": "{}", "size": {size} }}"#,
                    p.as_ref(),
                    sha.as_ref()
                )
            })
            .collect();
        format!(
            r#"{{ "schema": 1, "id": "cosy-tiles", "version": "1.0.0", "kind": "resource", "name": "Cosy tiles", "protocol": {{ "min": 14, "max": 14 }}, "files": [{}] }}"#,
            list.join(", ")
        )
    }

    /// The same pack as a content pack.
    fn content(text: &str) -> String {
        text.replace(r#""kind": "resource""#, r#""kind": "content""#)
    }

    fn parse_text(text: &str) -> Result<(PackManifest, String), Error> {
        PackManifest::parse(text.as_bytes())
    }

    /// A tiny PNG: the signature and the IHDR chunk, which is all the check reads.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = PNG_SIGNATURE.to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v
    }

    /// A pack folder with `files` written under a fresh temp dir, and its manifest. `kind` is
    /// "resource" or "content".
    fn make_pack(kind: &str, files: &[(&str, Vec<u8>)]) -> (TempDir, PackManifest) {
        let tmp = TempDir::new("pack");
        let list: Vec<(&str, String, u64)> = files
            .iter()
            .map(|(p, b)| (*p, sha256_hex(b), b.len() as u64))
            .collect();
        let text = json(&list).replace(r#""kind": "resource""#, &format!(r#""kind": "{kind}""#));
        let (m, _) = parse_text(&text).unwrap();
        fs::write(tmp.0.join(PACK_JSON), text.as_bytes()).unwrap();
        for (p, b) in files {
            let full = tmp.0.join(p);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, b).unwrap();
        }
        (tmp, m)
    }

    fn tiles_and_sounds() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("blocks/tiles/grass_top.png", png(128, 128)),
            ("blocks/tiles/grass_top.height.png", png(128, 128)),
            ("sounds/ambience/rain.wav", b"RIFF....WAVEfmt ".to_vec()),
            ("fonts/ui.ttf", b"font bytes".to_vec()),
        ]
    }

    fn is_invalid(r: Result<(), Error>) -> bool {
        matches!(r, Err(Error::Invalid(_)))
    }

    #[test]
    fn good_resource_manifest_parses_and_hash_is_stable() {
        let bytes = json(&[
            ("blocks/tiles/grass_top.png", SHA, 1234),
            ("fonts/ui.ttf", SHA, 10),
        ])
        .into_bytes();
        let (m, hash) = PackManifest::parse(&bytes).unwrap();
        assert_eq!(m.id, "cosy-tiles");
        assert_eq!(m.kind, PackKind::Resource);
        assert_eq!(m.files.len(), 2);
        assert!(m.supports(14));
        assert!(!m.supports(13) && !m.supports(15));
        assert!(crate::is_hash(&hash));
        assert_eq!(hash, blake3::hash(&bytes).to_hex().to_string());
        assert_eq!(hash, pack_hash(&bytes));
        let (_, again) = PackManifest::parse(&bytes).unwrap();
        assert_eq!(hash, again);
        let mut other = bytes.clone();
        other.push(b' ');
        assert_ne!(pack_hash(&other), hash);
    }

    #[test]
    fn content_pack_takes_any_checked_path() {
        let bytes = content(&json(&[
            ("data/blocks.json", SHA, 1),
            ("shaders/block.wesl", SHA, 1),
        ]))
        .into_bytes();
        let (m, _) = PackManifest::parse(&bytes).unwrap();
        assert_eq!(m.kind, PackKind::Content);
    }

    #[test]
    fn bad_ids_refused() {
        let long = "a".repeat(33);
        for id in ["Cosy", "cosy_tiles", "-cosy", "cosy-", "ab", long.as_str()] {
            let text = json(&[("fonts/ui.ttf", SHA, 1)]).replace("cosy-tiles", id);
            assert!(
                matches!(parse_text(&text), Err(Error::Invalid(_))),
                "should refuse id {id:?}"
            );
        }
        let ok = json(&[("fonts/ui.ttf", SHA, 1)]).replace("cosy-tiles", &"a".repeat(32));
        assert!(parse_text(&ok).is_ok());
    }

    #[test]
    fn bad_versions_refused() {
        let long = "1".repeat(33);
        for v in ["", "1.0.0 beta", "1/0", "1:0", long.as_str()] {
            let text = json(&[("fonts/ui.ttf", SHA, 1)])
                .replace(r#""version": "1.0.0""#, &format!(r#""version": "{v}""#));
            assert!(
                matches!(parse_text(&text), Err(Error::Invalid(_))),
                "should refuse version {v:?}"
            );
        }
        let text = json(&[("fonts/ui.ttf", SHA, 1)])
            .replace(r#""version": "1.0.0""#, r#""version": "2.0.0-rc.1+b7""#);
        assert!(parse_text(&text).is_ok());
    }

    #[test]
    fn bad_kind_refused() {
        let text =
            json(&[("fonts/ui.ttf", SHA, 1)]).replace(r#""kind": "resource""#, r#""kind": "mod""#);
        assert!(matches!(parse_text(&text), Err(Error::Json(_))));
    }

    #[test]
    fn min_above_max_refused() {
        let text = json(&[("fonts/ui.ttf", SHA, 1)])
            .replace(r#""min": 14, "max": 14"#, r#""min": 15, "max": 14"#);
        assert!(is_invalid(parse_text(&text).map(|_| ())));
    }

    #[test]
    fn names_refused() {
        let long = "n".repeat(65);
        for name in ["", "a\\u0007b", "a\\u000ab", long.as_str()] {
            let text = json(&[("fonts/ui.ttf", SHA, 1)])
                .replace(r#""name": "Cosy tiles""#, &format!(r#""name": "{name}""#));
            assert!(parse_text(&text).is_err(), "should refuse name {name:?}");
        }
        let text = json(&[("fonts/ui.ttf", SHA, 1)]).replace(
            r#""name": "Cosy tiles""#,
            &format!(r#""name": "{}""#, "ñ".repeat(64)),
        );
        assert!(parse_text(&text).is_ok());
    }

    #[test]
    fn the_base_font_can_be_replaced() {
        assert!(resource_path_ok("fonts/PressStart2P-Regular.ttf"));
        assert!(!resource_path_ok("fonts/Press Start.ttf"));
    }

    #[test]
    fn resource_paths_outside_the_allow_list_refused() {
        for p in [
            "data/blocks.json",
            "blocks/tiles/sub/a.png",
            "blocks/tiles/Grass.png",
            "blocks/tiles/grass.jpg",
            "blocks/tiles/.png",
            "blocks/tiles/grass.height.height.png",
            "fonts/ui.otf",
            "sounds/ambience/rain.mp3",
            "sounds/rain.wav",
            "shaders/block.wesl",
            "assets/shaders/block_vertex.wesl",
            "shaders/far_march.wgsl",
            "pack.json",
        ] {
            let text = json(&[(p, SHA, 1)]);
            assert!(
                is_invalid(parse_text(&text).map(|_| ())),
                "should refuse {p:?}"
            );
        }
        for p in [
            "blocks/tiles/grass_top.png",
            "blocks/tiles/grass_top.height.png",
            "blocks/tiles/grass_top.glow.png",
            "sounds/ambience/rain_2.wav",
            "fonts/ui_2.ttf",
        ] {
            let text = json(&[(p, SHA, 1)]);
            assert!(parse_text(&text).is_ok(), "should accept {p:?}");
        }
    }

    #[test]
    fn bad_path_and_duplicate_paths_refused() {
        let text = json(&[("../x", SHA, 1)]);
        assert!(parse_text(&text).is_err());
        let text = content(&json(&[
            ("data/Blocks.json", SHA, 1),
            ("data/blocks.json", SHA, 1),
        ]));
        assert!(is_invalid(parse_text(&text).map(|_| ())));
    }

    #[test]
    fn bad_hash_and_size_refused() {
        let text = json(&[("fonts/ui.ttf", "XYZ", 1)]);
        assert!(is_invalid(parse_text(&text).map(|_| ())));
        let text = json(&[("fonts/ui.ttf", SHA, PACK_FILE_MAX + 1)]);
        assert!(matches!(parse_text(&text), Err(Error::Limit(_))));
    }

    #[test]
    fn too_many_files_refused() {
        let names: Vec<String> = (0..=PACK_FILES_MAX).map(|i| format!("f{i}")).collect();
        let files: Vec<(&str, &str, u64)> = names.iter().map(|n| (n.as_str(), SHA, 1)).collect();
        let text = content(&json(&files));
        assert!(matches!(parse_text(&text), Err(Error::Limit(_))));
        let text = content(&json(&files[..PACK_FILES_MAX]));
        assert!(parse_text(&text).is_ok());
    }

    #[test]
    fn total_over_limit_refused() {
        let names: Vec<String> = (0..17).map(|i| format!("blocks/tiles/t{i}.png")).collect();
        let files: Vec<(&str, &str, u64)> = names
            .iter()
            .map(|n| (n.as_str(), SHA, PACK_FILE_MAX))
            .collect();
        // 17 files of 16 MiB is 272 MiB; 16 of them is exactly the limit.
        assert!(matches!(parse_text(&json(&files)), Err(Error::Limit(_))));
        assert!(parse_text(&json(&files[..16])).is_ok());
    }

    #[test]
    fn oversize_pack_json_refused() {
        let bytes = vec![b' '; PACK_JSON_MAX + 1];
        assert!(matches!(PackManifest::parse(&bytes), Err(Error::Limit(_))));
        assert!(matches!(
            PackManifest::parse(b"not json"),
            Err(Error::Json(_))
        ));
    }

    #[test]
    fn check_dir_accepts_the_pack() {
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        check_dir(&tmp.0, &m).unwrap();
    }

    #[test]
    fn check_dir_accepts_content_pack_with_any_path() {
        let (tmp, m) = make_pack(
            "content",
            &[
                ("data/blocks.json", b"[]".to_vec()),
                ("shaders/x.wesl", b"x".to_vec()),
            ],
        );
        check_dir(&tmp.0, &m).unwrap();
    }

    #[test]
    fn extra_file_and_folder_refused() {
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        fs::write(tmp.0.join("blocks/tiles/extra.png"), png(128, 128)).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
        fs::remove_file(tmp.0.join("blocks/tiles/extra.png")).unwrap();
        check_dir(&tmp.0, &m).unwrap();

        fs::create_dir_all(tmp.0.join("data")).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }

    #[test]
    fn missing_file_refused() {
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        fs::remove_file(tmp.0.join("fonts/ui.ttf")).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
        fs::remove_file(tmp.0.join(PACK_JSON)).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }

    #[test]
    fn changed_byte_and_size_refused() {
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        fs::write(tmp.0.join("fonts/ui.ttf"), b"font bytez").unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
        fs::write(tmp.0.join("fonts/ui.ttf"), b"font bytes, longer").unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }

    #[test]
    fn tile_of_wrong_size_refused() {
        let mut files = tiles_and_sounds();
        files.push(("blocks/tiles/small.png", png(64, 64)));
        let (tmp, m) = make_pack("resource", &files);
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }

    #[test]
    fn non_png_tile_refused() {
        let mut files = tiles_and_sounds();
        files.push((
            "blocks/tiles/rock.png",
            b"this is text, not a picture".to_vec(),
        ));
        let (tmp, m) = make_pack("resource", &files);
        assert!(is_invalid(check_dir(&tmp.0, &m)));

        let mut files = tiles_and_sounds();
        files.push(("blocks/tiles/tiny.png", b"PNG".to_vec()));
        let (tmp, m) = make_pack("resource", &files);
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }

    #[test]
    fn tile_check_is_for_resource_packs_only_for_tiles() {
        // A content pack's files are not read as tiles, so a text file under a tile name passes.
        let (tmp, m) = make_pack(
            "content",
            &[(
                "blocks/tiles/rock.png",
                b"this is text, not a picture".to_vec(),
            )],
        );
        check_dir(&tmp.0, &m).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_refused() {
        use std::os::unix::fs::symlink;

        // A listed file that is a link to a real file of the same content.
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        let outside = TempDir::new("outside");
        fs::write(outside.0.join("ui.ttf"), b"font bytes").unwrap();
        fs::remove_file(tmp.0.join("fonts/ui.ttf")).unwrap();
        symlink(outside.0.join("ui.ttf"), tmp.0.join("fonts/ui.ttf")).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));

        // A folder that is a link to another folder.
        let (tmp, m) = make_pack("resource", &tiles_and_sounds());
        let outside = TempDir::new("outside-dir");
        fs::write(outside.0.join("ui.ttf"), b"font bytes").unwrap();
        fs::remove_dir_all(tmp.0.join("fonts")).unwrap();
        symlink(&outside.0, tmp.0.join("fonts")).unwrap();
        assert!(is_invalid(check_dir(&tmp.0, &m)));
    }
}
