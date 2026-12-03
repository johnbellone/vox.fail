//! Content packs: the blocks a world's required packs add, their names (`<pack>:<name>`) and the
//! ids they take. The rules are in docs/design/content-packs.md (sections a to c and e).
//!
//! The base palette owns ids 1 to 2047; 0 is air. The base is the expanded palette a world uses:
//! the blocks in `data/blocks.json`, then every shape variant (`palette_names_with`;
//! block-catalogue.md, section 7). A world keeps a [`RangeTable`] of every pack it has ever
//! required. Each pack gets a range of 255 ids, starting at `2048 + 255 * k`, and keeps it for
//! good: a removed pack's saved ids keep their meaning, and a pack required again comes back to
//! its own range. [`PackBlocks`] reads one pack's `blocks.json`, [`check_upgrade`] lets a new
//! version only append, and [`merge`] builds the one palette the server and the clients use:
//! names by id (holes are `""`) and the merged blocks JSON, with `{ "name": "" }` in the holes.
//! Nothing here reads files or touches the wire.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

/// Ids 1 to this many belong to the base palette (0 is air). Sized for the expanded palette (bases and shape
/// variants), with room for the families to grow.
pub const BASE_IDS: usize = 2047;
/// A range is this many ids wide, and a pack has at most this many blocks.
pub const RANGE: usize = 255;
/// Ranges a world may ever hold. The highest id is `2047 + 64 * 255 = 18,367`.
pub const MAX_RANGES: usize = 64;

/// The first id of range `k`: `2048 + 255 * k` (the first id after the base). Only for
/// `k < MAX_RANGES` (every table is checked against it).
pub const fn offset(k: usize) -> usize {
    BASE_IDS + 1 + RANGE * k
}

/// The last id of range `k`.
const fn last_id(k: usize) -> usize {
    offset(k) + RANGE - 1
}

// The ids must fit the wire's u16 (`PackRef::offset`) for every range a table may hold.
const _: () = assert!(last_id(MAX_RANGES - 1) <= u16::MAX as usize);

