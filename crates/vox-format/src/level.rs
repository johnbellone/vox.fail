//! A world as a folder: `world.ron` for what people read, and the blocks as zone blobs in
//! `zones/`. Each zone is `zones/<x>_<z>.blocks`, a [`Zone`] as [`crate::zone`] writes it.
//!
//! ```text
//! world.ron          name, about, bounds, the block palette by name, settings, entities
//! zones/0_0.blocks   the blocks of zone 0,0 (chunk columns 0..16, 0..16), a zone blob
//! zones/-1_0.blocks  and so on; a zone with no blocks has no file
//! ```
//!
//! RON is for the readable part: a person can open `world.ron` and see the name, the palette
//! and the doorways. The blocks stay in zone blobs, because a world's blocks are far too many
//! to read and are already stored, compressed and hashed, that way. Zone ids refer to the
//! `palette` list (id = index + 1, 0 is air), so a folder can be read by a build whose block
//! list is in another order: [`Level::fill`] maps each name to that build's id.
//!
//! This is the level-as-files step of ADR 0007 decision 12 (`docs/design/world-format.md`,
//! "Levels as files"). A JSON level ([`vox_core::level`]) converts to a folder with
//! [`Level::from_json`] and [`Level::write_dir`], and back with [`Level::read_dir`]; both
//! give the same blocks and entities. The folder functions use the file system, so they are
//! not built for wasm32.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vox_core::{
    Bounds, CHUNK, Chunk, ChunkKey, World,
    entity::{Component, Settings},
    level as json_level,
};

use crate::{
    Error,
    zone::{Zone, ZoneKey, zone_of},
};

#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// The readable part of a world folder.
#[cfg(not(target_arch = "wasm32"))]
const WORLD_FILE: &str = "world.ron";
/// Where the zone blobs are, under the folder.
#[cfg(not(target_arch = "wasm32"))]
const ZONES_DIR: &str = "zones";
/// The extension of a zone blob's file name.
#[cfg(not(target_arch = "wasm32"))]
const BLOCKS_EXT: &str = ".blocks";
/// Largest `world.ron` read, in bytes.
#[cfg(not(target_arch = "wasm32"))]
const MAX_WORLD_FILE: u64 = 64 << 20;
/// Most zone files a folder may hold. A level is far smaller than a whole 256 km map (2000 by
/// 2000 zones of 128 m); 4096 zones is a square 64 zones (8 km) across. The cap only stops a
/// folder of many thousands of files from being read.
#[cfg(not(target_arch = "wasm32"))]
const MAX_ZONES: usize = 4096;
/// Most zone bytes a folder may hold in all. Real zones are kilobytes, so this is far more than
/// a level needs; it bounds what a folder can make a read take.
#[cfg(not(target_arch = "wasm32"))]
const MAX_ZONE_BYTES: u64 = 1 << 30;

/// What a world folder's `world.ron` says. Blocks are not here: they are in the zones.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WorldFile {
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// The size the world takes, if the level gave one (else [`Bounds::default`]).
    #[serde(default)]
    pub bounds: Option<Bounds>,
    /// The block names the zones' ids refer to: id = index + 1, 0 is air.
    pub palette: Vec<String>,
    /// The level's `world` object without its entities, as JSON (`null` when there is none).
    #[serde(default)]
    pub settings: Value,
    /// The level's other components (portals, objective, painted biomes), in the order
    /// [`vox_core::level::entities`] gives them. The settings are not here: see `settings`.
    #[serde(default)]
    pub entities: Vec<Component>,
}

/// A world: what `world.ron` says, and its zones' blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub file: WorldFile,
    /// Sorted by key, each non-empty.
    pub zones: Vec<Zone>,
}

