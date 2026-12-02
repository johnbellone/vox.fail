//! A world's content packs (docs/design/content-packs.md, section e): the required list from the
//! world's `vox::Settings` entity, each pack loaded by hash from the `--packs` folder, and the
//! merged palette every consumer reads (`vox_core::pack`).
//!
//! The ranges the world has ever reserved are kept in the `packs` row of `meta` as a list of
//! `{ "id", "offset" }`, so a pack removed from the list keeps its ids reserved. Step 4b adds the
//! rest of that row (version, hash, names, state); this step writes the part the ranges need.
//!
//! A pack that is missing, whose bytes do not match its name, or that does not pass the checks
//! stops the world from starting: its ids would mean nothing, and the world would save them.

use std::fs;
use std::path::Path;

use vox_core::pack::{self, Merged, PackBlocks, RangeTable};
use vox_dist::pack::{PackKind, PackManifest, check_dir};

/// Packs one world may require (content-packs.md, f).
pub(crate) const MAX_REQUIRED: usize = 16;

/// One entry of the required list: the pack's id and the BLAKE3 of its `pack.json`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Required {
    pub id: String,
    pub blake3: String,
}

/// What a world with packs holds: the merged palette and the ranges that made it.
#[derive(Clone, Debug)]
pub(crate) struct Active {
    pub merged: Merged,
    pub table: RangeTable,
}

/// The `"packs"` list of the Settings entity's JSON. No Settings, or no such key, requires
/// nothing. Settings text that is not JSON requires nothing either, as the rest of the world
/// reads it; a `packs` key that is not a list of `{ id, blake3 }` is an error.
pub(crate) fn required(settings_json: &str) -> Result<Vec<Required>, String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(settings_json) else { return Ok(Vec::new()) };
    let Some(list) = v.get("packs") else { return Ok(Vec::new()) };
    let list = list.as_array().ok_or("settings: `packs` must be a list")?;
    if list.len() > MAX_REQUIRED {
        return Err(format!("settings: {} packs required; at most {MAX_REQUIRED}", list.len()));
    }
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let text = |k: &str| entry.get(k).and_then(|s| s.as_str()).map(String::from);
        let (Some(id), Some(blake3)) = (text("id"), text("blake3")) else {
            return Err("settings: each pack needs an `id` and a `blake3`".into());
        };
        if !pack::valid_pack_id(&id) {
            return Err(format!("settings: `{id}` is not a pack id"));
        }
        if !hash_ok(&blake3) {
            return Err(format!("settings: pack `{id}` has a bad `blake3` (64 lowercase hex digits)"));
        }
        out.push(Required { id, blake3 });
    }
    Ok(out)
}