/// A pack id: `[a-z0-9-]`, 3 to 32 characters, not starting or ending with `-` (content-packs.md,
/// b; the same rule as `wire::PackRef` and `vox_dist::pack`).
pub fn valid_pack_id(id: &str) -> bool {
    (3..=32).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A block name inside a pack: `[a-z0-9_]`, 1 to 32 characters (content-packs.md, b).
pub fn valid_block_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A tile name inside a pack: `[a-z0-9_]`, 1 to 64 characters. Clients read `<name>.png` from the
/// pack's folder, so a name must not be able to leave it (no `/`, `\` or `..`).
pub fn valid_tile_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A pack's block list, as its `blocks.json` gives it: the same shape as `data/blocks.json`,
/// without `block_size` (the base's size applies to every pack).
#[derive(Clone, Debug, PartialEq)]
pub struct PackBlocks {
    id: String,
    /// The entries as written. Their `name` is the plain name inside the pack.
    entries: Vec<Value>,
    /// The plain names in order. A world saves these in its `packs` row.
    names: Vec<String>,
}

impl PackBlocks {
    /// Reads `blocks_json` as the block list of pack `id`. Checks the id, the block count, each
    /// name, that no name is given twice, and each block's tile names.
    pub fn parse(id: &str, blocks_json: &str) -> Result<Self, String> {
        if !valid_pack_id(id) {
            return Err(format!("pack id `{id}` must be 3 to 32 of a-z, 0-9 and -"));
        }
        let fail = |why: &str| format!("pack `{id}`: {why}");
        let v: Value = serde_json::from_str(blocks_json).map_err(|e| fail(&e.to_string()))?;
        let top = v.as_object().ok_or_else(|| fail("blocks.json is not an object"))?;
        // A second block_size could disagree with the base's; the base's applies, so refuse it.
        if top.contains_key("block_size") {
            return Err(fail("blocks.json must not repeat block_size"));
        }
        let entries = top
            .get("blocks")
            .and_then(Value::as_array)
            .ok_or_else(|| fail("blocks.json has no blocks array"))?;
        if entries.len() > RANGE {
            return Err(fail(&format!("{} blocks; at most {RANGE} fit a range", entries.len())));
        }
        let mut names = Vec::with_capacity(entries.len());
        let mut seen = BTreeSet::new();
        for e in entries {
            let name = e
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| fail("a block has no name"))?;
            if !valid_block_name(name) {
                return Err(fail(&format!("block name `{name}` must be 1 to 32 of a-z, 0-9 and _")));
            }
            if !seen.insert(name) {
                return Err(fail(&format!("block name `{name}` appears twice")));
            }
            // `top` is the one tile every block needs; the others are optional but just as checked.
            for key in ["top", "side", "bottom", "side_covered"] {
                match e.get(key) {
                    None if key != "top" => {}
                    Some(t) if t.as_str().is_some_and(valid_tile_name) => {}
                    _ => return Err(fail(&format!("block `{name}`: `{key}` must be a tile name of 1 to 64 of a-z, 0-9 and _"))),
                }
            }
            names.push(name.to_string());
        }
        Ok(PackBlocks { id: id.to_string(), entries: entries.clone(), names })
    }

    /// The pack's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The plain block names, in order.
    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// Checks that `next` may replace an earlier version of its pack, whose plain block names were
/// `previous`. A new version may only append blocks (content-packs.md, c): a rename, a removal or
/// a reorder of an existing block is refused.
pub fn check_upgrade(previous: &[String], next: &PackBlocks) -> Result<(), String> {
    for (i, old) in previous.iter().enumerate() {
        match next.names.get(i) {
            Some(new) if new == old => {}
            Some(new) => {
                return Err(format!(
                    "pack `{}`: block `{old}` is now `{new}`; a new version may only append blocks",
                    next.id
                ));
            }
            None => {
                return Err(format!(
                    "pack `{}`: block `{old}` was removed; a new version may only append blocks",
                    next.id
                ));
            }
        }
    }
    Ok(())
}

/// Which range each pack a world has ever required holds: pack id -> `k`. Entries are never
/// removed, so a removed pack keeps its range (and the ids in saved data).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RangeTable(BTreeMap<String, usize>);

impl RangeTable {
    /// The range index `k` of pack `id`, if the world has reserved one.
    pub fn range(&self, id: &str) -> Option<usize> {
        self.0.get(id).copied()
    }

    /// The table with `required` (the packs the world requires now) given a range each. A pack
    /// already in the table keeps its range; a new one takes the lowest `k` that no entry uses.
    /// Refuses a bad id, a pack named twice, and a 65th range. The table is unchanged on refusal.
    pub fn with_required(&self, required: &[&str]) -> Result<RangeTable, String> {
        self.check()?;
        let mut seen = BTreeSet::new();
        for id in required {
            if !valid_pack_id(id) {
                return Err(format!("pack id `{id}` must be 3 to 32 of a-z, 0-9 and -"));
            }
            if !seen.insert(*id) {
                return Err(format!("pack `{id}` is required twice"));
            }
        }
        let mut next = self.clone();
        let mut used: BTreeSet<usize> = next.0.values().copied().collect();
        for id in required {
            if next.0.contains_key(*id) {
                continue;
            }
            let k = (0..MAX_RANGES)
                .find(|k| !used.contains(k))
                .ok_or_else(|| format!("a world may hold at most {MAX_RANGES} pack ranges, ever"))?;
            used.insert(k);
            next.0.insert(id.to_string(), k);
        }
        Ok(next)
    }

    /// Refuses a table that `with_required` could not have made: a bad id, a range past the cap,
    /// or two packs on one range. Saved tables are read from disk, so they are checked too.
    fn check(&self) -> Result<(), String> {
        let mut used = BTreeSet::new();
        for (id, k) in &self.0 {
            if !valid_pack_id(id) || *k >= MAX_RANGES || !used.insert(*k) {
                return Err(format!("the pack table has a bad entry for `{id}`"));
            }
        }
        Ok(())
    }
}

/// The merged palette: names by id, which ids are defined, and the blocks JSON that the server and
/// the clients read in place of `data/blocks.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    /// `names[i]` is the name of id `i + 1`. A hole is `""`. A pack's block is `<pack>:<name>`.
    pub names: Vec<String>,
    /// `defined[id]` says that the base or a required pack defines that id. `defined[0]` (air) is
    /// false, and so is every hole.
    pub defined: Vec<bool>,
    /// The base's JSON with its `blocks` replaced by the merged list. It keeps the base's other
    /// top-level keys (such as `block_size`).
    pub blocks_json: String,
}