impl Level {
    /// A JSON level as a folder's contents. `palette` is the block list the level's names are
    /// looked up in (`vox_core::palette_names` of `data/blocks.json`); the folder keeps all of
    /// it, so its ids match the JSON's.
    pub fn from_json(text: &str, palette: &[String]) -> Result<Level, Error> {
        let v: Value = serde_json::from_str(text).map_err(|e| Error(e.to_string()))?;
        let text_of = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let bounds = json_level::bounds(text);
        let kinds = u16::try_from(palette.len()).map_err(|_| Error("a palette of more than 65535 blocks".into()))?;
        let mut world = World::new(bounds.unwrap_or_default(), kinds);
        json_level::fill(&mut world, text, palette).map_err(Error)?;

        // the settings are one of the entities, and go to their own field
        let mut settings = Value::Object(serde_json::Map::new());
        let mut entities = Vec::new();
        for c in json_level::entities(text).map_err(Error)? {
            match c {
                Component::Settings(s) => {
                    settings = serde_json::from_str(&s.json).map_err(|e| Error(format!("settings: {e}")))?;
                }
                other => entities.push(other),
            }
        }

        let mut by_zone: BTreeMap<ZoneKey, Vec<(ChunkKey, &Chunk)>> = BTreeMap::new();
        for k in world.keys() {
            if let Some(c) = world.chunk(k) {
                by_zone.entry(zone_of(k)).or_default().push((k, c));
            }
        }
        // written the way Zone writes its chunks (sorted by y, z, x), so a read-back Level is
        // equal to this one; the BTreeMap keeps the zones sorted by key
        let zones = by_zone
            .into_iter()
            .map(|(key, mut chunks)| {
                chunks.sort_by_key(|(k, _)| (k.0[1], k.0[2], k.0[0]));
                Zone::from_chunks(key, 0, chunks)
            })
            .collect();

        Ok(Level {
            file: WorldFile {
                name: text_of("name"),
                about: text_of("about"),
                bounds,
                palette: palette.to_vec(),
                settings,
                entities,
            },
            zones,
        })
    }

    /// The world's size, if it gave one.
    pub fn bounds(&self) -> Option<Bounds> {
        self.file.bounds
    }

    /// The settings as JSON text; `{}` when there are none.
    pub fn settings_json(&self) -> String {
        settings_text(&self.file.settings)
    }

    /// The level's components, as [`vox_core::level::entities`] gives them for the JSON this
    /// folder came from: the entities in order, then the settings last.
    pub fn components(&self) -> Vec<Component> {
        let mut out = self.file.entities.clone();
        out.push(Component::Settings(Settings { json: self.settings_json() }));
        out
    }

    /// Put the blocks into `world`, only the cells inside its bounds. `palette` is the block
    /// list of this build; each name in the folder's palette is looked up in it, and a name
    /// it doesn't have is an error (named), before anything is set. Air in the zones is left
    /// as it is: the folder's chunks hold the blocks, so a fresh world gets exactly them.
    /// Returns how many blocks were set.
    pub fn fill(&self, world: &mut World, palette: &[String]) -> Result<usize, Error> {
        // ids are u16, so a build's palette longer than that can't be numbered
        if palette.len() > usize::from(u16::MAX) {
            return Err(Error("a palette of more than 65535 blocks".into()));
        }
        let map: Vec<u16> = self
            .file
            .palette
            .iter()
            .map(|name| {
                palette
                    .iter()
                    .position(|n| n == name)
                    .map(|i| i as u16 + 1)
                    .ok_or_else(|| Error(format!("no block called \"{name}\"")))
            })
            .collect::<Result<_, _>>()?;

        let mut set = 0;
        for z in &self.zones {
            for (k, chunk) in z.decode_chunks()? {
                // the chunk's lowest block in i64: a key from a folder can be any i32, and
                // key * 32 overflows i32 (ChunkKey::origin would panic in a debug build)
                let origin = k.0.map(|v| i64::from(v) * i64::from(CHUNK));
                if !box_overlaps(origin, &world.bounds) {
                    continue;
                }
                for y in 0..CHUNK {
                    for dz in 0..CHUNK {
                        for x in 0..CHUNK {
                            let Some(c) = cell_in(origin, [x, y, dz], &world.bounds) else {
                                continue;
                            };
                            let id = chunk.get(c);
                            if id == 0 {
                                continue;
                            }
                            let target = map
                                .get(usize::from(id) - 1)
                                .copied()
                                .ok_or_else(|| Error(format!("block id {id} isn't in the folder's palette")))?;
                            world.set(c, target);
                            set += 1;
                        }
                    }
                }
            }
        }
        Ok(set)
    }

