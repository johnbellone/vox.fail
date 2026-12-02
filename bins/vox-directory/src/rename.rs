//! The one-time rename of the world the Void became: Limbo (docs/design/planet.md, ADR 0007
//! decision 13).
//!
//! Every stored world id `void` becomes `limbo`, in one transaction: the places, owners, editors,
//! portals (where they stand and where they lead), keys, raids and world currencies that named
//! the Void keep pointing at the same world. The counter [`MARK`] says it is done, so it runs
//! once. The world's own database file is moved by the container's start script
//! (deploy/docker/start.sh), not here.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// The counter that records the rename (its value is 1 once done).
const MARK: &str = "world_limbo";
const FROM: &str = "void";
const TO: &str = "limbo";

/// Renames the Void's world id to Limbo in a directory that still has `void`; marks it done.
/// Returns whether anything was renamed.
pub(crate) fn void_to_limbo(db: &Connection) -> Result<bool, String> {
    let e = |e: rusqlite::Error| e.to_string();
    if db.query_row("SELECT value FROM counters WHERE name = ?1", [MARK], |r| r.get::<_, i64>(0)).optional().map_err(e)?.is_some() {
        return Ok(false);
    }
    let tx = db.unchecked_transaction().map_err(e)?;
    let mut changed = 0;
    // Rows keyed by the world would collide with a limbo row already there (a primary key), so
    // the void row goes and the limbo row stays: a directory that already had limbo keeps its own.
    changed += tx
        .execute("DELETE FROM world_owners WHERE world = ?1 AND EXISTS (SELECT 1 FROM world_owners WHERE world = ?2)", params![FROM, TO])
        .map_err(e)?;
    changed += tx
        .execute("DELETE FROM world_state WHERE world = ?1 AND EXISTS (SELECT 1 FROM world_state WHERE world = ?2)", params![FROM, TO])
        .map_err(e)?;
    changed += tx
        .execute(
            "DELETE FROM world_editors WHERE world = ?1 AND account IN (SELECT account FROM world_editors WHERE world = ?2)",
            params![FROM, TO],
        )
        .map_err(e)?;
    changed += tx
        .execute(
            "DELETE FROM whereabouts WHERE world = ?1 AND account IN (SELECT account FROM whereabouts WHERE world = ?2)",
            params![FROM, TO],
        )
        .map_err(e)?;
    // a world has at most one currency (UNIQUE): if limbo has one, the void one keeps its name
    changed += tx
        .execute(
            "UPDATE currencies SET world = ?2 WHERE world = ?1 AND NOT EXISTS (SELECT 1 FROM currencies WHERE world = ?2)",
            params![FROM, TO],
        )
        .map_err(e)?;
    for sql in [
        "UPDATE world_owners SET world = ?2 WHERE world = ?1",
        "UPDATE world_editors SET world = ?2 WHERE world = ?1",
        "UPDATE world_state SET world = ?2 WHERE world = ?1",
        // the level a world runs (its name in data/levels)
        "UPDATE world_state SET level = ?2 WHERE level = ?1",
        "UPDATE whereabouts SET world = ?2 WHERE world = ?1",
        "UPDATE plots SET world = ?2 WHERE world = ?1",
        "UPDATE portals SET world = ?2 WHERE world = ?1",
        "UPDATE portals SET dest = ?2 WHERE dest = ?1",
        "UPDATE items SET world = ?2 WHERE world = ?1",
        "UPDATE portal_requests SET world = ?2 WHERE world = ?1",
        "UPDATE crews SET target = ?2 WHERE target = ?1",
    ] {
        changed += tx.execute(sql, params![FROM, TO]).map_err(e)?;
    }
    // a key names the world it leads to in its detail: { "to": "<world id>", ... }
    let keys: Vec<(i64, String)> = {
        let mut q = tx.prepare("SELECT id, detail FROM items WHERE kind = 'key'").map_err(e)?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?.collect::<Result<_, _>>().map_err(e)?
    };
    for (id, detail) in keys {
        let Ok(mut d) = serde_json::from_str::<Value>(&detail) else { continue };
        if d.get("to").and_then(Value::as_str) != Some(FROM) {
            continue;
        }
        d["to"] = Value::from(TO);
        changed += tx.execute("UPDATE items SET detail = ?1 WHERE id = ?2", params![d.to_string(), id]).map_err(e)?;
    }
    tx.execute("INSERT INTO counters (name, value) VALUES (?1, 1)", [MARK]).map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(changed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE counters (name TEXT PRIMARY KEY, value INTEGER NOT NULL);
             CREATE TABLE world_owners (world TEXT PRIMARY KEY, account INTEGER NOT NULL);
             CREATE TABLE world_editors (world TEXT NOT NULL, account INTEGER NOT NULL, PRIMARY KEY (world, account));
             CREATE TABLE world_state (world TEXT PRIMARY KEY, spawn TEXT NOT NULL, level TEXT NOT NULL, reported INTEGER NOT NULL);
             CREATE TABLE whereabouts (account INTEGER NOT NULL, world TEXT NOT NULL, x REAL NOT NULL, y REAL NOT NULL,
                 z REAL NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (account, world));
             CREATE TABLE plots (id INTEGER PRIMARY KEY, world TEXT NOT NULL, owner INTEGER NOT NULL);
             CREATE TABLE portals (id INTEGER PRIMARY KEY, world TEXT NOT NULL, dest TEXT NOT NULL);
             CREATE TABLE items (id INTEGER PRIMARY KEY, account INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL,
                 world TEXT, ref INTEGER, detail TEXT NOT NULL, acquired INTEGER NOT NULL);
             CREATE TABLE portal_requests (idem TEXT PRIMARY KEY, world TEXT NOT NULL, account INTEGER NOT NULL,
                 portal INTEGER NOT NULL, created INTEGER NOT NULL);
             CREATE TABLE currencies (code TEXT PRIMARY KEY, name TEXT NOT NULL, world TEXT UNIQUE, issuer INTEGER,
                 supply INTEGER NOT NULL, created INTEGER NOT NULL);
             CREATE TABLE crews (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, leader INTEGER NOT NULL,
                 target TEXT, started INTEGER, ends INTEGER, together INTEGER NOT NULL DEFAULT 0,
                 done INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL);",
        )
        .unwrap();
        db
    }

    fn count(db: &Connection, sql: &str) -> i64 {
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn void_to_limbo_renames_every_world_column() {
        let db = db();
        db.execute_batch(
            "INSERT INTO world_owners VALUES ('void', 1);
             INSERT INTO world_editors VALUES ('void', 2);
             INSERT INTO world_state VALUES ('void', '[0.5,1.0,0.5]', 'void', 0);
             INSERT INTO whereabouts VALUES (3, 'void', 1.0, 1.0, 1.0, 0);
             INSERT INTO plots VALUES (1, 'void', 1);
             INSERT INTO portals VALUES (1, 'void', 'void');
             INSERT INTO portals VALUES (2, 'yard', 'void');
             INSERT INTO items VALUES (1, 1, 'deed', 'Plot in The Void', 'void', 1, '{\"area\":{\"x0\":1,\"z0\":1,\"x1\":2,\"z1\":2}}', 0);
             INSERT INTO items VALUES (2, 1, 'key', 'Portal to The Void', 'yard', 1, '{\"at\":[1.0,1.0,0.0],\"to\":\"void\",\"to_name\":\"The Void\"}', 0);
             INSERT INTO items VALUES (3, 1, 'key', 'Portal to The Yard', 'void', 1, '{\"at\":[1.0,1.0,0.0],\"to\":\"yard\"}', 0);
             INSERT INTO portal_requests VALUES ('abc', 'void', 1, 1, 0);
             INSERT INTO currencies VALUES ('VOID', 'Void coin', 'void', 1, 0, 0);
             INSERT INTO crews (kind, name, leader, target, created) VALUES ('party', 'Raiders', 1, 'void', 0);",
        )
        .unwrap();
        assert!(void_to_limbo(&db).unwrap());
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_owners WHERE world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_editors WHERE world = 'limbo'"), 1);
        let level: (String, String) = db.query_row("SELECT world, level FROM world_state", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(level, ("limbo".to_string(), "limbo".to_string()));
        assert_eq!(count(&db, "SELECT COUNT(*) FROM whereabouts WHERE world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM plots WHERE world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM portals WHERE world = 'limbo' AND dest = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM portals WHERE world = 'yard' AND dest = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM items WHERE world = 'limbo'"), 2);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM portal_requests WHERE world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM currencies WHERE world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM crews WHERE target = 'limbo'"), 1);
        let to: String = db
            .query_row("SELECT detail FROM items WHERE id = 2", [], |r| r.get::<_, String>(0))
            .map(|d| serde_json::from_str::<Value>(&d).unwrap()["to"].as_str().unwrap().to_string())
            .unwrap();
        assert_eq!(to, "limbo");
        let yard_key: String = db.query_row("SELECT detail FROM items WHERE id = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(yard_key, "{\"at\":[1.0,1.0,0.0],\"to\":\"yard\"}", "a key to another world is left as it is");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_owners WHERE world = 'void'"), 0);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM portals WHERE dest = 'void' OR world = 'void'"), 0);
        // once only
        assert!(!void_to_limbo(&db).unwrap());
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_owners WHERE world = 'limbo'"), 1);
    }

    #[test]
    fn void_to_limbo_runs_once() {
        let db = db();
        db.execute_batch("INSERT INTO plots VALUES (1, 'void', 1); INSERT INTO items VALUES (1, 1, 'key', 'k', 'void', 1, '{\"to\":\"void\"}', 0);")
            .unwrap();
        assert!(void_to_limbo(&db).unwrap());
        let rows = |db: &Connection| -> Vec<(String, String)> {
            let mut q = db.prepare("SELECT world, detail FROM items ORDER BY id").unwrap();
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        let before = rows(&db);
        assert_eq!(before, vec![("limbo".to_string(), "{\"to\":\"limbo\"}".to_string())]);
        // a second run, after a void row is written again: the mark stops it, nothing moves
        db.execute_batch("INSERT INTO plots VALUES (2, 'void', 2);").unwrap();
        assert!(!void_to_limbo(&db).unwrap());
        assert_eq!(rows(&db), before);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM plots WHERE world = 'void'"), 1);
    }

    #[test]
    fn void_to_limbo_keeps_the_limbo_rows() {
        let db = db();
        db.execute_batch(
            "INSERT INTO world_owners VALUES ('void', 1);
             INSERT INTO world_owners VALUES ('limbo', 7);
             INSERT INTO world_state VALUES ('void', '[0.5,1.0,0.5]', 'void', 1);
             INSERT INTO world_state VALUES ('limbo', '[2.0,1.0,2.0]', 'limbo', 9);
             INSERT INTO world_editors VALUES ('void', 2);
             INSERT INTO world_editors VALUES ('void', 3);
             INSERT INTO world_editors VALUES ('limbo', 2);
             INSERT INTO whereabouts VALUES (2, 'void', 1.0, 1.0, 1.0, 0);
             INSERT INTO whereabouts VALUES (2, 'limbo', 5.0, 1.0, 5.0, 0);
             INSERT INTO whereabouts VALUES (4, 'void', 3.0, 1.0, 3.0, 0);",
        )
        .unwrap();
        assert!(void_to_limbo(&db).unwrap());
        let owner: i64 = db.query_row("SELECT account FROM world_owners WHERE world = 'limbo'", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, 7, "the limbo owner stays");
        let spawn: String = db.query_row("SELECT spawn FROM world_state WHERE world = 'limbo'", [], |r| r.get(0)).unwrap();
        assert_eq!(spawn, "[2.0,1.0,2.0]", "the limbo state stays");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_state"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_editors WHERE world = 'limbo'"), 2, "account 3 moves, account 2 keeps its limbo row");
        let x: f64 = db.query_row("SELECT x FROM whereabouts WHERE account = 2 AND world = 'limbo'", [], |r| r.get(0)).unwrap();
        assert_eq!(x, 5.0, "the limbo whereabouts stay");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM whereabouts WHERE account = 4 AND world = 'limbo'"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM world_owners WHERE world = 'void'"), 0);
    }
}