impl Merged {
    /// Whether the base or a required pack defines block `id`. Holes and ids past the table are not.
    pub fn is_defined(&self, id: u16) -> bool {
        self.defined.get(usize::from(id)).copied().unwrap_or(false)
    }
}

/// Merges the base palette with the required packs. `base_json` is the text of `data/blocks.json`;
/// `base_names` is the expanded palette a world uses (`palette_names_with`): the base's names and
/// then every shape variant, in id order (`base_names[i]` is id `i + 1`). A variant's slot in the
/// merged JSON is a copy of its base's entry with its own name, so the JSON's index is the id.
/// Each pack must have a range in `table` (see [`RangeTable::with_required`]). With an empty table
/// and no packs the result is the base names as they are.
///
/// The names vector runs to the end of the last range the table holds (255 ids per range), so
/// the range of a removed pack stays in it, as holes.
pub fn merge(base_json: &str, base_names: &[String], table: &RangeTable, packs: &[PackBlocks]) -> Result<Merged, String> {
    table.check()?;
    let base: Value = serde_json::from_str(base_json).map_err(|e| format!("the base palette: {e}"))?;
    let Value::Object(mut top) = base else {
        return Err("the base palette is not an object".into());
    };
    let Some(Value::Array(base_list)) = top.remove("blocks") else {
        return Err("the base palette has no blocks array".into());
    };
    let mut bases: Vec<String> = Vec::with_capacity(base_list.len());
    let mut seen = BTreeSet::new();
    for b in &base_list {
        let name = b.get("name").and_then(Value::as_str).ok_or("a base block has no name")?;
        // "" is the hole's name, and a colon belongs to the `<pack>:<name>` form.
        if name.is_empty() || name.contains(':') || !seen.insert(name) {
            return Err(format!("base block name `{name}` is empty, has a colon, or appears twice"));
        }
        bases.push(name.to_string());
    }
    if base_names.is_empty() {
        return Err("the base palette has no names".into());
    }
    if base_names.len() > BASE_IDS {
        return Err(format!("the base palette has {} names; at most {BASE_IDS} fit below the packs", base_names.len()));
    }
    let index: BTreeMap<&str, usize> = bases.iter().enumerate().map(|(i, b)| (b.as_str(), i)).collect();
    let mut seen = BTreeSet::new();
    let mut slots: Vec<Value> = Vec::with_capacity(base_names.len());
    for name in base_names {
        if name.is_empty() || name.contains(':') || !seen.insert(name.as_str()) {
            return Err(format!("palette name `{name}` is empty, has a colon, or appears twice"));
        }
        if let Some(&i) = index.get(name.as_str()) {
            slots.push(base_list[i].clone());
            continue;
        }
        // a shape variant: its base's entry under its own name
        let base = crate::shape::base_of_any(name, &bases)
            .ok_or_else(|| format!("palette name `{name}` is neither a base block nor a shape variant of one"))?;
        let mut entry = base_list[*index.get(base).ok_or_else(|| format!("palette name `{name}`: no base `{base}`"))?].clone();
        if let Some(o) = entry.as_object_mut() {
            o.insert("name".into(), Value::String(name.clone()));
        }
        slots.push(entry);
    }

    let mut ids = BTreeSet::new();
    let mut ranges = Vec::with_capacity(packs.len());
    for p in packs {
        if !ids.insert(p.id()) {
            return Err(format!("pack `{}` is given twice", p.id()));
        }
        let k = table
            .range(p.id())
            .ok_or_else(|| format!("pack `{}` has no range; reserve it first", p.id()))?;
        ranges.push((k, p));
    }

    let len = match table.0.values().max() {
        Some(&k) => last_id(k),
        None => base_names.len(),
    };
    slots.resize(len, json!({ "name": "" }));
    let mut names = base_names.to_vec();
    names.resize(len, String::new());
    let mut defined = vec![false; len + 1];
    for d in &mut defined[1..=base_names.len()] {
        *d = true;
    }
    for (k, p) in ranges {
        for (i, (name, entry)) in p.names.iter().zip(&p.entries).enumerate() {
            let qualified = format!("{}:{name}", p.id);
            let mut entry = entry.clone();
            if let Some(o) = entry.as_object_mut() {
                o.insert("name".into(), Value::String(qualified.clone()));
            }
            let idx = offset(k) - 1 + i;
            slots[idx] = entry;
            names[idx] = qualified;
            defined[idx + 1] = true;
        }
    }

    top.insert("blocks".into(), Value::Array(slots));
    let blocks_json = serde_json::to_string(&Value::Object(top)).map_err(|e| e.to_string())?;
    Ok(Merged { names, defined, blocks_json })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::octree::Classes;
    use crate::{block_size, palette_names, palette_names_with};

    const BASE: &str = include_str!("../../../data/blocks.json");
    const SHAPES: &str = include_str!("../../../data/shapes.json");

    /// The expanded palette a world uses: the base names, then every shape variant.
    fn palette() -> Vec<String> {
        palette_names_with(BASE, SHAPES).unwrap()
    }

    /// A pack's `blocks.json` text with plain block names.
    fn json_blocks(names: &[&str]) -> String {
        let entries: Vec<Value> = names.iter().map(|n| json!({ "name": n, "top": n })).collect();
        json!({ "blocks": entries }).to_string()
    }

    fn pack(id: &str, names: &[&str]) -> PackBlocks {
        PackBlocks::parse(id, &json_blocks(names)).unwrap()
    }

    #[test]
    fn pack_base_ids_stay_put() {
        let base = palette();
        // No packs: the base comes out as it went in, and the JSON has one entry per id.
        let none = merge(BASE, &base, &RangeTable::default(), &[]).unwrap();
        assert_eq!(none.names, base);
        assert_eq!(palette_names(&none.blocks_json).unwrap(), base);
        assert!(!none.is_defined(0));
        assert!(none.defined[1..=base.len()].iter().all(|d| *d));

        // With a pack, the base's ids and names do not move; the base's unused ids are holes.
        let t = RangeTable::default().with_required(&["cave-stone"]).unwrap();
        let m = merge(BASE, &base, &t, &[pack("cave-stone", &["slate"])]).unwrap();
        assert_eq!(&m.names[..base.len()], &base[..]);
        assert!(m.is_defined(base.len() as u16));
        assert!(!m.is_defined(base.len() as u16 + 1));
        assert_eq!(m.names[base.len()], "");
        assert_eq!(palette_names(&m.blocks_json).unwrap(), m.names);
        assert_eq!(block_size(&m.blocks_json), Ok(0.25));
    }

    #[test]
    fn pack_first_range_starts_at_2048() {
        let base = palette();
        let t = RangeTable::default().with_required(&["cave-stone"]).unwrap();
        assert_eq!(t.range("cave-stone"), Some(0));
        let m = merge(BASE, &base, &t, &[pack("cave-stone", &["slate", "chalk"])]).unwrap();
        assert_eq!(m.names[2047], "cave-stone:slate"); // id 2048
        assert_eq!(m.names[2048], "cave-stone:chalk"); // id 2049
        assert!(m.is_defined(2048) && m.is_defined(2049));
        assert!(!m.is_defined(2050));
        assert_eq!(m.names[2049], ""); // id 2050 is a hole
        assert_eq!(m.names.len(), 2302); // the range's last id: 2048 + 255 - 1
        assert_eq!(offset(1), 2303);
    }

    #[test]
    fn pack_removed_pack_keeps_its_range() {
        let a = RangeTable::default().with_required(&["aaa-pack"]).unwrap();
        let ab = a.with_required(&["bbb-pack"]).unwrap();
        assert_eq!(ab.range("bbb-pack"), Some(1));

        // aaa-pack is no longer required: its range stays reserved, as holes.
        let only_b = ab.with_required(&["bbb-pack"]).unwrap();
        let m = merge(BASE, &palette(), &only_b, &[pack("bbb-pack", &["x"])]).unwrap();
        assert!(!m.names.iter().any(|n| n.starts_with("aaa-pack:")));
        assert!(!m.is_defined(offset(0) as u16));
        assert!(m.is_defined(offset(1) as u16));

        // Required again: same range, same table.
        let back = only_b.with_required(&["aaa-pack", "bbb-pack"]).unwrap();
        assert_eq!(back.range("aaa-pack"), Some(0));
        assert_eq!(back.range("bbb-pack"), Some(1));
        assert_eq!(back, ab);
    }

    #[test]
    fn pack_new_pack_after_removal_gets_a_new_range() {
        let a = RangeTable::default().with_required(&["aaa-pack"]).unwrap();
        // aaa-pack is removed; ccc-pack is new and must not take aaa's range 0.
        let c = a.with_required(&["ccc-pack"]).unwrap();
        assert_eq!(c.range("aaa-pack"), Some(0));
        assert_eq!(c.range("ccc-pack"), Some(1));
    }

    #[test]
    fn pack_upgrade_may_only_append() {
        let saved = pack("cave-stone", &["slate", "chalk"]).names().to_vec();
        assert!(check_upgrade(&saved, &pack("cave-stone", &["slate", "chalk", "tuff"])).is_ok());
        assert!(check_upgrade(&saved, &pack("cave-stone", &["slate", "chalk"])).is_ok());
        // a rename, a removal and a reorder are each refused
        assert!(check_upgrade(&saved, &pack("cave-stone", &["slate", "flint"])).is_err());
        assert!(check_upgrade(&saved, &pack("cave-stone", &["slate"])).is_err());
        assert!(check_upgrade(&saved, &pack("cave-stone", &["chalk", "slate"])).is_err());
    }

    #[test]
    fn pack_tile_names_cannot_leave_the_folder() {
        let one = |extra: &str| format!(r#"{{"blocks":[{{"name":"a","top":"a"{extra}}}]}}"#);
        assert!(PackBlocks::parse("cave-stone", &one(r#","side":"a_2","bottom":"b","side_covered":"c""#)).is_ok());
        for bad in ["../x", "/abs/x", "a\\\\b", "a.b", "A", "", "a:b"] {
            for key in ["top", "side", "bottom", "side_covered"] {
                let text = if key == "top" {
                    format!(r#"{{"blocks":[{{"name":"a","top":"{bad}"}}]}}"#)
                } else {
                    one(&format!(r#","{key}":"{bad}""#))
                };
                assert!(PackBlocks::parse("cave-stone", &text).is_err(), "{key} = {bad:?}");
            }
        }
        let long = "a".repeat(65);
        assert!(PackBlocks::parse("cave-stone", &one(&format!(r#","side":"{long}""#))).is_err());
        assert!(PackBlocks::parse("cave-stone", r#"{"blocks":[{"name":"a"}]}"#).is_err(), "no top");
        assert!(PackBlocks::parse("cave-stone", &one(r#","side":7"#)).is_err());
    }

    #[test]
    fn pack_names_and_counts_are_checked() {
        assert!(!valid_pack_id("-abc") && !valid_pack_id("abc-") && valid_pack_id("a-bc"));
        assert!(PackBlocks::parse("ab", &json_blocks(&["a"])).is_err()); // id too short
        assert!(PackBlocks::parse("Cave", &json_blocks(&["a"])).is_err()); // capital letter
        assert!(PackBlocks::parse("cave-stone", &json_blocks(&["Slate"])).is_err());
        assert!(PackBlocks::parse("cave-stone", &json_blocks(&["a:b"])).is_err());
        let long = "a".repeat(33);
        assert!(PackBlocks::parse("cave-stone", &json_blocks(&[long.as_str()])).is_err());
        assert!(PackBlocks::parse("cave-stone", &json_blocks(&["a", "a"])).is_err());
        assert!(PackBlocks::parse("cave-stone", r#"{"block_size":0.25,"blocks":[{"name":"a"}]}"#).is_err());
        assert!(PackBlocks::parse("cave-stone", r#"{"blocks":[{"top":"a"}]}"#).is_err());

        let names: Vec<String> = (0..256).map(|i| format!("b{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(PackBlocks::parse("cave-stone", &json_blocks(&refs[..255])).unwrap().names().len(), 255);
        assert!(PackBlocks::parse("cave-stone", &json_blocks(&refs)).is_err());
    }

    #[test]
    fn pack_base_and_ranges_are_capped() {
        let names: Vec<String> = (0..=BASE_IDS).map(|i| format!("base{i}")).collect();
        let entries = |n: usize| -> String {
            let v: Vec<Value> = names[..n].iter().map(|s| json!({ "name": s })).collect();
            json!({ "block_size": 0.25, "blocks": v }).to_string()
        };
        assert!(merge(&entries(BASE_IDS), &names[..BASE_IDS], &RangeTable::default(), &[]).is_ok());
        assert!(merge(&entries(BASE_IDS + 1), &names[..=BASE_IDS], &RangeTable::default(), &[]).is_err());

        let ids: Vec<String> = (0..65).map(|i| format!("pk-{i:02}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let full = RangeTable::default().with_required(&refs[..64]).unwrap();
        assert_eq!(full.range("pk-63"), Some(63));
        assert_eq!(last_id(63), 18_367);
        assert!(RangeTable::default().with_required(&refs).is_err());
        // a full world keeps its ranges, and refuses a 65th
        assert!(full.with_required(&["pk-00", "pk-63"]).is_ok());
        assert!(full.with_required(&["pk-65"]).is_err());
        assert!(full.with_required(&["aaa-pack", "aaa-pack"]).is_err());
        assert!(full.with_required(&["Bad"]).is_err());

        // a saved table out of range is refused by merge
        let bad: RangeTable = serde_json::from_str(r#"{"aaa-pack":64}"#).unwrap();
        assert!(merge(BASE, &palette(), &bad, &[]).is_err());
    }

    #[test]
    fn pack_merged_json_reads_back_with_holes_opaque() {
        let t = RangeTable::default().with_required(&["cave-stone"]).unwrap();
        let text = json!({ "blocks": [
            { "name": "slate", "top": "slate" },
            { "name": "clear", "top": "clear", "glass": true }
        ] })
        .to_string();
        let p = PackBlocks::parse("cave-stone", &text).unwrap();
        let base = palette();
        let m = merge(BASE, &base, &t, &[p]).unwrap();
        assert_eq!(palette_names(&m.blocks_json).unwrap(), m.names);
        assert_eq!(block_size(&m.blocks_json), Ok(0.25));

        let c = Classes::from_blocks_json(&m.blocks_json).unwrap();
        assert!(c.is_solid(1)); // base grass
        assert!(c.is_solid(2048)); // pack slate
        assert!(c.is_clear(2049)); // pack glass
        assert!(c.is_solid(base.len() as u16 + 1)); // a base hole reads as opaque
        assert!(c.is_solid(2050)); // a pack hole reads as opaque
    }
}
