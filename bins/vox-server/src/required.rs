//! The content packs a world requires, read the way the world reads them when it starts
//! (`WorldState::open`, world.rs): from its Settings entity once the world is seeded, else from
//! its level or tile. `vox-host` uses this to fetch the packs before it starts a world
//! (docs/design/content-packs.md, section e). Reads the database and does not change it.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use vox_core::entity::Component;

use crate::Config;
use crate::entities::Entities;

/// One pack a world requires: its id and the BLAKE3 of its `pack.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequiredPack {
    pub id: String,
    pub blake3: String,
}

/// The packs `cfg`'s world requires, as it would read them at start. A world with no database
/// yet (or `:memory:`) takes its list from its level or tile, as a new world does.
pub fn required_of(cfg: &Config) -> Result<Vec<RequiredPack>, String> {
    let db = if cfg.db.as_os_str() == ":memory:" || !cfg.db.exists() {
        None
    } else {
        Some(open_read_only(&cfg.db)?)
    };
    let meta = |k: &str| -> Option<String> {
        db.as_ref().and_then(|db| db.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0)).ok())
    };
    // the same choice of settings text as `WorldState::open`
    let fresh = meta("palette").is_none();
    let settings = match meta("settings") {
        Some(s) if !fresh => s,
        _ => match &cfg.tile {
            Some(t) => t.settings().to_string(),
            None => cfg.seed.as_deref().map(vox_core::level::settings).unwrap_or_else(|| "{}".into()),
        },
    };
    let json = match (meta("entities_seeded"), db.as_ref()) {
        (Some(_), Some(db)) => {
            let ents = Entities::load(db)?;
            // the first Settings entity, or none: `{}`
            ents.map
                .values()
                .find_map(|(_, c)| match c {
                    Component::Settings(s) => Some(s.json.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "{}".into())
        }
        _ => settings,
    };
    let list = crate::packs::required(&json)?;
    Ok(list.into_iter().map(|r| RequiredPack { id: r.id, blake3: r.blake3 }).collect())
}

/// The database, opened read-only so that checking a world changes nothing in it.
fn open_read_only(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("{}: {e}", path.display()))
}