    /// Write the folder: `world.ron`, and each zone as `zones/<key>.blocks`. Zone blobs in
    /// `zones/` that this level doesn't have are removed, so the folder is this level after.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn write_dir(&self, dir: &Path) -> Result<(), Error> {
        let zones_dir = dir.join(ZONES_DIR);
        fs::create_dir_all(&zones_dir)?;
        let text = ron::ser::to_string_pretty(&self.file, ron::ser::PrettyConfig::default())
            .map_err(|e| Error(format!("{WORLD_FILE}: {e}")))?;
        let mut keep = std::collections::BTreeSet::new();
        for z in &self.zones {
            let (blob, _) = z.encode()?;
            // what is written must read back: read_dir refuses a blob this big
            if blob.len() > crate::zone::MAX_DATA {
                return Err(Error(format!("zone {} is too big to write", z.key)));
            }
            let name = format!("{}{BLOCKS_EXT}", z.key);
            fs::write(zones_dir.join(&name), blob)?;
            keep.insert(name);
        }
        fs::write(dir.join(WORLD_FILE), text)?;
        for entry in fs::read_dir(&zones_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(BLOCKS_EXT) && !keep.contains(&name) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Read a folder written by [`Level::write_dir`] (or made by hand): checked, never panics.
    /// A zone whose file name isn't its key's `<x>_<z>.blocks` is refused, as is a file over
    /// its size cap, anything that isn't a regular file (a symlink included), an entity that
    /// doesn't validate, and a folder with more than [`MAX_ZONES`] zone files or more than
    /// [`MAX_ZONE_BYTES`] of them. A folder with no `zones/` has no blocks.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_dir(dir: &Path) -> Result<Level, Error> {
        let text = read_capped(&dir.join(WORLD_FILE), MAX_WORLD_FILE)?;
        let text = String::from_utf8(text).map_err(|_| Error(format!("{WORLD_FILE} isn't UTF-8")))?;
        let file: WorldFile = ron::de::from_str(&text).map_err(|e| Error(format!("{WORLD_FILE}: {e}")))?;
        check_file(&file)?;

        // list the zone files and add up their sizes before reading any, so a folder that is
        // too big is refused early
        let zones_dir = dir.join(ZONES_DIR);
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        let mut total = 0u64;
        if zones_dir.is_dir() {
            for entry in fs::read_dir(&zones_dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.ends_with(BLOCKS_EXT) {
                    continue;
                }
                if found.len() == MAX_ZONES {
                    return Err(Error(format!("more than {MAX_ZONES} zone files")));
                }
                let path = entry.path();
                total = total.saturating_add(regular_file(&path)?.len());
                if total > MAX_ZONE_BYTES {
                    return Err(Error(format!("the zone files are more than {MAX_ZONE_BYTES} bytes")));
                }
                found.push((name, path));
            }
        }

        // the sizes above are from the file system; the bytes actually read are counted too,
        // in case a file grew between the two
        let mut read = 0u64;
        let mut zones = Vec::with_capacity(found.len());
        for (name, path) in found {
            let bytes = read_capped(&path, crate::zone::MAX_DATA as u64)?;
            read += bytes.len() as u64;
            if read > MAX_ZONE_BYTES {
                return Err(Error(format!("the zone files are more than {MAX_ZONE_BYTES} bytes")));
            }
            let zone = Zone::decode(&bytes)?;
            if format!("{}{BLOCKS_EXT}", zone.key) != name {
                return Err(Error(format!("zones/{name} holds zone {}", zone.key)));
            }
            zones.push(zone);
        }
        zones.sort_by_key(|z| z.key);
        Ok(Level { file, zones })
    }
}