/// 64 lowercase hex digits. Checked before the text names a folder, so it cannot climb out of
/// the `--packs` folder.
fn hash_ok(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Loads pack `r` from the unpacked folder `<dir>/<blake3>/` and returns its blocks. The folder's
/// `pack.json` must hash to its name, be a content pack with the id the world gave, and pass
/// `check_dir` (exactly the listed files, with their pinned sizes and SHA-256).
fn load(dir: &Path, r: &Required) -> Result<PackBlocks, String> {
    let fail = |why: String| format!("pack `{}` ({}): {why}", r.id, r.blake3);
    let folder = dir.join(&r.blake3);
    if !folder.is_dir() {
        return Err(fail(format!("not found in {}", dir.display())));
    }
    let manifest_path = folder.join("pack.json");
    let bytes = read_capped(&manifest_path, vox_dist::pack::PACK_JSON_MAX as u64).map_err(&fail)?;
    let (m, hash) = PackManifest::parse(&bytes).map_err(|e| fail(e.to_string()))?;
    if hash != r.blake3 {
        return Err(fail(format!("its pack.json hashes to {hash}")));
    }
    if m.kind != PackKind::Content {
        return Err(fail("not a content pack".into()));
    }
    if m.id != r.id {
        return Err(fail(format!("its pack.json is for `{}`", m.id)));
    }
    check_dir(&folder, &m).map_err(|e| fail(e.to_string()))?;
    // a pack of props alone has no blocks.json
    let Some(file) = m.files.iter().find(|f| f.path == "blocks.json") else {
        return PackBlocks::parse(&r.id, r#"{"blocks":[]}"#);
    };
    if file.size > vox_format::pack::BLOCKS_JSON_MAX {
        return Err(fail(format!("blocks.json is {} bytes, the limit is {}", file.size, vox_format::pack::BLOCKS_JSON_MAX)));
    }
    let text = read_capped(&folder.join("blocks.json"), vox_format::pack::BLOCKS_JSON_MAX).map_err(&fail)?;
    let text = String::from_utf8(text).map_err(|_| fail("blocks.json is not UTF-8".into()))?;
    PackBlocks::parse(&r.id, &text)
}

/// A file's bytes, refused when it is over `cap` (the size is read first, so a huge file is not
/// loaded to be measured).
fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    let len = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if len > cap {
        return Err(format!("{} is {len} bytes, the limit is {cap}", path.display()));
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The ranges the `packs` row holds. No row is an empty table. A row that does not read is an
/// error, not an empty table: a range forgotten would be given to another pack.
pub(crate) fn table_from_row(row: Option<&str>) -> Result<RangeTable, String> {
    let Some(row) = row else { return Ok(RangeTable::default()) };
    let list: Vec<serde_json::Value> = serde_json::from_str(row).map_err(|e| format!("the saved packs row: {e}"))?;
    let mut map = serde_json::Map::new();
    for entry in list {
        let id = entry.get("id").and_then(|v| v.as_str()).ok_or("the saved packs row has an entry with no id")?;
        let offset = entry
            .get("offset")
            .and_then(|v| v.as_u64())
            .and_then(|o| usize::try_from(o).ok())
            .ok_or_else(|| format!("the saved packs row has no offset for `{id}`"))?;
        // an offset is `256 + 255 * k`
        let k = offset.checked_sub(pack::offset(0)).filter(|d| d % pack::RANGE == 0).map(|d| d / pack::RANGE);
        let k = k.ok_or_else(|| format!("the saved packs row has a bad offset {offset} for `{id}`"))?;
        map.insert(id.to_string(), serde_json::Value::from(k));
    }
    // RangeTable's own reader; `with_required` checks the entries again before they are used
    serde_json::from_value(serde_json::Value::Object(map)).map_err(|e| format!("the saved packs row: {e}"))
}

/// The `packs` row for `table`: `[{ "id", "offset" }]`, lowest range first.
pub(crate) fn row_of(table: &RangeTable) -> Result<String, String> {
    let map: std::collections::BTreeMap<String, usize> =
        serde_json::from_value(serde_json::to_value(table).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut entries: Vec<(usize, String)> = map.into_iter().map(|(id, k)| (pack::offset(k), id)).collect();
    entries.sort();
    let list: Vec<serde_json::Value> = entries.into_iter().map(|(offset, id)| serde_json::json!({ "id": id, "offset": offset })).collect();
    serde_json::to_string(&list).map_err(|e| e.to_string())
}

/// Reads the world's packs and merges them with the base palette `base_json`. `saved` is the
/// `packs` row, `required` the Settings list, `dir` the `--packs` folder. None when the world
/// has never held a pack and requires none: then nothing about it changes.
pub(crate) fn resolve(
    base_json: Option<&str>,
    saved: Option<&str>,
    required: &[Required],
    dir: Option<&Path>,
) -> Result<Option<Active>, String> {
    let saved = table_from_row(saved)?;
    if required.is_empty() && saved == RangeTable::default() {
        return Ok(None);
    }
    let Some(base_json) = base_json else {
        return Err("it has packs but no blocks.json text to merge them with".into());
    };
    let ids: Vec<&str> = required.iter().map(|r| r.id.as_str()).collect();
    let table = saved.with_required(&ids)?;
    let mut blocks = Vec::with_capacity(required.len());
    if !required.is_empty() {
        let Some(dir) = dir else {
            return Err(format!("it requires {} pack(s) but there is no --packs folder", required.len()));
        };
        for r in required {
            blocks.push(load(dir, r)?);
        }
    }
    let merged = pack::merge(base_json, &table, &blocks)?;
    Ok(Some(Active { merged, table }))
}

/// The defined blocks of a merged palette as `(name, id)` pairs, for `build_palette`.
pub(crate) fn defined_blocks(merged: &Merged) -> Vec<(String, u16)> {
    merged
        .names
        .iter()
        .enumerate()
        .filter_map(|(i, n)| u16::try_from(i + 1).ok().filter(|id| merged.is_defined(*id)).map(|id| (n.clone(), id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_required_list_is_read_from_the_settings() {
        assert_eq!(required("{}").unwrap(), vec![]);
        assert_eq!(required("not json").unwrap(), vec![]);
        let json = format!(r#"{{ "packs": [{{ "id": "cave-stone", "blake3": "{HASH}" }}] }}"#);
        assert_eq!(required(&json).unwrap(), vec![Required { id: "cave-stone".into(), blake3: HASH.into() }]);
    }

    #[test]
    fn a_bad_required_list_is_refused() {
        for bad in [
            r#"{ "packs": "cave-stone" }"#.to_string(),
            r#"{ "packs": [{ "id": "cave-stone" }] }"#.to_string(),
            format!(r#"{{ "packs": [{{ "id": "Cave", "blake3": "{HASH}" }}] }}"#),
            r#"{ "packs": [{ "id": "cave-stone", "blake3": "../../etc" }] }"#.to_string(),
            format!(r#"{{ "packs": [{{ "id": "cave-stone", "blake3": "{}" }}] }}"#, HASH.to_uppercase()),
        ] {
            assert!(required(&bad).is_err(), "{bad} was taken");
        }
        let many: Vec<_> = (0..=MAX_REQUIRED).map(|i| serde_json::json!({ "id": format!("pack-{i}"), "blake3": HASH })).collect();
        assert!(required(&serde_json::json!({ "packs": many }).to_string()).is_err());
    }

    #[test]
    fn the_packs_row_round_trips() {
        let t = RangeTable::default().with_required(&["cave-stone", "lunar-dust"]).unwrap();
        let row = row_of(&t).unwrap();
        assert_eq!(row, r#"[{"id":"cave-stone","offset":256},{"id":"lunar-dust","offset":511}]"#);
        assert_eq!(table_from_row(Some(&row)).unwrap(), t);
        assert_eq!(table_from_row(None).unwrap(), RangeTable::default());
        // a row that does not read is an error, never an empty table
        assert!(table_from_row(Some("{}")).is_err());
        assert!(table_from_row(Some(r#"[{"id":"cave-stone","offset":300}]"#)).is_err());
        assert!(table_from_row(Some(r#"[{"id":"cave-stone"}]"#)).is_err());
    }

    #[test]
    fn nothing_required_and_nothing_saved_is_no_packs() {
        assert!(resolve(Some("{}"), None, &[], None).unwrap().is_none());
    }
}