/// Whether the chunk box at `origin` (32 blocks a side) shares a block with `bounds`. Done in
/// i64, where a key's origin cannot overflow.
fn box_overlaps(origin: [i64; 3], bounds: &Bounds) -> bool {
    (0..3).all(|i| origin[i] < i64::from(bounds.hi[i]) && origin[i] + i64::from(CHUNK) > i64::from(bounds.lo[i]))
}

/// The cell at `origin + offset`, if it is inside `bounds`. The sum is checked, and the result
/// is narrowed to a cell only once it is known to be in the world.
fn cell_in(origin: [i64; 3], offset: [i32; 3], bounds: &Bounds) -> Option<[i32; 3]> {
    let mut c = [0i32; 3];
    for (i, slot) in c.iter_mut().enumerate() {
        let v = origin[i].checked_add(i64::from(offset[i]))?;
        if v < i64::from(bounds.lo[i]) || v >= i64::from(bounds.hi[i]) {
            return None;
        }
        *slot = i32::try_from(v).ok()?;
    }
    Some(c)
}

/// What a folder's `world.ron` may say, checked as values from the network are: every entity
/// validates, and the settings are a JSON object (or none) that validates as settings.
#[cfg(not(target_arch = "wasm32"))]
fn check_file(file: &WorldFile) -> Result<(), Error> {
    for (i, c) in file.entities.iter().enumerate() {
        // the settings have their own field; a second copy here would make two
        if matches!(c, Component::Settings(_)) {
            return Err(Error(format!(
                "{WORLD_FILE}: entity {i} is the settings; they go in `settings`"
            )));
        }
        c.validate()
            .map_err(|e| Error(format!("{WORLD_FILE}: entity {i}: {e}")))?;
    }
    if !matches!(file.settings, Value::Null | Value::Object(_)) {
        return Err(Error(format!("{WORLD_FILE}: settings must be a JSON object or null")));
    }
    Component::Settings(Settings {
        json: settings_text(&file.settings),
    })
    .validate()
    .map_err(|e| Error(format!("{WORLD_FILE}: settings: {e}")))
}

/// The settings as JSON text: `null` (none) is `{}`.
fn settings_text(v: &Value) -> String {
    match v {
        Value::Null => "{}".into(),
        v => v.to_string(),
    }
}

/// The metadata of a regular file. A symlink is refused, not followed; so are directories and
/// anything else that isn't a plain file.
#[cfg(not(target_arch = "wasm32"))]
fn regular_file(path: &Path) -> Result<fs::Metadata, Error> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(Error(format!("{} isn't a regular file", path.display())));
    }
    Ok(meta)
}

/// The bytes of a regular file of at most `max` bytes. The read is capped too, so a file that
/// grows while it is read is refused rather than read to its end.
#[cfg(not(target_arch = "wasm32"))]
fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, Error> {
    let too_big = || Error(format!("{} is bigger than the limit of {max} bytes", path.display()));
    if regular_file(path)?.len() > max {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(too_big());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::{entity::Spawn, palette_names};

    /// `data/` at the repository root.
    fn data_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
    }

    fn palette() -> Vec<String> {
        palette_names(&fs::read_to_string(data_dir().join("blocks.json")).unwrap()).unwrap()
    }

    /// A folder under the temp dir, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let p = std::env::temp_dir().join(format!("vox-level-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            TempDir(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn level_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                level_files(&p, out);
            } else if p.extension().is_some_and(|e| e == "json") {
                out.push(p);
            }
        }
    }

    /// The same blocks, cell by cell, and the same chunks (versions aside).
    fn same_blocks(a: &World, b: &World) {
        assert_eq!(a.bounds, b.bounds);
        assert_eq!(a.keys(), b.keys(), "chunks differ");
        assert_eq!(a.count(), b.count());
        for k in a.keys() {
            let (Some(ca), Some(cb)) = (a.chunk(k), b.chunk(k)) else {
                panic!("chunk {k:?} is missing");
            };
            let o = k.origin();
            for y in 0..CHUNK {
                for z in 0..CHUNK {
                    for x in 0..CHUNK {
                        let c = [o[0] + x, o[1] + y, o[2] + z];
                        assert_eq!(ca.get(c), cb.get(c), "block at {c:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_data_level_is_the_same_as_a_folder() {
        let pal = palette();
        let mut files = Vec::new();
        level_files(&data_dir().join("levels"), &mut files);
        assert!(files.len() >= 5, "found {} levels", files.len());
        for path in files {
            let text = fs::read_to_string(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let started = std::time::Instant::now();
            let level = Level::from_json(&text, &pal).unwrap_or_else(|e| panic!("{name}: {e}"));
            let dir = TempDir::new(&name);
            level.write_dir(&dir.0).unwrap_or_else(|e| panic!("{name}: {e}"));
            let back = Level::read_dir(&dir.0).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(back.file, level.file, "{name}: world.ron");
            // zones list their chunks in the order they were written (sorted), which a read
            // doesn't keep, so compare them in key order
            let by_key = |zs: &[Zone]| -> Vec<Zone> {
                zs.iter()
                    .map(|z| {
                        let mut z = z.clone();
                        z.chunks.sort_by_key(|(k, _, _)| *k);
                        z
                    })
                    .collect()
            };
            assert_eq!(by_key(&back.zones), by_key(&level.zones), "{name}: zones");

            let mut direct = World::new(level.bounds().unwrap_or_default(), pal.len() as u16);
            json_level::fill(&mut direct, &text, &pal).unwrap();
            let mut from_dir = World::new(level.bounds().unwrap_or_default(), pal.len() as u16);
            back.fill(&mut from_dir, &pal).unwrap();
            same_blocks(&direct, &from_dir);

            assert_eq!(back.components(), json_level::entities(&text).unwrap(), "{name}: components");
            assert_eq!(back.file.name, serde_json::from_str::<Value>(&text).unwrap()["name"].as_str().unwrap_or(""));
            println!("{name}: {} zones, {} blocks, round trip {:?}", back.zones.len(), from_dir.count(), started.elapsed());
        }
    }

    #[test]
    fn a_block_the_palette_lacks_is_named() {
        let pal = palette();
        let text = r#"{"name": "crafted", "boxes": [{ "block": "stone", "from": [0, 0, 0], "to": [2, 2, 2] }]}"#;
        let level = Level::from_json(text, &pal).unwrap();
        let dir = TempDir::new("missing-name");
        level.write_dir(&dir.0).unwrap();
        // the same folder, with its palette's "stone" renamed to a block this build doesn't have
        let ron_path = dir.0.join(WORLD_FILE);
        let ron = fs::read_to_string(&ron_path).unwrap();
        assert_eq!(ron.matches("\"stone\"").count(), 1);
        fs::write(&ron_path, ron.replace("\"stone\"", "\"lava\"")).unwrap();

        let back = Level::read_dir(&dir.0).unwrap();
        let mut world = World::new(Bounds::default(), pal.len() as u16);
        let err = back.fill(&mut world, &pal).unwrap_err();
        assert!(err.0.contains("lava"), "{err}");
        assert_eq!(world.count(), 0, "nothing is set when a name is missing");
    }

    #[test]
    fn a_zone_file_with_the_wrong_name_is_refused() {
        let pal = palette();
        let text = r#"{"boxes": [{ "block": "stone", "from": [0, 0, 0], "to": [2, 2, 2] }]}"#;
        let level = Level::from_json(text, &pal).unwrap();
        assert_eq!(level.zones.len(), 1);
        let dir = TempDir::new("wrong-zone-name");
        level.write_dir(&dir.0).unwrap();
        let zones = dir.0.join(ZONES_DIR);
        fs::rename(zones.join("0_0.blocks"), zones.join("3_3.blocks")).unwrap();
        let err = Level::read_dir(&dir.0).unwrap_err();
        assert!(err.0.contains("3_3.blocks"), "{err}");
    }

    #[test]
    fn writing_again_removes_zones_the_level_no_longer_has() {
        let pal = palette();
        let with = Level::from_json(r#"{"boxes": [{ "block": "stone", "from": [0, 0, 0], "to": [2, 2, 2] }]}"#, &pal).unwrap();
        let without = Level::from_json(r#"{"boxes": []}"#, &pal).unwrap();
        let dir = TempDir::new("stale");
        with.write_dir(&dir.0).unwrap();
        without.write_dir(&dir.0).unwrap();
        assert_eq!(Level::read_dir(&dir.0).unwrap(), without);
    }

    #[test]
    fn a_chunk_key_too_big_for_its_origin_is_skipped_not_a_panic() {
        // the largest x the zone format's key allows, and a y whose origin is past i32
        let pal = palette();
        let mut chunk = Chunk::default();
        chunk.set([0, 0, 0], 1);
        let key = ChunkKey([1_600_000_000, i32::MAX / 2, 0]);
        let zone = Zone::from_chunks(ZoneKey { x: 100_000_000, z: 0 }, 0, [(key, &chunk)]);
        let level = Level {
            file: WorldFile {
                name: "crafted".into(),
                about: String::new(),
                bounds: None,
                palette: vec!["stone".into()],
                settings: Value::Null,
                entities: Vec::new(),
            },
            zones: vec![zone],
        };
        let dir = TempDir::new("crafted-chunk");
        level.write_dir(&dir.0).unwrap();
        assert!(dir.0.join(ZONES_DIR).join("100000000_0.blocks").is_file());

        let back = Level::read_dir(&dir.0).unwrap();
        let mut world = World::new(Bounds::default(), pal.len() as u16);
        assert_eq!(back.fill(&mut world, &pal).unwrap(), 0);
        assert_eq!(world.count(), 0);
    }

    #[test]
    fn an_entity_with_a_non_finite_position_is_refused() {
        let dir = TempDir::new("nan-entity");
        let level = Level {
            file: WorldFile {
                name: "nan".into(),
                about: String::new(),
                bounds: None,
                palette: Vec::new(),
                settings: Value::Null,
                entities: vec![Component::Spawn(Spawn {
                    at: [f32::NAN, 0.0, 0.0],
                    yaw: 0.0,
                })],
            },
            zones: Vec::new(),
        };
        level.write_dir(&dir.0).unwrap();
        let err = Level::read_dir(&dir.0).unwrap_err();
        assert!(err.0.contains("entity 0"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_world_ron_that_is_a_symlink_is_refused() {
        let real = TempDir::new("symlink-target");
        let level = Level::from_json(r#"{"name": "real", "boxes": []}"#, &palette()).unwrap();
        level.write_dir(&real.0).unwrap();
        let dir = TempDir::new("symlink-folder");
        fs::create_dir_all(&dir.0).unwrap();
        std::os::unix::fs::symlink(real.0.join(WORLD_FILE), dir.0.join(WORLD_FILE)).unwrap();
        let err = Level::read_dir(&dir.0).unwrap_err();
        assert!(err.0.contains("regular file"), "{err}");
    }

    #[test]
    fn a_json_level_written_and_read_back_is_equal() {
        // a box across four zones and several chunks in each, so the order of the chunks matters
        let text = r#"{"name": "round trip", "about": "four zones", "world": {"sky": "void"},
            "boxes": [{ "block": "stone", "from": [-40, 0, -40], "to": [40, 6, 40] }]}"#;
        let level = Level::from_json(text, &palette()).unwrap();
        assert!(level.zones.len() > 1, "found {} zones", level.zones.len());
        let dir = TempDir::new("round-trip");
        level.write_dir(&dir.0).unwrap();
        assert_eq!(Level::read_dir(&dir.0).unwrap(), level);
    }
}
