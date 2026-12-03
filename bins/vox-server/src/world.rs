//! The world thread's state at work: joining and leaving, messages, edits and their checks,
//! the weather, plots and portals from the directory, saving to SQLite.

#[allow(unused_imports)]
use super::*;
use crate::entities::{self, Entities};
use crate::flora;
use crate::neighbours;
use crate::reactions;
use crate::props;
use crate::sim;
use crate::snow;
use crate::wet;
use crate::works;
use vox_core::edit::{self, Ctx, EYES, PlotArea, REACH, Role};
use vox_core::entity::{Axis, Component, Dest, EntityWhy, Portal, Prop, Settings, Spawn, prop_cell};
use vox_core::portal::Door;
use vox_core::circuit;
use vox_core::state::{ChunkStates, Kind, StateChange};
use vox_core::travel::{DoorState, Frame, Motion};

/// How often doorways are checked for the players near them.
const DOOR_CHECK: Duration = Duration::from_secs(1);
/// How near a doorway (blocks) a player is told what it shows: 24 m.
const DOOR_NEAR: f32 = vox_core::in_blocks(24.0);
/// The longest a player is held at a waking doorway before the way counts as closed (the host's
/// slowest start, a big world loading, with room).
const HOLD_MOST: Duration = Duration::from_secs(90);
/// Farther than this (blocks) from the sill, a held player has walked away: 3 m.
const HOLD_NEAR: f32 = vox_core::in_blocks(3.0);
use vox_core::wire::{EntityChange, View};
use crate::interest::{self, Interest};
use crate::far::{self, FarInterest};
use vox_core::octree::TileKey;

/// How far from a doorway's plane (blocks) a player may be and still go through it: their last
/// checked pose can be a step or two behind the client's.
const THROUGH_SLACK: f32 = vox_core::in_blocks(1.5);
/// How often a world starts a build (`ToServer::Build`): one per this long.
const BUILD_EVERY: Duration = Duration::from_secs(10);
/// Blocks a build applies each tick (ticks come every 100 ms), so other players' edits
/// interleave with a big build.
const BUILD_PER_TICK: usize = 4_096;
/// A fill of at most this many blocks is applied in the message's own handling, one batch, so a
/// click is not held behind other players' big jobs (docs/design/editor-camera-and-volumes.md).
const FILL_AT_ONCE: usize = 64;
/// A chunk that one tick's batch changes by more than this many blocks is sent whole (`Chunk`)
/// rather than as a run of `Applied` entries.
const BULK_CHUNK: usize = 256;
/// How often the world works out its neighbours again (portals and settings change).
const PLAN_EVERY: Duration = Duration::from_secs(2);
/// Most state changes sent in one tick, world-wide (`broadcast_states`). The rest wait for the
/// next tick, in cell order, so a fire that changes many cells at once spreads over a few ticks
/// instead of one big message. Under the wire's cap (`wire::MAX_STATE_CHANGES`), so a tick is
/// one `State` per player.
const STATE_PER_TICK: usize = 2048;
/// Most `Applied` entries in one `Edits` message from fire. A tick's fire edits in chunks that are
/// not sent whole go out in several messages, in order.
const FIRE_EDITS_PER_MESSAGE: usize = 2048;
/// Most sim ticks one `sim_step` runs: a stall catches up over this many, and the rest is not owed.
const SIM_CATCH_UP: u32 = 4;

/// The sim ticks due after `behind`, the wall clock since the sim's clock was last brought up to
/// date: whole ticks, at most [`SIM_CATCH_UP`]. Returns the count and the time they account for,
/// so the caller moves the clock by that much and no more.
fn sim_ticks_due(behind: Duration) -> (u32, Duration) {
    let tick = Duration::from_millis(sim::TICK_MS);
    let whole = u32::try_from(behind.as_millis() / tick.as_millis()).unwrap_or(u32::MAX);
    let due = whole.min(SIM_CATCH_UP);
    (due, tick * due)
}

impl WorldState {
    pub(super) fn open(mut cfg: Config) -> Result<WorldState, String> {
        let e = |e: rusqlite::Error| e.to_string();
        let db = Connection::open(&cfg.db).map_err(e)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS chunks(x INTEGER, y INTEGER, z INTEGER, version INTEGER NOT NULL,
                 data BLOB NOT NULL, PRIMARY KEY(x, y, z));
             CREATE TABLE IF NOT EXISTS chunk_state(x INTEGER, y INTEGER, z INTEGER, data BLOB NOT NULL, PRIMARY KEY(x, y, z));
             CREATE TABLE IF NOT EXISTS edits(seq INTEGER PRIMARY KEY, at INTEGER NOT NULL, player TEXT NOT NULL,
                 account INTEGER, x INTEGER NOT NULL, y INTEGER NOT NULL, z INTEGER NOT NULL, old INTEGER NOT NULL, new INTEGER NOT NULL);",
        )
        .map_err(e)?;
        // a level may give its world's size (the Void is far bigger than the rest); read from the
        // level at every start, so a change to the level file reaches a world already made
        if cfg.tile.is_none()
            && let Some(b) = cfg.seed.as_deref().and_then(vox_core::level::bounds)
        {
            cfg.bounds = b;
        }
        // a log from before accounts were recorded gets the column (the table is kept as it is)
        crate::entities::ensure_account_column(&db, "edits")?;
        crate::entities::create_tables(&db)?;
        // a world saved at half-metre blocks is converted once, before anything reads it
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let converted = crate::rescale::migrate(&db, now)?;
        if let Some(what) = &converted {
            eprintln!("{}: {what}", cfg.name);
        }
        let meta = |k: &str| -> Option<String> {
            db.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0)).ok()
        };
        // the world keeps the palette it was made with (ids are stored in its chunks); new
        // blocks are added at the end
        let fresh = meta("palette").is_none();
        if let Some(stored) = meta("palette") {
            let mut names: Vec<String> = serde_json::from_str(&stored).map_err(|e| e.to_string())?;
            for n in &cfg.palette {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
            cfg.palette = names;
            // the far field's classes are indexed by id, so they follow the palette the world keeps,
            // not the one the code lists now (main and host built them from the latter). Without a
            // blocks file (tests) the classes the caller set stay.
            if let Some(text) = cfg.blocks_json.as_deref()
                && let Ok(classes) = vox_core::octree::Classes::from_palette(&cfg.palette, text)
            {
                cfg.far_classes = classes;
            }
        }
        let seq: u64 = meta("seq").and_then(|s| s.parse().ok()).unwrap_or(0);
        let sim_tick: u64 = meta("sim_tick").and_then(|s| s.parse().ok()).unwrap_or(0);
        let settings = match meta("settings") {
            Some(s) if !fresh => s,
            _ => match &cfg.tile {
                Some(t) => t.settings().to_string(),
                None => cfg.seed.as_deref().map(vox_core::level::settings).unwrap_or_else(|| "{}".into()),
            },
        };
        let mut world = World::new(cfg.bounds, cfg.palette.len() as u16);
        let mut dirty = HashSet::new();
        if fresh && let Some(t) = &cfg.tile {
            vox_core::terrain::fill(&mut world, t, &cfg.palette);
            dirty.extend(world.keys());
        } else if fresh {
            if let Some(level) = &cfg.seed {
                vox_core::level::fill(&mut world, level, &cfg.palette)?;
                dirty.extend(world.keys());
            }
        } else {
            let mut q = db.prepare("SELECT x, y, z, version, data FROM chunks").map_err(e)?;
            let rows = q
                .query_map([], |r| {
                    Ok((ChunkKey([r.get(0)?, r.get(1)?, r.get(2)?]), r.get::<_, u32>(3)?, r.get::<_, Vec<u8>>(4)?))
                })
                .map_err(e)?;
            for row in rows {
                let (k, version, data) = row.map_err(e)?;
                world.put_chunk(k, Chunk::decode(&data, version)?);
            }
        }
        // states after the chunks: a chunk put clears its states. A row that doesn't read is
        // logged and left out (it stays in the table), and the open goes on.
        {
            let mut q = db.prepare("SELECT x, y, z, data FROM chunk_state").map_err(e)?;
            let rows = q
                .query_map([], |r| Ok((ChunkKey([r.get(0)?, r.get(1)?, r.get(2)?]), r.get::<_, Vec<u8>>(3)?)))
                .map_err(e)?;
            for row in rows {
                let (k, data) = row.map_err(e)?;
                // states sit on blocks: a row for a chunk with no blocks has nothing to sit on
                // (its row stays; a later change to that chunk rewrites it)
                if world.chunk(k).is_none() {
                    eprintln!("{}: chunk {:?} has states but no blocks: left out", cfg.name, k.0);
                    continue;
                }
                match ChunkStates::decode(&data) {
                    Ok(s) => world.put_states(k, s),
                    Err(err) => eprintln!("{}: chunk {:?} has a bad state blob ({err}): left out", cfg.name, k.0),
                }
            }
        }
        let spawn = match world.ground(0, 0, cfg.bounds.hi[1] - 1) {
            Some(y) => [0.5, y as f32, 0.5],
            None => [0.5, 0.0, 0.5],
        };
        let set: serde_json::Value = serde_json::from_str(&settings).unwrap_or_default();
        let ground = ground_of(&set, cfg.block_size);
        // entities: a new world takes its seed level (or an atlas tile's settings); a world
        // from before entities existed takes its stored settings once; then the spawn. The
        // mark, not the map, says whether a world was seeded: an emptied world stays empty.
        let mut ents = Entities::load(&db)?;
        let mut reseeded = false;
        if meta("entities_seeded").is_none() {
            reseeded = true;
            let mut seed = if !fresh {
                seed_from_settings(&settings)
            } else if let Some(t) = &cfg.tile {
                vec![Component::Settings(Settings { json: t.settings().to_string() })]
            } else if let Some(level) = &cfg.seed {
                vox_core::level::entities(level)?
            } else {
                Vec::new()
            };
            seed.push(Component::Spawn(Spawn { at: spawn, yaw: 0.0 }));
            ents.seed(seed);
        }
        // the packs the settings name are opened here, before the world runs: a fetch may take
        // seconds, and a pack that cannot be loaded stops the world (signed-packs.md section 6)
        let opened_settings = settings_of(&ents);
        let packs = crate::signed_packs::open_world(
            cfg.signed_packs.as_deref(),
            cfg.official_key.as_ref(),
            cfg.directory_url.as_deref(),
            &opened_settings.to_string(),
            &cfg.name,
            &crate::signed_packs::HttpsFetcher { allow_loopback: cfg.signed_packs_allow_loopback },
        )?;
        // a pack's blocks join the palette at its end, after every id the world has, so no older id
        // moves (signed-packs.md section 7; block-catalogue P4.9). The world's block count follows,
        // and the far field's classes, which are indexed by id, are read again for the longer palette.
        let added = crate::signed_packs::add_block_names(&mut cfg.palette, &packs)?;
        world.kinds = cfg.palette.len() as u16;
        if added > 0
            && let Some(text) = cfg.blocks_json.as_deref()
            && let Ok(classes) = vox_core::octree::Classes::from_palette(&cfg.palette, text)
        {
            cfg.far_classes = classes;
        }
        let mut props = props::PropLibrary::load(&cfg.props);
        props.index_all(ents.map.iter().map(|(id, (_, c))| (*id, c)));
        let climate = match meta("climate").and_then(|c| serde_json::from_str::<Climate>(&c).ok()) {
            Some(c) if !fresh => c.sane(),
            _ => Climate::from_settings(set.get("weather"), ground),
        };
        let weather = weather_from(climate, &set, name_seed(&cfg.name));
        let build_palette = vox_graph::entity::build_palette(&cfg.palette);
        let pack_defs: Vec<serde_json::Value> = packs.iter().flat_map(|p| p.blocks.iter().cloned()).collect();
        let mut rules = sim::Rules::from_palette_with(&cfg.palette, cfg.blocks_json.as_deref(), &pack_defs);
        let (circuit_rules, circuit_scan) = circuit_rules_for(&cfg);
        let reaction_table = reaction_table_for(&cfg, &rules);
        // fire's wet thresholds come from the table's fire rows (`sim::WET_OUT_ROW`), else the constants
        rules.take_wet_thresholds(&reaction_table);
        let mut reactions = reactions::Reactions::default();
        let presses = works::Presses::from_palette(&cfg.palette);
        let sim_seed = name_seed(&cfg.name);
        // a fire that was burning when the world closed goes on: its states are woken here (the
        // end ticks are compared with the saved sim tick, so they still read right). A woken fire
        // has no igniter (the account that lit it is not kept), so `may_burn` keeps it out of every
        // plot's cells: the conservative choice. With fire off nothing burns: the saved fires are
        // put out here, and the chunks are saved with the next flush.
        let mut burning = Vec::new();
        let mut charged = Vec::new();
        for k in world.state_chunks() {
            let Some(states) = world.states(k) else { continue };
            for (idx, kind, value) in states.iter() {
                if kind == Kind::Burning && value != 0 {
                    burning.push(cell_at(k, idx));
                } else if kind == Kind::Charged && value != 0 {
                    charged.push(cell_at(k, idx));
                }
            }
        }
        let mut flora = flora::Flora::new();
        build_flora(&mut flora, &ents, &cfg.name);
        let mut fire = sim::Fire::new();
        let mut state_dirty = HashSet::new();
        {
            // (a block scope: the closure borrows `rules`, which moves into the state below)
            let skips = rules.root_skips();
            for cell in burning {
                // a woken fire's neighbours may now react (snow under it melts, ice beside it melts)
                reactions.wake(cell);
                // a block that burns wakes as a block; a Burning state on a plant's anchor (the ground
                // under its root, which has no burn rule) wakes as a plant. Anything else is stale.
                if cfg.fire && rules.burn(world.get(cell)).is_some() {
                    fire.wake(cell, None);
                } else if cfg.fire && flora.plant_at_anchor(cell, &world, &cfg.palette, &skips).is_some() {
                    fire.wake_plant(cell, None);
                } else if world.set_state(cell, Kind::Burning, 0).is_ok() {
                    state_dirty.insert(ChunkKey::of(cell));
                }
            }
            // `Charged` is derived: a stored charge is cleared here, and the first circuit tick solves
            // from the sources again (block-catalogue.md, section 8, "Persistence"). The clear is
            // saved by the flush in `open`, so a charge does not come back on the next open either.
            for cell in charged {
                if world.set_state(cell, Kind::Charged, 0).is_ok() {
                    state_dirty.insert(ChunkKey::of(cell));
                }
            }
        }
        let mut s = WorldState {
            cfg,
            db,
            world,
            seq,
            players: HashMap::new(),
            watchers: HashMap::new(),
            watcher_interest: HashMap::new(),
            watcher_far: HashMap::new(),
            far: far::FarField::default(),
            encoded: std::cell::RefCell::new(HashMap::new()),
            streamed_at: Instant::now(),
            dirty,
            state_dirty,
            pending_states: BTreeSet::new(),
            clear_state_table: false,
            log: Vec::new(),
            spawn,
            settings,
            started: Instant::now(),
            last_flush: Instant::now(),
            weather,
            weather_at: Instant::now(),
            keyframe_at: Instant::now(),
            plots: Vec::new(),
            party_of: HashMap::new(),
            snaps: None,
            snap_prev: None,
            snap_changed: HashSet::new(),
            snap_full: true,
            last_snapshot: Instant::now(),
            trips: None,
            objective: None,
            reached: false,
            goals: None,
            entities: ents,
            props,
            editors: None,
            editor_cache: HashMap::new(),
            portals: None,
            portal_routes: HashMap::new(),
            held: Vec::new(),
            doors_at: Instant::now(),
            refunds_due: Vec::new(),
            last_keyed_commit: None,
            rules_now: None,
            applied: set,
            settings_unsaved: false,
            build_palette,
            builds: VecDeque::new(),
            last_build: None,
            kept_away: HashMap::new(),
            kept_away_order: VecDeque::new(),
            net: Net::default(),
            plan: None,
            plan_at: Instant::now(),
            fire,
            rules,
            flora,
            sim_tick,
            sim_at: Instant::now(),
            sim_seed,
            sim_expose: HashMap::new(),
            sim_env_override: None,
            sim_logged_at: 0,
            snow: snow::SnowSweep::new(),
            snow_logged_at: 0,
            wet: wet::WetSweep::new(),
            wet_logged_at: 0,
            wet_refused: 0,
            circuit_rules,
            circuit_scan,
            reaction_table,
            reactions,
            circuit_timers: circuit::Timers::default(),
            circuit_refused: 0,
            circuit_noted: false,
            presses,
            button_timers: std::collections::BTreeMap::new(),
            signed_packs: packs,
            opened_settings,
        };
        // the entities are the source of truth: where the stored settings differ from them, the
        // world takes the entities' (a change made while it was closed)
        s.refresh_from_entities();
        if fresh || s.settings_unsaved || !s.state_dirty.is_empty() {
            s.flush()?;
        }
        if let Some(dir) = s.cfg.snapshots.clone() {
            let snaps = vox_format::Snapshots::new(SnapStore::open(&dir, s.cfg.snapshot_oxen.as_deref())?);
            let latest = snaps.latest().map_err(|e| format!("snapshots: {e}"))?;
            // the last snapshot is a base only if nothing happened after it, and only if it holds
            // entities (one from before them doesn't, so the next snapshot is whole); entities
            // seeded now are not in any snapshot yet. A world just converted to quarter-metre
            // blocks has the same edit number as its last snapshot but none of its zones: the
            // next snapshot is whole, or untouched zones would keep half-metre blocks in it
            let predates = latest.as_ref().is_some_and(|m| !m.entities);
            s.snap_full = latest.as_ref().is_none_or(|m| m.seq != s.seq) || fresh || predates || reseeded || converted.is_some();
            s.snap_prev = latest;
            s.snaps = Some(snaps);
        }
        s.rebuild_reactions();
        Ok(s)
    }

    /// The players a world reports to the directory, one entry per signed-in account (its
    /// connections together): where it stands (an active connection's position, else any), the
    /// blocks it added net since the last report (`Net::pay`: a debt stays, to be paid off by later
    /// placements), and whether it moved since the last report (`active` if any connection did:
    /// presence pays only for that).
    fn report_players(&mut self) -> Vec<serde_json::Value> {
        let mut seen: HashMap<u64, (Option<[f32; 3]>, bool)> = HashMap::new();
        for p in self.players.values_mut() {
            let Some(a) = p.account else { continue };
            // the first report after joining has nothing to compare with: not active yet
            let moved_now = match (p.at, p.reported_at) {
                (Some(now), Some(before)) => moved(before, now),
                _ => false,
            };
            p.reported_at = p.at;
            let (at, active) = seen.entry(a).or_insert((None, false));
            if moved_now || at.is_none() {
                *at = p.at;
            }
            *active |= moved_now;
        }
        seen.into_iter()
            .map(|(a, (at, active))| {
                let edits = self.net.pay(a);
                serde_json::json!({ "account": a, "at": at, "edits": edits, "active": active })
            })
            .collect()
    }

    pub(super) fn run(mut self, mut rx: mpsc::Receiver<Event>) {
        while let Some(ev) = rx.blocking_recv() {
            match ev {
                Event::Join { conn, tx, protocol, name, avatar, account, arrive, view } => self.join(conn, tx, protocol, name, avatar, account, arrive, view),
                Event::Msg { conn, msg } => self.message(conn, msg),
                Event::Watch { conn, tx, protocol, view } => self.watch(conn, tx, protocol, view),
                Event::Leave { conn } => self.leave(conn),
                Event::Tick => {
                    let behind = self.weather_at.elapsed().as_secs_f32();
                    if behind >= WEATHER_STEP {
                        if let Some(w) = &mut self.weather {
                            w.step(behind.min(5.0));
                        }
                        self.weather_at = Instant::now();
                    }
                    if self.weather.is_some() && self.keyframe_at.elapsed().as_secs_f32() >= KEYFRAME_EVERY {
                        self.send_weather();
                    }
                    if self.last_flush.elapsed() >= self.cfg.flush_every {
                        self.save();
                    }
                    self.build_step();
                    self.sim_step();
                    self.broadcast_states();
                    self.stream_step();
                    if self.doors_at.elapsed() >= DOOR_CHECK {
                        self.doors_at = Instant::now();
                        self.check_doors();
                        self.send_held();
                    }
                    if self.plan_at.elapsed() >= PLAN_EVERY {
                        self.send_plan();
                    }
                    // a refund that could not be queued is tried once more, here
                    for (account, key) in std::mem::take(&mut self.refunds_due) {
                        if !self.ask_refund(account, key) {
                            eprintln!("couldn't refund portal {key} to account {account}: the directory's queue is full twice");
                        }
                    }
                }
                Event::Status(reply) => {
                    let mut players: Vec<_> = self.players.values().map(|p| p.name.clone()).collect();
                    players.sort();
                    let _ = reply.send(Status {
                        world: self.cfg.name.clone(),
                        players,
                        blocks: self.world.count(),
                        seq: self.seq,
                        watchers: self.watchers.len(),
                    });
                }
                Event::Report(reply) => {
                    let players = self.report_players();
                    let _ = reply.send(serde_json::json!({
                        "world": self.cfg.name, "level": self.cfg.level, "spawn": self.spawn, "players": players,
                    }));
                }
                Event::Rules(plots, portals, parties, started) => {
                    self.set_plots(plots);
                    // a list fetched before this world last changed a keyed portal predates that
                    // change, and would undo it: it is not applied, and the fetch the change woke
                    // brings the portals up to date
                    if !self.last_keyed_commit.is_some_and(|t| started < t) {
                        let changes = self.reconcile_portals(&portals);
                        self.broadcast_entities(changes);
                    }
                    // rebuilt whole, so a party the directory dropped stops applying. Parties come
                    // from the directory's rules, fetched every `rules_every` (default 30 s), so a
                    // new party can take up to that long to be able to talk.
                    self.party_of.clear();
                    for (i, party) in parties.iter().enumerate() {
                        for &account in party {
                            self.party_of.entry(account).or_insert(i as u32);
                        }
                    }
                }
                Event::Ticket { conn, url, ticket, arrive, motion, frame } => {
                    if let Some(p) = self.players.get(&conn) {
                        let _ = Self::send_to(&p.tx, &ToClient::Travel { url, ticket, arrive, motion, frame });
                    }
                }
                Event::Editor { conn, account, editor } => self.editor_answer(conn, account, editor),
                Event::Portal { conn, account, id, call, status, body } => self.portal_answer(conn, account, id, call, status, body),
                Event::Shutdown => break,
            }
        }
        for p in self.players.values() {
            let _ = p.tx.try_send(Message::Binary(wire::encode(&ToClient::Bye { why: "the world is closing".into() }).into()));
        }
        self.save();
        // closing: always a snapshot of what was built
        if let Err(e) = self.snapshot() {
            eprintln!("couldn't take a snapshot: {e}");
        }
    }

    pub(super) fn save(&mut self) {
        if let Err(e) = self.flush() {
            eprintln!("couldn't save the world: {e}");
        }
        if self.last_snapshot.elapsed() >= self.cfg.snapshot_every
            && let Err(e) = self.snapshot()
        {
            eprintln!("couldn't take a snapshot: {e}");
        }
    }

    /// Write changed chunks, their states, the edit log and the meta rows in one transaction.
    pub(super) fn flush(&mut self) -> Result<(), String> {
        self.last_flush = Instant::now();
        // a burning fire keeps the sim tick moving, so it is written too (the tick is in the meta rows)
        if self.dirty.is_empty() && self.state_dirty.is_empty() && self.log.is_empty() && !self.entities.changed() && !self.settings_unsaved && !self.clear_state_table && self.fire.is_empty() && self.seq > 0 {
            return Ok(());
        }
        let e = |e: rusqlite::Error| e.to_string();
        let t = self.db.transaction().map_err(e)?;
        // a restore empties the table first, in this transaction; the rows below (for the chunks
        // that still hold states) are written after it
        if self.clear_state_table {
            t.execute("DELETE FROM chunk_state", []).map_err(e)?;
        }
        for &k in self.dirty.iter() {
            match self.world.chunk(k) {
                Some(c) if !c.is_empty() => {
                    t.execute(
                        "INSERT OR REPLACE INTO chunks(x, y, z, version, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![k.0[0], k.0[1], k.0[2], c.version, c.encode()],
                    )
                    .map_err(e)?;
                }
                _ => {
                    t.execute("DELETE FROM chunks WHERE x = ?1 AND y = ?2 AND z = ?3", params![k.0[0], k.0[1], k.0[2]])
                        .map_err(e)?;
                }
            }
        }
        // a chunk whose blocks changed is looked at too: a block change clears its states, so its
        // row may have to go. A chunk with no states has no row.
        let state_keys: HashSet<ChunkKey> = self.dirty.union(&self.state_dirty).copied().collect();
        for &k in state_keys.iter() {
            match self.world.states(k).filter(|s| !s.is_empty()) {
                Some(s) => {
                    t.execute(
                        "INSERT OR REPLACE INTO chunk_state(x, y, z, data) VALUES (?1, ?2, ?3, ?4)",
                        params![k.0[0], k.0[1], k.0[2], s.encode()],
                    )
                    .map_err(e)?;
                }
                None => {
                    t.execute("DELETE FROM chunk_state WHERE x = ?1 AND y = ?2 AND z = ?3", params![k.0[0], k.0[1], k.0[2]])
                        .map_err(e)?;
                }
            }
        }
        for (seq, at, player, account, c, old, new) in self.log.iter() {
            let (seq, at) = (*seq, *at);
            t.execute(
                "INSERT OR REPLACE INTO edits(seq, at, player, account, x, y, z, old, new) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![seq as i64, at as i64, player, account.map(|a| a as i64), c[0], c[1], c[2], old, new],
            )
            .map_err(e)?;
        }
        let palette = serde_json::to_string(&self.cfg.palette).map_err(|e| e.to_string())?;
        t.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('palette', ?1)", [palette]).map_err(e)?;
        t.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('seq', ?1)", [self.seq.to_string()]).map_err(e)?;
        t.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('sim_tick', ?1)", [self.sim_tick.to_string()]).map_err(e)?;
        t.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('settings', ?1)", [self.settings.clone()]).map_err(e)?;
        self.entities.write(&t)?;
        t.commit().map_err(e)?;
        // forget what was written only now: a failed write keeps it for the next flush
        self.dirty.clear();
        self.state_dirty.clear();
        self.clear_state_table = false;
        self.log.clear();
        self.entities.written();
        self.settings_unsaved = false;
        Ok(())
    }

    /// Queue a message for one player; a player who can't keep up with reliable messages
    /// is dropped. Returns false if they were.
    pub(super) fn send_to(tx: &mpsc::Sender<Message>, m: &ToClient) -> bool {
        match tx.try_send(Message::Binary(wire::encode(m).into())) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => m.droppable(),
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    pub(super) fn broadcast(&mut self, m: &ToClient, except: Option<u64>) {
        let mut gone = Vec::new();
        for (conn, p) in &self.players {
            if Some(*conn) != except && !Self::send_to(&p.tx, m) {
                gone.push(*conn);
            }
        }
        // watchers see everything players see, but not who anyone is
        let anonymous;
        let w = match m {
            ToClient::Joined { player, avatar, .. } => {
                anonymous = ToClient::Joined { player: *player, name: String::new(), avatar: avatar.clone() };
                &anonymous
            }
            _ => m,
        };
        for (conn, tx) in &self.watchers {
            if !Self::send_to(tx, w) {
                gone.push(*conn);
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// Makes the directory's portals the keyed portal entities: a changed one is replaced, a new
    /// one added, one the directory dropped removed. Each change takes a new edit number and is
    /// logged like an edit; the changes come back for everyone to be told.
    pub(super) fn reconcile_portals(&mut self, portals: &[serde_json::Value]) -> Vec<EntityChange> {
        let mut wanted: std::collections::BTreeMap<i64, Component> = std::collections::BTreeMap::new();
        let mut routes = HashMap::new();
        for v in portals {
            // a portal without a valid key (or doorway) is left out
            if let Some((key, c, route)) = entities::from_directory(v)
                && !wanted.contains_key(&key)
            {
                wanted.insert(key, c);
                routes.insert(key, route);
            }
        }
        // where each keyed portal leads (for travel and for a destination change), as the list says
        self.portal_routes = routes;
        let (have, stale) = self.entities.keyed_portals(&wanted);
        let at = now_unix();
        let mut changes = Vec::new();
        for id in stale {
            // the edit number is taken only once the change is made, so none is skipped
            let seq = self.seq + 1;
            let left = self.entities.map.get(&id).map(|(_, old)| entities::zone_key(old));
            if let Some(old) = self.entities.remove(seq, at, "directory".into(), None, id) {
                self.props.index_change(id, Some(&old), None);
                self.seq = seq;
                // the zone it leaves is changed for the next snapshot
                self.snap_changed.extend(left);
                changes.push(EntityChange { seq, entity: id, component: None });
            }
        }
        for (key, c) in wanted {
            let held = have.get(&key).copied();
            if held.and_then(|id| self.entities.map.get(&id)).is_some_and(|(_, old)| *old == c) {
                continue;
            }
            let seq = self.seq + 1;
            // the zones it leaves and enters are changed for the next snapshot
            let left = held.and_then(|id| self.entities.map.get(&id)).map(|(_, old)| entities::zone_key(old));
            let was = held.and_then(|id| self.entities.map.get(&id)).map(|(_, old)| old.clone());
            // None only when the id counter is spent: this portal is then not placed
            if let Some(id) = self.entities.put(seq, at, "directory".into(), None, held, c.clone()) {
                self.props.index_change(id, was.as_ref(), Some(&c));
                self.seq = seq;
                self.snap_changed.extend(left);
                self.snap_changed.insert(entities::zone_key(&c));
                changes.push(EntityChange { seq, entity: id, component: Some(c) });
            }
        }
        // the entities changed: an Objective or Settings is taken up here too (the editor's Put
        // and Remove, when they land, call this the same way)
        self.refresh_from_entities();
        changes
    }

    /// Takes the entities' word for the objective and for what the Settings entity sets (the
    /// ground, the climate, the sun), so that a change made while the world was closed, or by a
    /// restore, is what the world runs. Only a setting that changed is rebuilt: a weather change
    /// restarts the weather, a floor change moves the ground, and nothing else touches the
    /// running simulation.
    pub(super) fn refresh_from_entities(&mut self) {
        // the plants follow the settings and the paints; snapshot restore comes here too, after the
        // blocks it replaced, which clears the plant cache with them
        build_flora(&mut self.flora, &self.entities, &self.cfg.name);
        let objective = objective_of(&self.entities);
        if objective != self.objective {
            // a new place to reach is reached afresh
            self.reached = false;
            self.objective = objective;
        }
        let set = settings_of(&self.entities);
        let weather_changed = set.get("weather") != self.applied.get("weather");
        let floor_changed = set.get("floor") != self.applied.get("floor");
        let sun_changed =
            set.get("sky") != self.applied.get("sky") || set.get("time") != self.applied.get("time");
        let ground = ground_of(&set, self.cfg.block_size);
        if weather_changed {
            let climate = Climate::from_settings(set.get("weather"), ground);
            self.weather = weather_from(climate, &set, name_seed(&self.cfg.name));
        } else if floor_changed && let Some(w) = &mut self.weather {
            w.climate.ground = ground;
        }
        if sun_changed && let Some(w) = &mut self.weather {
            w.sun = sun_for(&set);
        }
        // a world with no air (weather "none") has no climate: a floor change touches nothing
        if weather_changed || (floor_changed && self.weather.is_some()) {
            // open reads the stored climate back, so it must follow the settings too (players'
            // changes to it are stored the same way, see `ToServer::Climate`). Going to no air
            // leaves no climate to keep, so the stored one goes.
            match self.weather.as_ref().and_then(|w| serde_json::to_string(&w.climate).ok()) {
                Some(j) => {
                    let _ = self.db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('climate', ?1)", [j]);
                }
                None => {
                    let _ = self.db.execute("DELETE FROM meta WHERE key = 'climate'", []);
                }
            }
            self.send_weather();
        }
        // the stored settings now say what was applied, so the next opening doesn't take a
        // change that is already in the entities as news (and overwrite a player's climate)
        let settings = set.to_string();
        if settings != self.settings {
            self.settings = settings;
            self.settings_unsaved = true;
        }
        self.applied = set;
    }

    /// Sends entity changes to everyone here (players and watchers), in `Entities` messages.
    pub(super) fn broadcast_entities(&mut self, changes: Vec<EntityChange>) {
        for batch in entities::batches(changes) {
            self.broadcast(&ToClient::Entities(batch), None);
        }
    }

    /// The world as a newcomer gets it: welcome, chunks, every entity (nearest `from` first),
    /// ready, weather, who's here. The entities come before `Ready` so a client has them all
    /// when it is told the world is complete. False if they couldn't keep up.
    /// With `interest` (a client that streams by view), only the chunks within its view, nearest
    /// first; without, every chunk, as before.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_world(&self, tx: &mpsc::Sender<Message>, you: u32, name: &str, names: bool, from: [f32; 3], interest: Option<&mut Interest>) -> bool {
        // a client that streams is told the radius it was granted, so it drops chunks where this
        // world forgets them
        let settings = match &interest {
            Some(i) => {
                let mut s: serde_json::Value = serde_json::from_str(&self.settings_now()).unwrap_or_else(|_| serde_json::json!({}));
                s["view_radius"] = serde_json::json!(i.radius());
                // the world's rings, not the view's: a client's rings can change later (its far
                // field is switched on), and what it was granted must still cover them
                s["view_rings"] = serde_json::json!(self.limits().rings.min(vox_core::wire::MAX_VIEW_RINGS));
                s.to_string()
            }
            None => self.settings_now(),
        };
        let mut ok = Self::send_to(
            tx,
            &ToClient::Welcome {
                you,
                world: self.cfg.name.clone(),
                palette: self.cfg.palette.clone(),
                block_size: self.cfg.block_size,
                bounds: self.cfg.bounds,
                spawn: self.spawn,
                settings,
                name: name.to_string(),
                // the world's resolved packs, as the client checks what it fetched against them
                // (packs.rs `to_use`; the list was checked when the world opened)
                packs: self.signed_packs.iter().map(crate::signed_packs::to_use).collect(),
            },
        );
        let keys = match interest {
            Some(i) => {
                i.queue(self.world.chunk_keys());
                i.take_all()
            }
            None => self.world.keys(),
        };
        for k in keys {
            if let Some(m) = self.chunk_message(k) {
                // a chunk's states come right after it (protocol 13)
                let states = self.chunk_state_message(k);
                ok &= Self::send_chunk(tx, &m, states.as_ref());
            }
        }
        for batch in entities::batches(self.entities.all_from(from)) {
            ok &= Self::send_to(tx, &ToClient::Entities(batch));
        }
        ok &= Self::send_to(tx, &ToClient::Ready);
        if let Some(w) = &self.weather {
            ok &= Self::send_to(tx, &ToClient::Weather(Box::new(w.keyframe())));
        }
        for p in self.players.values() {
            let name = if names { p.name.clone() } else { String::new() };
            ok &= Self::send_to(tx, &ToClient::Joined { player: p.id, name, avatar: p.avatar.clone() });
        }
        ok
    }

    /// Someone watching without playing: the world and what happens in it, no names.
    pub(super) fn watch(&mut self, conn: u64, tx: mpsc::Sender<Message>, protocol: u32, view: Option<View>) {
        let bye = |why: &str| {
            let _ = tx.try_send(Message::Binary(wire::encode(&ToClient::Bye { why: why.into() }).into()));
        };
        if protocol != PROTOCOL {
            return bye(&format!("this world speaks version {PROTOCOL}; please update"));
        }
        if self.watchers.len() >= self.cfg.max_watchers {
            return bye("too many watching; try again soon");
        }
        // no player has this number: the watcher's own poses never come back to it
        let from = self.spawn;
        // a watcher sees round the spawn (it can't send another view to move it)
        let centre = ChunkKey::of(from.map(|v| v.floor() as i32));
        let mut interest = view.map(|v| Interest::new(View { centre, ..v }, self.limits(), self.cfg.bounds));
        let far = view.map(|v| FarInterest::new(View { centre, ..v }, self.limits(), self.cfg.bounds));
        if self.send_world(&tx, u32::MAX, "", false, from, interest.as_mut()) {
            self.watchers.insert(conn, tx);
            if let Some(i) = interest {
                self.watcher_interest.insert(conn, i);
            }
            if let Some(f) = far {
                self.watcher_far.insert(conn, f);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn join(&mut self, conn: u64, tx: mpsc::Sender<Message>, protocol: u32, name: String, avatar: Vec<u8>, account: Option<u64>, arrive: Option<[f32; 3]>, view: Option<View>) {
        let bye = |why: &str| {
            let _ = tx.try_send(Message::Binary(wire::encode(&ToClient::Bye { why: why.into() }).into()));
        };
        if protocol != PROTOCOL {
            return bye(&format!("this world speaks version {PROTOCOL}; please update"));
        }
        if self.players.len() >= self.cfg.max_players {
            return bye("the world is full");
        }
        let id = conn as u32;
        let name = if name.is_empty() { format!("player {id}") } else { name };
        // the view is centred on where they really start (a fresh client guesses before it knows
        // the spawn), so what joining sends is what is round them
        let from = arrive.unwrap_or(self.spawn);
        let centre = ChunkKey::of(from.map(|v| v.floor() as i32));
        let mut interest = view.map(|v| Interest::new(View { centre, ..v }, self.limits(), self.cfg.bounds));
        let far = view.map(|v| FarInterest::new(View { centre, ..v }, self.limits(), self.cfg.bounds));
        let ok = self.send_world(&tx, id, &name, true, from, interest.as_mut());
        if !ok {
            return;
        }
        self.broadcast(&ToClient::Joined { player: id, name: name.clone(), avatar: avatar.clone() }, None);
        eprintln!("{name} joined ({} here)", self.players.len() + 1);
        let bucket = Bucket::new(self.cfg.edit_rate, self.cfg.edit_rate);
        // Where they start, as far as move checks go: a ticket's arrival point, or for someone
        // signed in without one the spawn (a signed-in player coming through a portal brings a
        // ticket). Guests, who can't get tickets, and worlds without sign-in take the first
        // position as it is.
        let mut moves = vox_core::moves::Moves::default();
        let now = self.started.elapsed().as_secs_f64();
        let start = arrive.or_else(|| (account.is_some() && !self.cfg.trust_moves).then_some(self.spawn));
        if let Some(at) = start {
            moves.start(at, now);
        }
        let voice = Bucket::new(MAX_VOICE_PER_SECOND, VOICE_BURST);
        let edits = Bucket::new(EDIT_RATE, EDIT_RATE);
        let fill_cells = Bucket::new(FILL_CELLS_PER_MINUTE as f32 / 60.0, MAX_FILL_CELLS as f32);
        // the builds this account kept before it left, if it is signed in and left with some
        let kept = match account {
            Some(a) => self.take_away(a),
            None => VecDeque::new(),
        };
        self.players.insert(conn, Player { id, name: name.clone(), avatar, tx, at: start, moves, corrected_at: -1.0, bucket, voice, account, reported_at: None, edits, fill_cells, pending: None, pending_fill: None, kept, doors: HashMap::new(), interest, far, last_rights: None });
        // their rights, after the world (so after `Welcome`). A signed-in account whose role is not
        // known is asked of the directory now, so the answer (`editor_answer`) comes soon.
        let ask = account.filter(|&a| self.role_of(a).is_none());
        if let (Some(a), Some(asks)) = (ask, &self.editors) {
            let _ = asks.try_send(Asking { conn, account: a });
        }
        self.send_rights(conn, false);
    }

    /// Send `conn` on to `url`, arriving at `arrive` moving as `motion` (both in the arriving
    /// world's frame) through `frame`: with a ticket from the directory when there is one.
    #[allow(clippy::too_many_arguments)]
    fn send_on(&self, conn: u64, account: Option<u64>, tx: &mpsc::Sender<Message>, url: String, arrive: [f32; 3], motion: Motion, frame: Frame) {
        // (turned into the far frame it may have grown past a limit by rounding: held again)
        let motion = motion.sane(self.cfg.block_size);
        match (&self.trips, account) {
            (Some(trips), Some(account)) => {
                let trip = Trip { conn, account, to: url.clone(), arrive, motion, frame };
                if trips.try_send(trip).is_err() {
                    // the directory is far behind: go on without a ticket
                    let _ = Self::send_to(tx, &ToClient::Travel { url, ticket: None, arrive, motion, frame });
                }
            }
            // no directory here, or a guest: no ticket to be had
            _ => {
                let _ = Self::send_to(tx, &ToClient::Travel { url, ticket: None, arrive, motion, frame });
            }
        }
    }

    /// Where a doorway leads, as far as this world knows ([`doors::Dest`]). Only addresses on
    /// this host (`":7781"`, `"/w/<id>/ws"`) are asked of the host; one elsewhere stays unchecked.
    fn door_dest(&self, p: &Portal) -> doors::Dest {
        let url = match &p.to {
            Dest::Here { .. } => return doors::Dest::Here,
            Dest::Dungeon { .. } => return doors::Dest::Dungeon,
            Dest::Url { url, .. } => url.clone(),
            Dest::World { .. } | Dest::Pair { .. } => match p.key.and_then(|k| self.portal_routes.get(&k)) {
                None => return doors::Dest::Unrouted,
                Some(r) => match &r.url {
                    None => return doors::Dest::Nowhere,
                    Some(u) => u.clone(),
                },
            },
        };
        let here = url.starts_with(':') || url.starts_with('/');
        match doors::name_of(&url).filter(|_| here) {
            Some(name) => doors::Dest::World(name),
            None => doors::Dest::Unrouted,
        }
    }

    /// Who a player is, for what doorways show them.
    fn who(&self, account: Option<u64>) -> doors::Who {
        doors::Who { signed_in: account.is_some(), in_party: account.is_some_and(|a| self.party_of.contains_key(&a)) }
    }

    /// Every player near a doorway is told what it shows, when that changes (ADR 0004 decision
    /// 12). Run every [`DOOR_CHECK`].
    fn check_doors(&mut self) {
        let near: Vec<(String, [f32; 3], doors::Dest)> = self
            .entities
            .map
            .values()
            .filter_map(|(_, c)| match c {
                Component::Portal(p) => Some((p.name.clone(), p.at, self.door_dest(p))),
                _ => None,
            })
            .collect();
        if near.is_empty() {
            return;
        }
        let sign_in = self.cfg.directory.is_some();
        let ways = self.cfg.ways.clone();
        let whos: HashMap<u64, doors::Who> = self.players.iter().map(|(c, p)| (*c, self.who(p.account))).collect();
        for (conn, p) in self.players.iter_mut() {
            let Some(at) = p.at else { continue };
            let who = whos[conn];
            for (name, door_at, dest) in &near {
                let d2: f32 = (0..3).map(|i| (at[i] - door_at[i]).powi(2)).sum();
                if d2 > DOOR_NEAR * DOOR_NEAR {
                    continue;
                }
                let state = doors::state(dest, who, sign_in, ways.as_deref());
                if p.doors.get(name) != Some(&state) {
                    p.doors.insert(name.clone(), state);
                    let _ = Self::send_to(&p.tx, &ToClient::DoorState { portal: name.clone(), state });
                }
            }
        }
    }

    /// Tell `conn` what the doorway called `door` shows now, and remember it as sent.
    fn tell_door(&mut self, conn: u64, door: &str, state: DoorState) {
        if let Some(p) = self.players.get_mut(&conn) {
            p.doors.insert(door.to_string(), state);
            let _ = Self::send_to(&p.tx, &ToClient::DoorState { portal: door.to_string(), state });
        }
    }

    /// A held player's wait is over without a way: told so.
    fn give_up(&mut self, h: &Held, tx: &mpsc::Sender<Message>) {
        let text = DoorState::Unlinked.line(&h.door).unwrap_or_default();
        let _ = Self::send_to(tx, &ToClient::Notice { text });
        self.tell_door(h.conn, &h.door, DoorState::Unlinked);
    }

    /// Players held at a waking doorway: sent on once the world there is up, or told the way
    /// closed if it went away or took too long.
    fn send_held(&mut self) {
        if self.held.is_empty() {
            return;
        }
        let ways = self.cfg.ways.clone();
        for h in std::mem::take(&mut self.held) {
            let Some(p) = self.players.get(&h.conn) else { continue };
            // walked away from the doorway: no longer waiting
            let away = p.at.is_none_or(|at| (0..3).map(|i| (at[i] - h.sill[i]).powi(2)).sum::<f32>() > h.reach * h.reach);
            if away {
                continue;
            }
            let (account, tx) = (p.account, p.tx.clone());
            let way = ways.as_deref().map_or(doors::Way::Running, |w| w.way(&h.name));
            match way {
                doors::Way::Running => self.send_on(h.conn, account, &tx, h.url, h.arrive, h.motion, h.frame),
                // gone, or too long: the way is closed (told as the doorway's state too, which
                // ends the client's wait)
                doors::Way::Absent => self.give_up(&h, &tx),
                _ if h.since.elapsed() >= HOLD_MOST => self.give_up(&h, &tx),
                _ => self.held.push(h),
            }
        }
    }

    /// Off this tile's `edge` (`east`, `west`, `south`, `north`) onto the next tile of the
    /// atlas, if there is one that way and they're really at that edge: they come out at the
    /// same place on the map, just inside the next tile, standing on its ground.
    fn over_edge(&mut self, conn: u64, edge: &str, motion: Motion) {
        let Some(tile) = &self.cfg.tile else { return };
        let Some((_, d)) = vox_core::terrain::EDGES.iter().find(|(n, _)| *n == edge) else { return };
        let Some(next) = tile.next(*d) else { return };
        if !self.edge_open(edge) {
            return;
        }
        let Some(p) = self.players.get(&conn) else { return };
        let Some(at) = p.at else { return };
        let b = self.cfg.bounds;
        let (lo, hi) = ([b.lo[0] as f32, b.lo[2] as f32], [b.hi[0] as f32, b.hi[2] as f32]);
        let near = match d {
            [1, 0] => at[0] >= hi[0] - THROUGH_SLACK,
            [-1, 0] => at[0] <= lo[0] + THROUGH_SLACK,
            [0, 1] => at[2] >= hi[1] - THROUGH_SLACK,
            _ => at[2] <= lo[1] + THROUGH_SLACK,
        };
        if !self.cfg.trust_moves && !near {
            return;
        }
        // the same place on the map, a step (a metre) inside the next tile
        let t = vox_core::terrain::TILE as f32;
        let step = vox_core::in_blocks(1.0);
        let mut x = (at[0] - d[0] as f32 * t).clamp(lo[0] + step, hi[0] - step);
        let mut z = (at[2] - d[1] as f32 * t).clamp(lo[1] + step, hi[1] - step);
        if !x.is_finite() || !z.is_finite() {
            (x, z) = (0.5, 0.5);
        }
        let ground = next.height(x.floor() as i32, z.floor() as i32).max(vox_core::terrain::SEA) + 1;
        let arrive = [x, ground as f32, z];
        let url = format!("/w/{}/ws", next.id());
        // the tiles share the map's heights and lie a tile apart: moved, not turned
        let frame = Frame::moved([-(d[0] as f32) * t, 0.0, -(d[1] as f32) * t]);
        let (account, tx) = (p.account, p.tx.clone());
        self.send_on(conn, account, &tx, url, arrive, motion, frame);
    }

    /// Is this tile's `edge` open? An edge the Settings entity no longer lists is closed; a world
    /// whose settings say nothing about edges stays open, as every world was before this rule.
    fn edge_open(&self, edge: &str) -> bool {
        let closed = serde_json::from_str::<serde_json::Value>(&self.settings_now())
            .ok()
            .and_then(|s| s["atlas"]["edges"].as_array().map(|e| !e.iter().any(|x| x.as_str() == Some(edge))))
            .unwrap_or(false);
        !closed
    }

    /// Work out this world's neighbours (neighbours.rs) and hand them to the link task if they
    /// changed: the tiles over its open edges, and where its doorways lead.
    pub(super) fn send_plan(&mut self) {
        self.plan_at = Instant::now();
        let (Some(plan), Some(base)) = (&self.plan, &self.cfg.link_base) else { return };
        let tiles: Vec<String> = match &self.cfg.tile {
            Some(tile) => vox_core::terrain::EDGES
                .iter()
                .filter(|(name, _)| self.edge_open(name))
                .filter_map(|(_, d)| tile.next(*d))
                .map(|next| next.id())
                .collect(),
            None => Vec::new(),
        };
        let mut urls: Vec<String> = self
            .entities
            .map
            .values()
            .filter_map(|(_, c)| match c {
                Component::Portal(p) => self.travel_of(p)?.0,
                _ => None,
            })
            .collect();
        urls.sort();
        urls.dedup();
        let next = neighbours::plan(&tiles, &urls, base, self.cfg.link_hosted);
        plan.send_if_modified(|now| {
            let changed = *now != next;
            if changed {
                *now = next;
            }
            changed
        });
    }

    /// Someone stands at the objective: it's reached (once), everyone here is told, and the
    /// directory hears who was here.
    pub(super) fn reach(&mut self) {
        self.reached = true;
        let name = self.objective.as_ref().map_or_else(|| "the objective".into(), |o| o.name.clone());
        let mut c = name.chars();
        let name = c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect());
        eprintln!("{name} reached");
        self.broadcast(&ToClient::Notice { text: format!("{name}: reached") }, None);
        let here: Vec<u64> = self.players.values().filter_map(|p| p.account).collect();
        if let Some(goals) = &self.goals
            && !here.is_empty()
        {
            let _ = goals.try_send(here);
        }
    }

    /// The settings a new arrival gets: the world's Settings entity (its portals and objective
    /// are entities of their own, sent with the rest).
    pub(super) fn settings_now(&self) -> String {
        let json = self
            .entities
            .map
            .values()
            .find_map(|(_, c)| match c {
                Component::Settings(s) => Some(s.json.as_str()),
                _ => None,
            })
            .unwrap_or("{}");
        let mut s: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(obj) = s.as_object_mut() {
            // how far nearby voice carries here, so clients fade voices over the same distance
            obj.insert("voice_radius".into(), serde_json::json!(self.cfg.voice_radius));
        }
        s.to_string()
    }

    pub(super) fn leave(&mut self, conn: u64) {
        self.watchers.remove(&conn);
        self.watcher_interest.remove(&conn);
        self.watcher_far.remove(&conn);
        if let Some(mut p) = self.players.remove(&conn) {
            eprintln!("{} left ({} here)", p.name, self.players.len());
            // a signed-in player's kept builds wait for their account: a reconnect can undo them
            if let Some(account) = p.account {
                let mut list = self.take_away(account);
                for k in std::mem::take(&mut p.kept) {
                    Self::put_kept(&mut list, k);
                }
                self.keep_away(account, list);
            }
            self.broadcast(&ToClient::Left { player: p.id }, None);
        }
    }

    /// What this world allows a view.
    fn limits(&self) -> interest::Limits {
        interest::Limits::new(self.cfg.view_radius_m, self.cfg.view_rings)
    }

    /// A chunk as a message, its encoding kept until the chunk changes.
    fn chunk_message(&self, key: ChunkKey) -> Option<ToClient> {
        let c = self.world.chunk(key)?;
        let mut cache = self.encoded.borrow_mut();
        let data = match cache.get(&key) {
            Some((v, data)) if *v == c.version => data.clone(),
            _ => {
                let data = c.encode();
                cache.insert(key, (c.version, data.clone()));
                data
            }
        };
        Some(ToClient::Chunk { key, version: c.version, data })
    }

    /// A chunk's states as a message, sent right after its `Chunk` when it has any (protocol 13).
    /// Not cached: a chunk has few states, and they change far less often than its blocks.
    fn chunk_state_message(&self, key: ChunkKey) -> Option<ToClient> {
        let s = self.world.states(key).filter(|s| !s.is_empty())?;
        Some(ToClient::ChunkState { key, data: s.encode() })
    }

    /// A chunk to one player, then its states if it has any. False if the player is gone.
    fn send_chunk(tx: &mpsc::Sender<Message>, m: &ToClient, states: Option<&ToClient>) -> bool {
        Self::send_to(tx, m) && states.is_none_or(|s| Self::send_to(tx, s))
    }

    /// Edits to everyone who sees them: everything to those who don't stream by view, and to
    /// those who do, the edits in chunks within their view (not in one still queued, which will
    /// carry them).
    /// The palette name of the block at `c`: `None` for air, or for an id the palette does not have.
    fn block_name(&self, c: [i32; 3]) -> Option<&str> {
        let b = self.world.get(c);
        if b == 0 {
            return None;
        }
        self.cfg.palette.get(usize::from(b) - 1).map(String::as_str)
    }

    /// A `Use` (protocol 15). Reach comes first, as an edit's (`Why::TooFar`). A block that is not
    /// usable (`works.rs`) does nothing and says nothing. A lever needs the build rights an edit
    /// needs; doors, gates and trapdoors do not (the lead's decision, P7.2). A door panel opens or
    /// shuts its whole grid of panels, each set to the used panel's new state. The changes are
    /// applied here as edits under `CIRCUIT_PLAYER` and returned for the broadcast.
    fn use_block(&mut self, account: Option<u64>, at: Option<[f32; 3]>, cell: [i32; 3]) -> Result<Vec<Applied>, Why> {
        if !self.cfg.bounds.contains(cell) {
            return Err(Why::Outside);
        }
        if !within_reach(at, cell) {
            return Err(Why::TooFar);
        }
        // A plate is never toggled by hand (the tick presses it). A button is pressed by a `Use`
        // only while circuits run, since only the circuit tick lets it up again; and a pressed one
        // is left to come up, so a second `Use` does not cancel another player's press.
        let block = self.world.get(cell);
        let button = self.presses.button(block);
        if self.presses.plate(block).is_some() || button.is_some_and(|(pressed, _)| pressed || !self.cfg.circuits) {
            return Ok(Vec::new());
        }
        let Some(name) = self.block_name(cell).map(str::to_string) else {
            return Ok(Vec::new());
        };
        let Some(target) = self.cfg.works.toggle_of(&name) else {
            return Ok(Vec::new());
        };
        if !self.cfg.works.usable_without_rights(&name) {
            let claimed = self.plots.iter().any(|pl| pl.holds(cell) && !account.is_some_and(|a| pl.builders.contains(&a)));
            if claimed {
                return Err(Why::Claimed);
            }
        }
        // a palette name's id: 1-based, 0 is air
        let id_of = |n: &str| self.cfg.palette.iter().position(|p| p == n).and_then(|i| u16::try_from(i + 1).ok());
        let changes: Vec<([i32; 3], u16)> = match works::panel_open(&target) {
            Some(open) => works::door_grid(cell, |c| self.block_name(c))
                .into_iter()
                .filter_map(|c| {
                    let to = works::set_open(self.block_name(c)?, open)?;
                    let id = id_of(&to)?;
                    (id != self.world.get(c)).then_some((c, id))
                })
                .collect(),
            None => id_of(&target).map(|id| vec![(cell, id)]).unwrap_or_default(),
        };
        let mut applied = Vec::new();
        for (c, block) in changes {
            let Ok(old) = self.world.edit(c, block) else {
                continue;
            };
            self.flora.invalidate_column(c[0], c[2]);
            self.seq += 1;
            self.log.push((self.seq, now_unix(), "circuit".into(), None, c, old, block));
            self.reactions.wake(c);
            self.dirty.insert(ChunkKey::of(c));
            let now_secs = self.started.elapsed().as_secs_f64();
            self.far.edit(c, |k| self.world.get(k), &self.cfg.far_classes, now_secs);
            self.snap_changed.insert(vox_format::zone_of(ChunkKey::of(c)));
            applied.push(Applied { seq: self.seq, player: wire::CIRCUIT_PLAYER, id: 0, cell: c, block });
            // a pressed button goes up again by itself (`circuit_one` releases it when this is due)
            if self.presses.button_up(block).is_some() {
                self.button_timers.insert(c, self.sim_tick + works::BUTTON_TICKS);
            }
        }
        Ok(applied)
    }

    fn broadcast_edits(&mut self, applied: Vec<Applied>) {
        let everyone = self.players.values().all(|p| p.interest.is_none()) && self.watcher_interest.is_empty();
        if everyone {
            return self.broadcast(&ToClient::Edits(applied), None);
        }
        let mut gone = Vec::new();
        let for_view = |i: &mut Interest, me: u32| -> Vec<Applied> { i.edits_for(&applied, me) };
        for (conn, p) in self.players.iter_mut() {
            let mine = match p.interest.as_mut() {
                None => applied.clone(),
                Some(i) => for_view(i, p.id),
            };
            if !mine.is_empty() && !Self::send_to(&p.tx, &ToClient::Edits(mine)) {
                gone.push(*conn);
            }
        }
        for (conn, tx) in &self.watchers {
            let mine = match self.watcher_interest.get_mut(conn) {
                None => applied.clone(),
                Some(i) => for_view(i, u32::MAX),
            };
            if !mine.is_empty() && !Self::send_to(tx, &ToClient::Edits(mine)) {
                gone.push(*conn);
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// Set a cell's state (fire's burning, char, snow, a plant's char) and queue the change for
    /// the players who see its chunk. False, with nothing changed, when the value is already that,
    /// when the cell is air, or when the chunk is full (see `ChunkStates::set`).
    ///
    /// Rule: states exist only on non-air blocks. A plant's char and its snow sit on the ground
    /// block under the plant's root, never on the air above it (docs/design/block-state.md §2).
    pub(super) fn set_cell_state(&mut self, c: vox_core::world::Cell, kind: Kind, value: u16) -> bool {
        if self.world.get(c) == 0 || self.world.state(c, kind) == value {
            return false;
        }
        if self.world.set_state(c, kind, value).is_err() {
            return false;
        }
        self.state_dirty.insert(ChunkKey::of(c));
        // a key queued twice stays one key: the tick sends the value the state has then
        self.pending_states.insert((c, kind as u8));
        // a state change can start a reaction here or next to it (block-catalogue.md §9)
        self.reactions.wake(c);
        true
    }

    /// The fire's tick, run by the world thread on every `Tick` before the states go out. Each
    /// `sim::TICK_MS` of wall clock is one sim tick, at most four in a row, so a stall catches up
    /// over a few ticks rather than in one burst. Fire runs only while something burns, and snow
    /// (`snow_one`) runs on every tick of a world with weather. With both off nothing runs.
    ///
    /// Determinism: the rules are integers over the tick, the cell and the seed. The weather is
    /// floats, sampled once per chunk per tick and quantised by `Env::from_air`, so the guarantee
    /// is that the rules give the same changes for the same Env sequence (`sim::tests`), and two
    /// servers agree while they see the same weather.
    pub(super) fn sim_step(&mut self) {
        if !self.cfg.fire && !self.cfg.snow && !self.cfg.wet && !self.cfg.circuits && !self.cfg.reactions {
            return;
        }
        let tick = Duration::from_millis(sim::TICK_MS);
        let (due, paid) = sim_ticks_due(self.sim_at.elapsed());
        self.sim_at += paid;
        // still behind after the catch-up: those ticks are not owed, so the clock starts over
        if self.sim_at.elapsed() >= tick {
            self.sim_at = Instant::now();
        }
        self.sim_run(due);
    }

    /// `ticks` sim ticks, without the clock: `sim_step` calls this, and the tests drive it.
    pub(super) fn sim_run(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.sim_tick += 1;
            let tick = self.sim_tick;
            if !self.fire.is_empty() {
                self.sim_one(tick);
            }
            if self.cfg.snow {
                self.snow_one(tick);
            }
            if self.cfg.wet {
                self.wet_one(tick);
            }
            if self.cfg.circuits {
                self.circuit_one(tick);
            }
            // after the circuits, so a charge set this tick can light a cell in the same tick
            if self.cfg.reactions {
                self.reaction_one(tick);
            }
        }
    }

    /// The awake set from the world as it is now, for a world that has just been opened or restored:
    /// neither keeps one, so the reactions waiting on their rolls would otherwise stop (see
    /// `Reactions::rebuild`). With reactions off nothing runs, so the set stays empty.
    pub(super) fn rebuild_reactions(&mut self) {
        if !self.cfg.reactions {
            self.reactions = reactions::Reactions::default();
            return;
        }
        let view = reactions::View { world: &self.world, palette: &self.cfg.palette, rules: &self.rules, table: &self.reaction_table };
        self.reactions.rebuild(&view);
    }

    /// The reactions' tick (docs/design/block-catalogue.md §9), after the circuits. `Reactions::step`
    /// decides the awake cells from the world as it is now; the changes are applied here. A block
    /// change is an ordinary edit under `REACTION_PLAYER` (logged as "reaction"), as fire's and the
    /// circuit's are; a state is set as a state. A block change is refused inside a claimed plot, and
    /// a reaction lights a cell only when `--fire` is on and the plot allows it; both use the plot
    /// rule with no igniter (`may_burn`). A state change is not gated. A world with no awake cell
    /// does no work.
    fn reaction_one(&mut self, tick: u64) {
        if self.reactions.is_empty() {
            return;
        }
        let fire_on = self.cfg.fire;
        let changes = {
            let view = reactions::View { world: &self.world, palette: &self.cfg.palette, rules: &self.rules, table: &self.reaction_table };
            let plots = &self.plots;
            let ignite = |c: [i32; 3]| fire_on && may_burn(plots, c, None);
            let change = |c: [i32; 3]| may_burn(plots, c, None);
            let gate = reactions::Gate { ignite: &ignite, change: &change };
            self.reactions.step(&view, &mut self.fire, tick, self.sim_seed, self.cfg.reaction_cap, &gate)
        };
        let mut applied = Vec::new();
        let mut burnt = Vec::new();
        // block changes per chunk: a chunk changed by more than BULK_CHUNK goes out whole, below
        let mut per_chunk: HashMap<ChunkKey, usize> = HashMap::new();
        for change in changes {
            match change {
                reactions::Change::Block { cell, block } => {
                    let key = ChunkKey::of(cell);
                    // a block change clears the cell's states (`World::set`); wetness goes on with the
                    // block when the new one can hold it, so a dirt top that turns to mud stays wet
                    let wet = self.world.state(cell, Kind::Wet);
                    let Ok(old) = self.world.edit(cell, block) else { continue };
                    if wet > 0 && block != 0 && self.rules.soak_hold(block) > 0 {
                        self.set_cell_state(cell, Kind::Wet, wet);
                    }
                    self.flora.invalidate_column(cell[0], cell[2]);
                    self.seq += 1;
                    self.log.push((self.seq, now_unix(), "reaction".into(), None, cell, old, block));
                    self.dirty.insert(key);
                    let now_secs = self.started.elapsed().as_secs_f64();
                    self.far.edit(cell, |c| self.world.get(c), &self.cfg.far_classes, now_secs);
                    self.snap_changed.insert(vox_format::zone_of(key));
                    self.reactions.wake(cell);
                    *per_chunk.entry(key).or_default() += 1;
                    // a block that became air may have been holding a prop up, as a burnt one may
                    if block == 0 && old != 0 {
                        burnt.push(cell);
                    }
                    applied.push(Applied { seq: self.seq, player: wire::REACTION_PLAYER, id: 0, cell, block });
                }
                // a refused state (a full chunk) is not lost: its cell stays awake while its condition holds
                reactions::Change::State { cell, kind, value } => {
                    self.set_cell_state(cell, kind, value);
                }
                reactions::Change::Ignite { cell, value } => {
                    if !self.kindle(cell, value) {
                        self.fire.forget(cell);
                    }
                }
            }
        }
        let bulk: HashSet<ChunkKey> = per_chunk.iter().filter(|(_, n)| **n > BULK_CHUNK).map(|(k, _)| *k).collect();
        let applied: Vec<Applied> = applied.into_iter().filter(|a| !bulk.contains(&ChunkKey::of(a.cell))).collect();
        for part in applied.chunks(FIRE_EDITS_PER_MESSAGE) {
            self.broadcast_edits(part.to_vec());
        }
        let mut whole: Vec<ChunkKey> = bulk.into_iter().collect();
        whole.sort();
        for key in whole {
            self.broadcast_chunk(key);
        }
        if !burnt.is_empty() {
            self.drop_unsupported("reaction", None, burnt);
        }
    }

    /// One tick of fire: `Fire::step` decides every change from the world as it is at the start
    /// of the tick, then the changes are applied in the order it returns. Block changes are
    /// ordinary edits made by the fire (logged as "fire", sent as `FIRE_PLAYER`) at the end of
    /// the tick: as `Edits`, or a chunk whole when it changed by more than `BULK_CHUNK`.
    fn sim_one(&mut self, tick: u64) {
        self.sim_expose.clear();
        let changes = {
            let world = &self.world;
            let weather = self.weather.as_ref();
            let (over, block_size) = (self.sim_env_override, self.cfg.block_size);
            let mut env = |k: ChunkKey| env_at(weather, over, k, block_size);
            let expose = &mut self.sim_expose;
            let mut exposed = |c: [i32; 3]| sim::exposed_in(world, c, expose);
            let plots = &self.plots;
            let may = |c: [i32; 3], account: Option<u64>| may_burn(plots, c, account);
            // the two plant closures share the flora cache, so the cell is borrowed for both. A
            // tick's answer for a cell is kept for the rest of the tick: the world does not change
            // while the tick decides (its changes are applied after).
            let flora = std::cell::RefCell::new(&mut self.flora);
            let palette = &self.cfg.palette;
            let skips = self.rules.root_skips();
            type Near = Vec<([i32; 3], Option<sim::Burn>)>;
            let mut near_memo: HashMap<[i32; 3], Near> = HashMap::new();
            let mut plants_near = |c: [i32; 3]| -> Near {
                if let Some(v) = near_memo.get(&c) {
                    return v.clone();
                }
                let anchors = flora.borrow_mut().plants_touching(c, world, palette, &skips);
                let v: Near = anchors
                    .into_iter()
                    .map(|a| {
                        let burn = flora.borrow_mut().plant_at_anchor(a, world, palette, &skips).and_then(|p| sim::plant_burn(p.species));
                        (a, burn)
                    })
                    .collect();
                near_memo.insert(c, v.clone());
                v
            };
            let mut plant_cells = |a: [i32; 3]| -> Option<(sim::Burn, std::sync::Arc<[[i32; 3]]>)> {
                let mut f = flora.borrow_mut();
                let p = f.plant_at_anchor(a, world, palette, &skips)?;
                Some((sim::plant_burn(p.species)?, p.cells.clone()))
            };
            self.fire.step(world, &self.rules, tick, self.sim_seed, self.cfg.fire_cap, &mut env, &mut exposed, &may, &mut plants_near, &mut plant_cells)
        };
        // the igniters of the blocks this tick's burnouts take to air: `step` has forgotten them
        let mut burnt_by: HashMap<[i32; 3], Option<u64>> = self.fire.take_burnt_air().into_iter().collect();
        let mut applied = Vec::new();
        let mut burnt = Vec::new();
        let mut refused = 0usize;
        // block changes per chunk: a chunk changed by more than BULK_CHUNK goes out whole, below
        let mut per_chunk: HashMap<ChunkKey, usize> = HashMap::new();
        for change in changes {
            match change {
                sim::Change::Burning { cell, value } => {
                    // refused (a full chunk): the fire is not kept either, so it is not burning
                    if !self.kindle(cell, value) {
                        self.fire.forget(cell);
                        refused += 1;
                    }
                }
                sim::Change::Char { cell, value } => {
                    if !self.set_cell_state(cell, Kind::Char, u16::from(value)) {
                        refused += 1;
                    }
                }
                sim::Change::PlantChar { cell, value } => {
                    if !self.set_cell_state(cell, Kind::PlantChar, u16::from(value)) {
                        refused += 1;
                    }
                }
                sim::Change::Clear { cell } => {
                    self.set_cell_state(cell, Kind::Burning, 0);
                }
                sim::Change::Block { cell, block } => {
                    let key = ChunkKey::of(cell);
                    let Ok(old) = self.world.edit(cell, block) else {
                        refused += 1;
                        continue;
                    };
                    // a fire that burns out takes back what its igniter added there: burning the
                    // leaves a player placed counts as breaking them. Fire lit by nobody charges nobody.
                    if let Some(Some(a)) = burnt_by.remove(&cell) {
                        self.net.count(a, old, block);
                    }
                    self.flora.invalidate_column(cell[0], cell[2]);
                    self.seq += 1;
                    self.log.push((self.seq, now_unix(), "fire".into(), None, cell, old, block));
                    self.reactions.wake(cell);
                    self.dirty.insert(key);
                    let now_secs = self.started.elapsed().as_secs_f64();
                    self.far.edit(cell, |c| self.world.get(c), &self.cfg.far_classes, now_secs);
                    self.snap_changed.insert(vox_format::zone_of(key));
                    *per_chunk.entry(key).or_default() += 1;
                    if old != 0 {
                        burnt.push(cell);
                    }
                    applied.push(Applied { seq: self.seq, player: wire::FIRE_PLAYER, id: 0, cell, block });
                }
            }
        }
        // at most every 120 ticks (a minute): a full chunk would otherwise log every tick
        if refused > 0 && tick.saturating_sub(self.sim_logged_at) >= 120 {
            self.sim_logged_at = tick;
            eprintln!("{}: fire: {refused} change(s) refused at tick {tick} (a full chunk, or a block that would not change)", self.cfg.name);
        }
        // as a build does (`build_step`): a chunk changed by more than BULK_CHUNK goes out whole,
        // with its states; the rest go out as Edits, in order
        let bulk: HashSet<ChunkKey> = per_chunk.iter().filter(|(_, n)| **n > BULK_CHUNK).map(|(k, _)| *k).collect();
        let applied: Vec<Applied> = applied.into_iter().filter(|a| !bulk.contains(&ChunkKey::of(a.cell))).collect();
        for part in applied.chunks(FIRE_EDITS_PER_MESSAGE) {
            self.broadcast_edits(part.to_vec());
        }
        let mut whole: Vec<ChunkKey> = bulk.into_iter().collect();
        whole.sort();
        for key in whole {
            self.broadcast_chunk(key);
        }
        // what fire burnt away may have been holding a prop up, as a player's edit may
        if !burnt.is_empty() {
            self.drop_unsupported("fire", None, burnt);
        }
    }

    /// The wetness's tick (docs/design/block-state.md §4): the sweep reads the same chunks as the
    /// snow sweep (wet.rs) and returns the wetness values that changed, applied as `Wet` states. As
    /// snow, a world with no weather has none to make or dry.
    fn wet_one(&mut self, tick: u64) {
        if self.weather.is_none() && self.sim_env_override.is_none() {
            return;
        }
        self.sim_expose.clear();
        let changes = {
            let world = &self.world;
            let weather = self.weather.as_ref();
            let (over, block_size) = (self.sim_env_override, self.cfg.block_size);
            let mut env = |k: ChunkKey| env_at(weather, over, k, block_size);
            let expose = &mut self.sim_expose;
            let mut exposed = |c: vox_core::world::Cell| sim::exposed_in(world, c, expose);
            self.wet.step(world, &self.rules, tick, self.sim_seed, &mut env, &mut exposed)
        };
        // wetness the sweep held back (a chunk past its wet limit), then the states a full chunk refuses
        let mut refused = self.wet.take_refused();
        for (cell, value) in changes {
            // a full chunk refuses its new wetness: the cell keeps what it had, and the sweep tries
            // again on its next read of the chunk
            if !self.set_cell_state(cell, Kind::Wet, value) {
                refused += 1;
            }
        }
        self.wet_refused += refused;
        if refused > 0 && tick.saturating_sub(self.wet_logged_at) >= 120 {
            self.wet_logged_at = tick;
            eprintln!("{}: wet: {refused} change(s) refused at tick {tick} (a full chunk)", self.cfg.name);
        }
    }

    /// The circuit's tick (docs/design/block-catalogue.md §8), after wetness. The solver reads the
    /// blocks, their wetness and their charge as they are now, and its changes are applied as
    /// `Charged` states. A sink that is a door panel opens while its grid holds charge and shuts
    /// when it does not, by edits under `CIRCUIT_PLAYER`. A world with no circuit part in its
    /// palette has nothing to solve.
    ///
    /// Before the solve, the parts that read the world are settled, so a change counts in the same
    /// tick: a pressed button that is due goes up, a plate goes down while a player's feet are on it
    /// (`works::stands_on`) and up when none are, and a sensor is listed while a player is within
    /// `works::near_sensor`. Everything depends on the players' last poses and the tick only.
    fn circuit_one(&mut self, tick: u64) {
        if self.circuit_scan.is_empty() {
            return;
        }
        let CircuitScan { mut sources, sinks, plates, buttons, sensors } = self.circuit_parts();
        let mut applied = Vec::new();
        let mut released: HashSet<[i32; 3]> = HashSet::new();
        // a timer is kept only while its button is still pressed; a pressed button with none (a
        // world just opened) is released next tick
        self.button_timers.retain(|c, _| buttons.binary_search_by_key(c, |b| b.0).is_ok());
        for &(c, up) in &buttons {
            let due = *self.button_timers.entry(c).or_insert(tick + works::BUTTON_TICKS - 1);
            if due > tick {
                continue;
            }
            self.button_timers.remove(&c);
            if let Some(a) = self.circuit_swap(c, up) {
                applied.push(a);
                released.insert(c);
            }
        }
        let feet: Vec<[f32; 3]> = self.players.values().filter_map(|p| p.at).collect();
        for &(c, pressed, other) in &plates {
            let down = feet.iter().any(|f| works::stands_on(*f, c));
            if down == pressed {
                continue;
            }
            if let Some(a) = self.circuit_swap(c, other) {
                applied.push(a);
                if down {
                    sources.push(c);
                } else {
                    released.insert(c);
                }
            }
        }
        if !released.is_empty() {
            sources.retain(|c| !released.contains(c));
        }
        sources.extend(sensors.into_iter().filter(|c| feet.iter().any(|f| works::near_sensor(*f, *c))));
        let changes = circuit::solve(&CircuitView { world: &self.world }, &self.circuit_rules, &sources, tick, &mut self.circuit_timers);
        // The cap bounds the charges set this tick; clears always go, so no charge outlives its
        // source. A charge over the cap stays in the solver's reach, so the next tick sets it.
        let cap = self.cfg.circuit_cap;
        let mut charges = 0usize;
        let mut refused = 0usize;
        for change in changes {
            match change {
                circuit::Change::Charge { cell, strength } => {
                    if charges == cap {
                        continue;
                    }
                    charges += 1;
                    // a full chunk refuses the state: this cell stays uncharged (cells past it in another
                    // chunk can still charge); the solver offers it again
                    if !self.set_cell_state(cell, Kind::Charged, strength) {
                        refused += 1;
                    }
                }
                circuit::Change::Clear { cell } => {
                    self.set_cell_state(cell, Kind::Charged, 0);
                }
            }
        }
        if refused > 0 {
            self.circuit_refused += refused;
            if !self.circuit_noted {
                self.circuit_noted = true;
                eprintln!("{}: circuits: a charge was refused at tick {tick} (a full chunk); further refusals are not logged", self.cfg.name);
            }
        }
        // A door is one grid: it is open while any sink in it is charged. Each grid is done once.
        let mut done: HashSet<[i32; 3]> = HashSet::new();
        for &sink in &sinks {
            if done.contains(&sink) {
                continue;
            }
            let grid = works::door_grid(sink, |c| self.block_name(c));
            let open = sinks.iter().any(|s| grid.contains(s) && self.world.state(*s, Kind::Charged) > 0);
            for c in grid {
                done.insert(c);
                let Some(to) = self.block_name(c).and_then(|n| works::set_open(n, open)) else {
                    continue;
                };
                let Some(id) = self.cfg.palette.iter().position(|p| *p == to).and_then(|i| u16::try_from(i + 1).ok()) else {
                    continue;
                };
                if id == self.world.get(c) {
                    continue;
                }
                // the swap clears the cell's states; its charge is the solver's, so it is set again
                let charged = self.world.state(c, Kind::Charged);
                if let Some(a) = self.circuit_swap(c, id) {
                    applied.push(a);
                    if charged > 0 {
                        self.set_cell_state(c, Kind::Charged, charged);
                    }
                }
            }
        }
        if !applied.is_empty() {
            self.broadcast_edits(applied);
        }
    }

    /// One block swap the circuit makes (a door panel), as a player's edit is made: logged as
    /// "circuit", sent as `CIRCUIT_PLAYER`. None when the world refuses it.
    fn circuit_swap(&mut self, c: [i32; 3], block: u16) -> Option<Applied> {
        let old = self.world.edit(c, block).ok()?;
        self.flora.invalidate_column(c[0], c[2]);
        self.seq += 1;
        self.log.push((self.seq, now_unix(), "circuit".into(), None, c, old, block));
        self.reactions.wake(c);
        self.dirty.insert(ChunkKey::of(c));
        let now_secs = self.started.elapsed().as_secs_f64();
        self.far.edit(c, |k| self.world.get(k), &self.cfg.far_classes, now_secs);
        self.snap_changed.insert(vox_format::zone_of(ChunkKey::of(c)));
        Some(Applied { seq: self.seq, player: wire::CIRCUIT_PLAYER, id: 0, cell: c, block })
    }

    /// The cells the circuit tick lists: sources and generators (on while their block is their
    /// part), the logic parts (a clock of inverters runs with no source), the sinks that are door
    /// panels, the plates and pressed buttons (with the id they swap to), and the sensors (listed
    /// by the caller only while a player is near). Every list is sorted, so the solve does not
    /// depend on the order of the chunks.
    fn circuit_parts(&self) -> CircuitScan {
        let mut sources = Vec::new();
        let mut sinks = Vec::new();
        let mut plates = Vec::new();
        let mut buttons = Vec::new();
        let mut sensors = Vec::new();
        let size = vox_core::world::CHUNK;
        for key in self.world.chunk_keys() {
            let Some(chunk) = self.world.chunk(key) else {
                continue;
            };
            if chunk.is_empty() {
                continue;
            }
            let origin = key.origin();
            for dy in 0..size {
                for dz in 0..size {
                    for dx in 0..size {
                        let c = [origin[0] + dx, origin[1] + dy, origin[2] + dz];
                        let block = chunk.get(c);
                        if let Some((pressed, other)) = self.presses.plate(block) {
                            plates.push((c, pressed, other));
                        }
                        if let Some(up) = self.presses.button_up(block) {
                            buttons.push((c, up));
                        }
                        let Some(part) = self.circuit_rules.part(block) else {
                            continue;
                        };
                        match part.kind {
                            circuit::PartKind::Sink => {
                                let door = usize::from(block)
                                    .checked_sub(1)
                                    .and_then(|i| self.cfg.palette.get(i))
                                    .is_some_and(|n| works::panel_open(n).is_some());
                                if door {
                                    sinks.push(c);
                                }
                            }
                            circuit::PartKind::Sensor => sensors.push(c),
                            circuit::PartKind::Conductor => {}
                            _ => sources.push(c),
                        }
                    }
                }
            }
        }
        sources.sort_unstable();
        sinks.sort_unstable();
        plates.sort_unstable_by_key(|p| p.0);
        buttons.sort_unstable_by_key(|b| b.0);
        sensors.sort_unstable();
        CircuitScan { sources, sinks, plates, buttons, sensors }
    }

    /// Light `cell` (a block, or a plant's anchor) with `value` as its `Burning` state. The snow on
    /// it goes too: a burning block holds none (docs/design/block-state.md §2). False when the
    /// state was refused, as `set_cell_state` is.
    fn kindle(&mut self, cell: vox_core::world::Cell, value: u16) -> bool {
        if !self.set_cell_state(cell, Kind::Burning, value) {
            return false;
        }
        self.set_cell_state(cell, Kind::Snow, 0);
        true
    }

    /// The snow's tick (docs/design/block-state.md §2): the sweep reads a few chunks (snow.rs) and
    /// returns the depths that changed, which are applied as `Snow` states. A world with no weather
    /// (and no test air) has no snow to make or melt, so it does nothing.
    fn snow_one(&mut self, tick: u64) {
        if self.weather.is_none() && self.sim_env_override.is_none() {
            return;
        }
        self.sim_expose.clear();
        let changes = {
            let world = &self.world;
            let weather = self.weather.as_ref();
            let (over, block_size) = (self.sim_env_override, self.cfg.block_size);
            let mut env = |k: ChunkKey| env_at(weather, over, k, block_size);
            // the same exposure cache as fire's, cleared above: a column is scanned once a tick
            let expose = &mut self.sim_expose;
            let mut exposed = |c: vox_core::world::Cell| sim::exposed_in(world, c, expose);
            self.snow.step(world, &self.rules, &mut self.flora, &self.cfg.palette, tick, self.sim_seed, &mut env, &mut exposed)
        };
        let mut refused = 0usize;
        for (cell, depth) in changes {
            // a full chunk refuses its new snow: the cell keeps what it had, and the sweep tries
            // again when it next reads the chunk
            if !self.set_cell_state(cell, Kind::Snow, depth) {
                refused += 1;
            }
        }
        if refused > 0 && tick.saturating_sub(self.snow_logged_at) >= 120 {
            self.snow_logged_at = tick;
            eprintln!("{}: snow: {refused} change(s) refused at tick {tick} (a full chunk)", self.cfg.name);
        }
    }

    /// Light the burnable blocks on the six faces of a placed `fire` block, for an igniter who may
    /// build in them (`may_burn`). Only the states are set here; the first changes come on the
    /// next tick. A player's edit calls this, and so do the tests.
    pub(super) fn ignite_around(&mut self, cell: [i32; 3], account: Option<u64>) {
        if !self.cfg.fire {
            return;
        }
        for d in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
            let nb = [cell[0] + d[0], cell[1] + d[1], cell[2] + d[2]];
            if !may_burn(&self.plots, nb, account) {
                continue;
            }
            let Some(sim::Change::Burning { cell: at, value }) = self.fire.ignite(nb, account, &self.world, &self.rules, self.sim_tick, self.sim_seed) else {
                continue;
            };
            if !self.kindle(at, value) {
                self.fire.forget(at);
            }
        }
        // the grown plants that touch the fire block light too, at their anchors (the plot rule is
        // checked there, and a charred plant does not catch: `ignite_plant` refuses it)
        let anchors = {
            let skips = self.rules.root_skips();
            self.flora.plants_touching(cell, &self.world, &self.cfg.palette, &skips)
        };
        for anchor in anchors {
            if !may_burn(&self.plots, anchor, account) {
                continue;
            }
            let burn = {
                let skips = self.rules.root_skips();
                self.flora.plant_at_anchor(anchor, &self.world, &self.cfg.palette, &skips).and_then(|p| sim::plant_burn(p.species))
            };
            let Some(burn) = burn else { continue };
            let Some(sim::Change::Burning { cell: at, value }) = self.fire.ignite_plant(anchor, account, &self.world, &self.rules, burn, self.sim_tick, self.sim_seed) else {
                continue;
            };
            if !self.kindle(at, value) {
                self.fire.forget(at);
            }
        }
    }

    /// The queued state changes, once per tick, to each player and watcher who sees the chunk each
    /// change is in: the same test as edits (`Interest::wants_edit`), and everyone without a view.
    /// Each change carries the state's value now, so a state a block change cleared since it was
    /// queued goes out as 0. At most `STATE_PER_TICK` keys a tick, in cell order. Nothing is sent
    /// when nothing is queued.
    pub(super) fn broadcast_states(&mut self) {
        if self.pending_states.is_empty() {
            return;
        }
        let keys: Vec<(vox_core::world::Cell, u8)> = self.pending_states.iter().take(STATE_PER_TICK).copied().collect();
        for key in &keys {
            self.pending_states.remove(key);
        }
        let changes: Vec<StateChange> = keys
            .iter()
            .filter_map(|&(cell, kind)| {
                let kind = Kind::from_u8(kind)?;
                Some(StateChange { cell, kind: kind as u8, value: self.world.state(cell, kind) })
            })
            .collect();
        let for_view = |i: &mut Interest, changes: &[StateChange]| -> Vec<StateChange> {
            let mut out = Vec::new();
            for ch in changes {
                let k = ChunkKey::of(ch.cell);
                if i.wants_edit(k) {
                    i.mark_sent(k);
                    out.push(*ch);
                }
            }
            out
        };
        let mut gone = Vec::new();
        for (conn, p) in self.players.iter_mut() {
            let mine = match p.interest.as_mut() {
                None => changes.clone(),
                Some(i) => for_view(i, &changes),
            };
            if !mine.is_empty() && !Self::send_states(&p.tx, &mine) {
                gone.push(*conn);
            }
        }
        for (conn, tx) in &self.watchers {
            let mine = match self.watcher_interest.get_mut(conn) {
                None => changes.clone(),
                Some(i) => for_view(i, &changes),
            };
            if !mine.is_empty() && !Self::send_states(tx, &mine) {
                gone.push(*conn);
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// `changes` as `ToClient::State` messages, each at most the wire's cap. False if the player
    /// can't be sent them.
    fn send_states(tx: &mpsc::Sender<Message>, changes: &[StateChange]) -> bool {
        changes.chunks(wire::MAX_STATE_CHANGES).all(|part| Self::send_to(tx, &ToClient::State(part.to_vec())))
    }

    /// A whole chunk again (after a big build) to everyone who sees it.
    fn broadcast_chunk(&mut self, key: ChunkKey) {
        let Some(m) = self.chunk_message(key) else { return };
        let states = self.chunk_state_message(key);
        let mut gone = Vec::new();
        for (conn, p) in self.players.iter_mut() {
            let wanted = p.interest.as_mut().is_none_or(|i| {
                let w = i.wants_edit(key) || i.holds(key);
                if w {
                    i.mark_sent(key);
                }
                w
            });
            if wanted && !Self::send_chunk(&p.tx, &m, states.as_ref()) {
                gone.push(*conn);
            }
        }
        for (conn, tx) in &self.watchers {
            let wanted = self.watcher_interest.get_mut(conn).is_none_or(|i| {
                let w = i.wants_edit(key) || i.holds(key);
                if w {
                    i.mark_sent(key);
                }
                w
            });
            if wanted && !Self::send_chunk(tx, &m, states.as_ref()) {
                gone.push(*conn);
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// Chunks queued for those who stream by view, paced to each one's budget, then the far tiles
    /// (see [`WorldState::stream_far`]). Run every tick; edits and poses never wait behind these.
    fn stream_step(&mut self) {
        let dt = self.streamed_at.elapsed().as_secs_f64();
        self.streamed_at = Instant::now();
        let now = self.started.elapsed().as_secs_f64();
        let waiting = self.players.values().any(|p| p.interest.as_ref().is_some_and(|i| i.has_pending()))
            || self.watcher_interest.values().any(|i| i.has_pending());
        if waiting {
            self.stream_chunks(dt);
        }
        self.stream_far(dt, now);
    }

    /// The chunks part of [`WorldState::stream_step`].
    fn stream_chunks(&mut self, dt: f64) {
        // a chunk's size as last encoded, or a guess for one not encoded yet
        let sizes: HashMap<ChunkKey, usize> = self.encoded.borrow().iter().map(|(k, (_, d))| (*k, d.len())).collect();
        let size = |k: ChunkKey| sizes.get(&k).copied().unwrap_or(2048);
        let mut out: Vec<(mpsc::Sender<Message>, u64, Vec<ChunkKey>)> = Vec::new();
        for (conn, p) in self.players.iter_mut() {
            if let Some(i) = p.interest.as_mut() {
                let keys = i.take_paced(dt, size);
                if !keys.is_empty() {
                    out.push((p.tx.clone(), *conn, keys));
                }
            }
        }
        for (conn, i) in self.watcher_interest.iter_mut() {
            let keys = i.take_paced(dt, size);
            if let (false, Some(tx)) = (keys.is_empty(), self.watchers.get(conn)) {
                out.push((tx.clone(), *conn, keys));
            }
        }
        let mut gone = Vec::new();
        for (tx, conn, keys) in out {
            for k in keys {
                let states = self.chunk_state_message(k);
                if let Some(m) = self.chunk_message(k)
                    && !Self::send_chunk(&tx, &m, states.as_ref())
                {
                    gone.push(conn);
                    break;
                }
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// Far tiles for those who stream by view (docs/design/far-field-octree.md). Every held tile
    /// anyone wants is touched first, so eviction leaves it alone. Then at most one tile not yet
    /// held is built, the nearest to its player's view centre (a build over [`far::SLOW_BUILD`]
    /// skips the next tick). Then each one's paced share goes out. A connection that can't keep up
    /// is left, as with chunks.
    fn stream_far(&mut self, dt: f64, now: f64) {
        if self.players.values().all(|p| p.far.is_none()) && self.watcher_far.is_empty() {
            return;
        }
        let tick = self.far.next_tick();
        let chunk_y = chunk_y(self.cfg.bounds);
        for f in self.players.values().filter_map(|p| p.far.as_ref()).chain(self.watcher_far.values()) {
            f.touch_held(&mut self.far, tick);
        }
        if self.far.may_build() {
            let pick = {
                let interests: Vec<&FarInterest> =
                    self.players.values().filter_map(|p| p.far.as_ref()).chain(self.watcher_far.values()).collect();
                // the tie-break starts at a different player each tick
                far::pick_build(&interests, &self.far, tick as usize)
            };
            if let Some(key) = pick {
                let started = Instant::now();
                self.far.ensure(key, |k| self.world.chunk(k), chunk_y.clone(), &self.cfg.far_classes, tick);
                self.far.note_build(started.elapsed());
            }
        }
        let mut gone = Vec::new();
        for (conn, p) in self.players.iter_mut() {
            let Some(f) = p.far.as_mut() else { continue };
            let tiles = f.take_paced(dt, now, &mut self.far);
            if !Self::send_tiles(&p.tx, tiles) {
                gone.push(*conn);
            }
        }
        for (conn, f) in self.watcher_far.iter_mut() {
            let Some(tx) = self.watchers.get(conn) else { continue };
            let tiles = f.take_paced(dt, now, &mut self.far);
            if !Self::send_tiles(tx, tiles) {
                gone.push(*conn);
            }
        }
        for conn in gone {
            self.leave(conn);
        }
    }

    /// One take of far tiles, in order. False if the connection couldn't keep up.
    fn send_tiles(tx: &mpsc::Sender<Message>, tiles: Vec<(TileKey, u8, Vec<u8>)>) -> bool {
        tiles.into_iter().all(|(key, depth, bytes)| Self::send_to(tx, &ToClient::FarTile { key, depth, bytes }))
    }

    pub(super) fn send_weather(&mut self) {
        self.keyframe_at = Instant::now();
        let Some(w) = &self.weather else { return };
        let m = ToClient::Weather(Box::new(w.keyframe()));
        self.broadcast(&m, None);
    }

    /// A player's `Put` or `Remove`: refused at once when they're over their edit rate or
    /// already waiting on the directory, otherwise judged now, or, for advanced rights not yet
    /// known, held while the directory answers (`editor_answer`).
    fn entity_edit(&mut self, conn: u64, id: u32, edit: Edit) {
        let now = self.started.elapsed().as_secs_f64();
        let Some(p) = self.players.get_mut(&conn) else { return };
        let (account, tx) = (p.account, p.tx.clone());
        if !p.edits.take(now) || p.pending.is_some() {
            return self.refuse_entity(conn, &tx, id, EntityWhy::TooFast);
        }
        // a prop's owner comes from the server, like a portal's key: a new prop is stamped with the
        // account judging it, an existing one keeps the owner it has, so whatever owner the client
        // sent is overwritten (a page holds ids as JavaScript numbers, which lose a large id)
        let kept = match &edit {
            Edit::Put { entity: Some(id), .. } => match self.entities.map.get(id) {
                Some((_, Component::Prop(o))) => Some(o.owner),
                _ => None,
            },
            _ => None,
        };
        let edit = stamp_prop_owner(edit, account.or_else(|| self.cfg.editors_all.then(|| guest_account(conn))), kept);
        // a guest is judged as a builder, which the rules refuse; on a local `--editors-all`
        // world (no directory) a guest is an editor, judged as its local account (`guest_account`)
        let Some(account) = account else {
            let role = if self.cfg.editors_all { Role::Editor } else { Role::Builder };
            return self.apply_entity_edit(conn, id, edit, role);
        };
        if let Some(role) = self.role_of(account) {
            return self.apply_entity_edit(conn, id, edit, role);
        }
        // advanced rights are asked of the directory; the edit waits for the answer
        let asked = self.editors.as_ref().is_some_and(|asks| asks.try_send(Asking { conn, account }).is_ok());
        if !asked {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        }
        if let Some(p) = self.players.get_mut(&conn) {
            // the role is set when the answer comes (see `Pending`)
            p.pending = Some(Pending { id, edit, role: Role::Builder });
        }
    }

    /// What a signed-in account may do without asking: everyone (`--editors-all`), builders
    /// (no directory to ask), or the answer kept for `EDITOR_CACHE`. None: ask the directory.
    fn role_of(&self, account: u64) -> Option<Role> {
        if self.cfg.editors_all {
            return Some(Role::Editor);
        }
        if self.editors.is_none() {
            return Some(Role::Builder);
        }
        self.editor_cache
            .get(&account)
            .filter(|(at, _)| at.elapsed() < EDITOR_CACHE)
            .map(|(_, editor)| if *editor { Role::Editor } else { Role::Builder })
    }

    /// The plots changed (the directory's rules). Each player is sent their rights again, but
    /// only those whose rights changed.
    fn set_plots(&mut self, plots: Vec<Plot>) {
        self.plots = plots;
        let conns: Vec<u64> = self.players.keys().copied().collect();
        for conn in conns {
            self.send_rights(conn, true);
        }
    }

    /// What `conn` may do with plots, as the client judges its previews (`ToClient::Rights`):
    /// whether they may edit any box, and each plot, with whether they build there. No account
    /// number goes out. Judged as the edits are (`apply_entity_edit`): a guest is its local
    /// account on an `--editors-all` world.
    fn rights_for(&self, account: Option<u64>, conn: u64) -> ToClient {
        // an answer no longer kept (EDITOR_CACHE) is not a change: what was last said stands, so a
        // rules poll after the cache expires does not tell an editor they are none
        let said = self.players.get(&conn).and_then(|p| match &p.last_rights {
            Some(ToClient::Rights { editor, .. }) => Some(*editor),
            _ => None,
        });
        let editor = self.cfg.editors_all
            || account.is_some_and(|a| match self.role_of(a) {
                Some(role) => role == Role::Editor,
                None => said.unwrap_or(false),
            });
        let judged = account.or_else(|| self.cfg.editors_all.then(|| guest_account(conn)));
        let plots = self
            .plots
            .iter()
            // a plot the client would refuse the whole list for (`wire::sane_rights`) is left out;
            // `holds` never matches it either
            .filter(|pl| pl.x0 <= pl.x1 && pl.z0 <= pl.z1)
            .take(wire::MAX_RIGHTS_PLOTS)
            .map(|pl| wire::PlotRect { x0: pl.x0, z0: pl.z0, x1: pl.x1, z1: pl.z1, mine: judged.is_some_and(|a| pl.builders.contains(&a)) })
            .collect();
        ToClient::Rights { editor, plots }
    }

    /// Sends `conn` its rights as they are now. With `only_changed`, only when they differ from
    /// what was last sent to them.
    fn send_rights(&mut self, conn: u64, only_changed: bool) {
        let Some(p) = self.players.get(&conn) else { return };
        let (account, tx) = (p.account, p.tx.clone());
        let rights = self.rights_for(account, conn);
        if only_changed && p.last_rights.as_ref() == Some(&rights) {
            return;
        }
        if !Self::send_to(&tx, &rights) {
            return self.leave(conn);
        }
        if let Some(p) = self.players.get_mut(&conn) {
            p.last_rights = Some(rights);
        }
    }

    /// The directory answered whether `account` may make advanced edits (`None`: it did not
    /// answer, which refuses the held edit). A held edit is then judged, as it would have been.
    fn editor_answer(&mut self, conn: u64, account: u64, editor: Option<bool>) {
        if let Some(e) = editor {
            self.editor_cache.retain(|_, (at, _)| at.elapsed() < EDITOR_CACHE);
            self.editor_cache.insert(account, (Instant::now(), e));
        }
        // the answer may change their rights, whether or not an edit waits on it
        self.send_rights(conn, false);
        // a fill held for this answer is judged now (with the answer kept), or refused without one
        if let Some((id, min, max, block, mode)) = self.players.get_mut(&conn).and_then(|p| p.pending_fill.take()) {
            if editor.is_some() {
                self.start_fill(conn, id, min, max, block, mode);
            } else if let Some(tx) = self.players.get(&conn).map(|p| p.tx.clone()) {
                self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
            }
        }
        let Some(p) = self.players.get_mut(&conn) else { return };
        let Some(pending) = p.pending.take() else { return };
        let tx = p.tx.clone();
        match editor {
            None => self.refuse_entity(conn, &tx, pending.id, EntityWhy::Unavailable),
            Some(true) => self.apply_entity_edit(conn, pending.id, pending.edit, Role::Editor),
            Some(false) => self.apply_entity_edit(conn, pending.id, pending.edit, Role::Builder),
        }
    }

    /// Tells the sender their edit was refused, and no one else.
    fn refuse_entity(&mut self, conn: u64, tx: &mpsc::Sender<Message>, id: u32, why: EntityWhy) {
        if !Self::send_to(tx, &ToClient::EntityRefused { id, why }) {
            self.leave(conn);
        }
    }

    /// Checks an edit against the rules, then makes it. A player portal the directory keeps
    /// (a new one, which costs Authority, or a keyed one, moved, re-linked or removed) is held
    /// while the directory answers (`hold_for_directory`, `portal_answer`); anything else is
    /// made at once (`commit_edit`).
    fn apply_entity_edit(&mut self, conn: u64, id: u32, edit: Edit, role: Role) {
        let Some(p) = self.players.get(&conn) else { return };
        let (signed_in, at, tx) = (p.account, p.at, p.tx.clone());
        let judged = signed_in.or_else(|| self.cfg.editors_all.then(|| guest_account(conn)));
        if let Err(why) = self.judge(&edit, role, judged, at, self.view_of(conn)) {
            return self.refuse_entity(conn, &tx, id, why);
        }
        // only a signed-in player has a directory account to ask about portals
        if let Some(account) = signed_in {
            match self.directory_first(&edit, role, false) {
                Ok(None) => {}
                Ok(Some((call, body))) => return self.hold_for_directory(conn, Pending { id, edit, role }, account, call, body),
                Err(why) => return self.refuse_entity(conn, &tx, id, why),
            }
        }
        self.commit_edit(conn, id, edit);
    }

    /// The directory call a judged edit needs before the world may make it, if any: a new
    /// portal by a builder is charged (`Make`); a keyed portal is moved (`Update`, unless
    /// `moved` is already done), given another destination (`Link`), or removed (`Remove`).
    /// None: the world makes the edit alone. Errors refuse the edit: a destination the
    /// directory cannot hold for a keyed portal (see `keyed_call`).
    fn directory_first(&self, edit: &Edit, role: Role, moved: bool) -> Result<Option<(PortalCall, serde_json::Value)>, EntityWhy> {
        match edit {
            Edit::Put { entity: None, component: Component::Portal(p), .. } if role == Role::Builder => {
                // the directory charges a builder's portal and keeps its key, so it is asked
                // before it is placed; an editor's is free, and unkeyed
                Ok(Some((PortalCall::Make, make_body(p))))
            }
            Edit::Put { entity: Some(id), component: Component::Portal(new), .. } => match self.entities.map.get(id) {
                Some((_, Component::Portal(old))) if old.key.is_some() => {
                    // a player's portal belongs to its owner: an editor's change is refused here,
                    // not asked of the directory, which would refuse it for the owner check
                    if role == Role::Editor {
                        return Err(EntityWhy::NotYours);
                    }
                    let current = old.key.and_then(|k| self.portal_routes.get(&k)).and_then(|r| r.to.as_deref());
                    keyed_call(old, new, moved, current)
                }
                _ => Ok(None),
            },
            Edit::Remove { entity, .. } => match self.entities.map.get(entity) {
                Some((_, Component::Portal(p))) => match p.key {
                    // as above: an editor may not remove a player's portal
                    Some(_) if role == Role::Editor => Err(EntityWhy::NotYours),
                    Some(key) => Ok(Some((PortalCall::Remove, serde_json::json!({ "key": key })))),
                    None => Ok(None),
                },
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// Holds a judged edit while the directory answers a portal call (one held edit per player),
    /// and asks it. Without a directory, or when the question can't be queued, the edit is
    /// refused as unavailable.
    ///
    /// A `Make` carries an idempotency key built from the world, the account, the edit's id and
    /// its body (not the connection). The directory keeps the answer to a key for a day and gives
    /// it again for a repeat, so a retry of the same edit is charged once, on whatever connection
    /// it comes. The editor keeps its ids unique across reconnects and page reloads (`editor`). A
    /// client that retries with a new edit id, or the same id for another place, makes a new
    /// request, which the directory may charge again.
    fn hold_for_directory(&mut self, conn: u64, pending: Pending, account: u64, call: PortalCall, mut body: serde_json::Value) {
        let Some(tx) = self.players.get(&conn).map(|p| p.tx.clone()) else { return };
        let id = pending.id;
        if self.portals.is_none() {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        }
        if call == PortalCall::Make {
            // one request id per purchase: a repeat of the same request is answered, not charged
            // again, and a different request under the same edit id is a new one
            let key = idem_key(&self.cfg.name, account, id, &body);
            body["idem"] = serde_json::json!(key);
        }
        let asked = self.portals.as_ref().is_some_and(|asks| {
            asks.try_send(PortalAsk { conn: Some(conn), account, id, call, body }).is_ok()
        });
        if !asked {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        }
        if let Some(p) = self.players.get_mut(&conn) {
            p.pending = Some(pending);
        }
    }

    /// Asks the directory to refund a portal's charge, for a portal the world did not place.
    /// Nobody waits for the answer; a failed refund is logged by the office.
    fn refund_portal(&mut self, account: u64, key: i64) {
        if !self.ask_refund(account, key) {
            // the queue is full: the tick tries once more (see `run`)
            self.refunds_due.push((account, key));
        }
    }

    fn ask_refund(&self, account: u64, key: i64) -> bool {
        self.portals.as_ref().is_some_and(|asks| {
            asks.try_send(PortalAsk { conn: None, account, id: 0, call: PortalCall::Refund, body: serde_json::json!({ "key": key }) }).is_ok()
        })
    }

    /// Where walking through a doorway leads: its own url and arrival, or for a keyed portal to
    /// a world or a pair, the url and arrival its rules row gives (None: no travel).
    fn travel_of(&self, p: &Portal) -> Option<(Option<String>, [f32; 3])> {
        match &p.to {
            Dest::World { .. } | Dest::Pair { .. } => {
                let route = self.portal_routes.get(&p.key?)?;
                Some((Some(route.url.clone()?), route.arrive))
            }
            _ => p.travel(),
        }
    }

    /// The directory answered a held portal call for `conn`'s edit. Refusals (no answer, a
    /// refused call) refuse the edit. A new portal the directory made is judged again as it
    /// stands now, and placed with its key (or refunded, when the rules no longer allow it). A
    /// moved keyed portal is then given its destination, if that changed, or is made here.
    fn portal_answer(&mut self, conn: u64, account: u64, id: u32, call: PortalCall, status: Option<u16>, body: serde_json::Value) {
        let Some(p) = self.players.get_mut(&conn) else {
            // they left while the directory answered: a portal it made is given back, unless the
            // charge is in use. A portal already placed under its key is kept (the retry that
            // reached the directory first placed it), and so is one whose edit still waits for its
            // own answer on another connection of the account: that answer places it, or refunds it
            if let (PortalCall::Make, Some(200), Some(key)) = (call, status, body["key"].as_i64()) {
                let placed = self.entities.map.values().any(|(_, c)| matches!(c, Component::Portal(p) if p.key == Some(key)));
                let waiting = self.players.values().any(|p| p.account == Some(account) && p.pending.as_ref().is_some_and(|q| q.id == id));
                if !placed && !waiting {
                    self.refund_portal(account, key);
                }
            }
            return;
        };
        let (tx, at) = (p.tx.clone(), p.at);
        let Some(Pending { id, edit, role }) = p.pending.take() else { return };
        let Some(status) = status else {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        };
        if status != 200 {
            return self.refuse_entity(conn, &tx, id, portal_refusal(call, status));
        }
        match call {
            PortalCall::Make => {
                let Edit::Put { component: Component::Portal(mut made), .. } = edit else {
                    return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
                };
                // a reply with no key cannot be placed or refunded by key: the player is refused
                let Some(key) = body["key"].as_i64() else {
                    return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
                };
                // a rules fetch that came first has already placed this portal (its key is in
                // the list the directory keeps): it is placed, so nothing more is answered
                // (a retry after a reconnect gets the same key: the portal is not placed again,
                // but the sender is told the edit is done, or its page would wait for ever)
                let existing = self.entities.map.iter().find_map(|(e, (seq, c))| {
                    matches!(c, Component::Portal(p) if p.key == Some(key)).then_some((*e, *seq))
                });
                if let Some((entity, seq)) = existing {
                    if !Self::send_to(&tx, &ToClient::EntityDone { id, entity, seq }) {
                        self.leave(conn);
                    }
                    return;
                }
                // judged as the builder proposed it (with no key, as a new portal must be), now
                let proposed = Edit::Put { entity: None, expect: None, component: Component::Portal(made.clone()) };
                if let Err(why) = self.judge(&proposed, role, Some(account), at, self.view_of(conn)) {
                    self.refund_portal(account, key);
                    return self.refuse_entity(conn, &tx, id, why);
                }
                made.key = Some(key);
                if let Some(name) = body["name"].as_str() {
                    made.name = name.to_string();
                }
                if let Err(why) = Component::Portal(made.clone()).validate() {
                    self.refund_portal(account, key);
                    return self.refuse_entity(conn, &tx, id, why);
                }
                let placed = self.commit_edit(conn, id, Edit::Put { entity: None, expect: None, component: Component::Portal(made) });
                if !placed {
                    // no id was left for it: the charge is given back (the player was refused)
                    self.refund_portal(account, key);
                }
            }
            PortalCall::Update => match self.directory_first(&edit, role, true) {
                Ok(Some((next, next_body))) => self.hold_for_directory(conn, Pending { id, edit, role }, account, next, next_body),
                Ok(None) => self.commit_after_directory(conn, id, edit, role),
                Err(why) => self.refuse_entity(conn, &tx, id, why),
            },
            PortalCall::Link => self.commit_after_directory(conn, id, edit, role),
            PortalCall::Remove => {
                if body["removed"].as_bool() == Some(true) {
                    self.commit_after_directory(conn, id, edit, role);
                } else {
                    // the directory had no such portal: the list it keeps has already moved on
                    self.refuse_entity(conn, &tx, id, EntityWhy::Changed);
                }
            }
            PortalCall::Refund => {}
        }
    }

    /// Judges an edit again, now the directory has answered (the place, the rights and the
    /// caps may all have changed while it was held), then makes it.
    fn commit_after_directory(&mut self, conn: u64, id: u32, edit: Edit, role: Role) {
        let Some(p) = self.players.get(&conn) else { return };
        let (account, at, tx) = (p.account, p.at, p.tx.clone());
        if let Err(why) = self.judge(&edit, role, account, at, self.view_of(conn)) {
            return self.refuse_entity(conn, &tx, id, why);
        }
        self.commit_edit(conn, id, edit);
    }

    /// Makes an edit the rules have passed: a new edit number (taken only once the change is
    /// made), the entity log, and the change to everyone. An Objective or Settings change is
    /// taken up by the running world. Returns whether it was made; when it was not (no id left
    /// for a new entity), the player has been refused.
    fn commit_edit(&mut self, conn: u64, id: u32, edit: Edit) -> bool {
        let Some(p) = self.players.get(&conn) else { return false };
        let (name, tx, account) = (p.name.clone(), p.tx.clone(), p.account);
        let by = name.clone();
        let seq = self.seq + 1;
        let when = now_unix();
        let keyed: bool;
        // the cells a prop stood in before this edit took it away or moved it: what stood on it
        // (on a table) may have lost its support
        let mut vacated: Vec<[i32; 3]> = Vec::new();
        let (change, zones, touched) = match edit {
            Edit::Put { entity, component, .. } => {
                let old = entity.and_then(|e| self.entities.map.get(&e)).map(|(_, c)| c.clone());
                keyed = matches!(component, Component::Portal(ref p) if p.key.is_some())
                    || matches!(old, Some(Component::Portal(ref p)) if p.key.is_some());
                let Some(eid) = self.entities.put(seq, when, name, account, entity, component.clone()) else {
                    // no id left to give a new entity
                    self.refuse_entity(conn, &tx, id, EntityWhy::TooMany);
                    return false;
                };
                self.props.index_change(eid, old.as_ref(), Some(&component));
                if let Some(Component::Prop(q)) = &old {
                    vacated = self.props.cells(q);
                }
                let mut zones = vec![entities::zone_key(&component)];
                zones.extend(old.as_ref().map(entities::zone_key));
                let touched = is_objective_or_settings(&component)
                    || is_biome_paint(&component)
                    || old.as_ref().is_some_and(|c| is_objective_or_settings(c) || is_biome_paint(c));
                (EntityChange { seq, entity: eid, component: Some(component) }, zones, touched)
            }
            Edit::Build { node } => return self.start_build(conn, id, node),
            Edit::Remove { entity, .. } => {
                let Some(old) = self.entities.remove(seq, when, name, account, entity) else {
                    self.refuse_entity(conn, &tx, id, EntityWhy::Changed);
                    return false;
                };
                self.props.index_change(entity, Some(&old), None);
                if let Component::Prop(q) = &old {
                    vacated = self.props.cells(q);
                }
                keyed = matches!(old, Component::Portal(ref p) if p.key.is_some());
                let touched = is_objective_or_settings(&old) || is_biome_paint(&old);
                (EntityChange { seq, entity, component: None }, vec![entities::zone_key(&old)], touched)
            }
        };
        self.seq = seq;
        if keyed {
            // the directory's list is about to change: its fetch is woken, and any list fetched
            // from now on (that began after this) is applied. The time is taken first, so a
            // fetch that begins after the wake is never older than it.
            self.last_keyed_commit = Some(Instant::now());
            if let Some(now) = &self.rules_now {
                now.notify_one();
            }
        }
        // the zones it was in and is in are changed for the next snapshot
        self.snap_changed.extend(zones);
        let done = ToClient::EntityDone { id, entity: change.entity, seq };
        self.broadcast_entities(vec![change]);
        // to the sender alone, after the change itself, so the page's `done` follows the
        // `entities` event that carries it
        if !Self::send_to(&tx, &done) {
            self.leave(conn);
        }
        if touched {
            self.refresh_from_entities();
        }
        // the same rule as for a broken block: what was held up by the prop that went (or moved
        // away) goes with it, as the player who did it
        if !vacated.is_empty() {
            self.drop_unsupported(&by, account, vacated);
        }
        true
    }

    /// The entity the edit is about, as the sender last saw it: it must exist, and `expect` must
    /// be the seq of its last change (`Changed` otherwise).
    fn held(&self, id: EntityId, expect: Option<u64>) -> Result<&Component, EntityWhy> {
        let seq = self.entities.seq_of(id).ok_or(EntityWhy::Changed)?;
        if expect != Some(seq) {
            return Err(EntityWhy::Changed);
        }
        self.entities.map.get(&id).map(|(_, c)| c).ok_or(EntityWhy::Changed)
    }

    /// The prop rules for an edit of `editing` (None for a new entity): whether the world accepts
    /// a prop's hash, whether its footprint is free, the cells it covers and whether it has a
    /// surface to stand on. The footprint check
    /// leaves out the entity being changed, so a prop may be turned or moved onto its own old cells.
    #[allow(clippy::type_complexity)]
    fn prop_rules(
        &self,
        editing: Option<EntityId>,
    ) -> (
        impl Fn(&[u8; 16]) -> bool + '_,
        impl Fn(&Prop) -> bool + '_,
        impl Fn(&Prop) -> Vec<[i32; 3]> + '_,
        impl Fn(&Prop) -> bool + '_,
    ) {
        let lib = &self.props;
        let known = move |hash: &[u8; 16]| lib.known(hash);
        let cells = move |p: &Prop| lib.cells(p);
        let free = move |p: &Prop| {
            // only the props near `p` (the index), not every prop in the world
            let others = lib
                .near(p)
                .into_iter()
                .filter(move |id| Some(*id) != editing)
                .filter_map(|id| match self.entities.map.get(&id) {
                    Some((_, Component::Prop(q))) => Some(q),
                    _ => None,
                });
            props::free(lib, p, others, |c| self.world.get(c) != 0)
        };
        let supported = move |p: &Prop| self.stands(p);
        (known, free, cells, supported)
    }

    /// Is this block water? The palette names it, as the terrain does (`vox_core::terrain`).
    fn is_water(&self, block: u16) -> bool {
        block != 0 && self.cfg.palette.get(usize::from(block) - 1).is_some_and(|n| n == "water")
    }

    /// The height below which the world is solid with no blocks (the Void's endless floor): the
    /// live Settings' `floor`, read as the client reads it, so both agree on what is ground.
    fn endless_floor(&self) -> Option<i32> {
        self.applied.get("floor").and_then(|v| v.as_i64()).map(|f| f as i32)
    }

    /// Does the prop stand on a surface it accepts, in the world as it is now? Blocks that hold a
    /// prop up are those that are neither air nor water, and the endless floor; a table is
    /// another prop.
    fn stands(&self, p: &Prop) -> bool {
        let floor = self.endless_floor();
        let solid = |c: [i32; 3]| {
            if floor.is_some_and(|f| c[1] < f) {
                return true;
            }
            let b = self.world.get(c);
            b != 0 && !self.is_water(b)
        };
        let water = |c: [i32; 3]| self.is_water(self.world.get(c));
        self.props.stands(p, &solid, &water, |id| match self.entities.map.get(&id) {
            Some((_, Component::Prop(q))) => Some(q),
            _ => None,
        })
    }

    /// Removes the props that have lost what they stood on, after blocks changed at `broken` (a
    /// cell that held a block: broken, replaced, or turned to water). A prop that no longer has any
    /// of its surfaces and leaned on one of those cells is removed as the player `by` made it
    /// go: the same entity log, edit number and broadcast as an editor's removal. The removed
    /// prop's own cells then count as broken, so what stood on it (on a table) goes too. Only
    /// props in the chunk columns around each cell are looked at. A prop already floating before
    /// (placed before this rule) is left alone, and so is an orphan (its hash is not in the
    /// catalogue, so it has no surfaces to lose). Nothing goes back to an inventory yet: there
    /// is none.
    pub(super) fn drop_unsupported(&mut self, by: &str, account: Option<u64>, broken: Vec<[i32; 3]>) {
        let mut changes = Vec::new();
        let mut broken = broken;
        while !broken.is_empty() {
            let cells: HashSet<[i32; 3]> = broken.drain(..).collect();
            // the props around any of the cells, once each
            let mut candidates: Vec<EntityId> = cells.iter().flat_map(|&c| self.props.around(c)).collect();
            candidates.sort_unstable();
            candidates.dedup();
            for id in candidates {
                let Some((_, Component::Prop(p))) = self.entities.map.get(&id) else { continue };
                if !self.props.leans_on(p, &cells) || self.stands(p) {
                    continue;
                }
                let p = p.clone();
                let seq = self.seq + 1;
                let Some(old) = self.entities.remove(seq, now_unix(), by.to_string(), account, id) else { continue };
                self.props.index_change(id, Some(&old), None);
                self.seq = seq;
                self.snap_changed.insert(entities::zone_key(&old));
                changes.push(EntityChange { seq, entity: id, component: None });
                broken.extend(self.props.cells(&p));
            }
        }
        if !changes.is_empty() {
            self.broadcast_entities(changes);
        }
    }

    /// Starts a build the rules have passed (`judge`): the node's recipe is expanded and checked
    /// (`expand_node`), and the build is queued for `build_step`. A refusal is answered to the
    /// builder alone. The build is made by the builder as ordinary edits are, so it is logged
    /// the same way. Returns whether it was started.
    fn start_build(&mut self, conn: u64, id: u32, node: EntityId) -> bool {
        let Some(p) = self.players.get(&conn) else { return false };
        let (player, name, account, tx) = (p.id, p.name.clone(), p.account, p.tx.clone());
        // the slot is taken before the recipe is expanded, so a refused build costs it too
        self.last_build = Some(Instant::now());
        let blocks = match self.expand_node(node, account) {
            Ok(blocks) => blocks,
            Err(why) => {
                self.refuse_entity(conn, &tx, id, why);
                return false;
            }
        };
        self.builds.push_back(BuildJob {
            conn,
            id,
            node: Some(node),
            player,
            name,
            account,
            blocks: VecDeque::from(blocks),
            last_seq: self.seq,
            undo: None,
            changed: Vec::new(),
            left: 0,
        });
        true
    }

    /// Keeps a finished build for its builder's undo (`ToServer::Unbuild`): on their connection,
    /// while they are here. Builds go on when their builder leaves, so one that finishes after that
    /// is kept for the account instead, and so is one whose builder has come back on another
    /// connection meanwhile (the account's builds are on that one by then).
    fn keep_build(&mut self, conn: u64, account: Option<u64>, kept: KeptBuild) {
        let here = if self.players.contains_key(&conn) {
            Some(conn)
        } else {
            account.and_then(|a| self.players.iter().find(|(_, p)| p.account == Some(a)).map(|(c, _)| *c))
        };
        if let Some(p) = here.and_then(|c| self.players.get_mut(&c)) {
            Self::put_kept(&mut p.kept, kept);
        } else if let Some(a) = account {
            let mut list = self.take_away(a);
            Self::put_kept(&mut list, kept);
            self.keep_away(a, list);
        }
    }

    /// Adds a finished build to a player's kept list: once per build number, and at most
    /// `KEPT_BUILDS`, the oldest dropped first. Then the oldest go while the list holds more than
    /// `KEPT_CELLS_PER_PLAYER` cells, but never the newest build.
    fn put_kept(list: &mut VecDeque<KeptBuild>, kept: KeptBuild) {
        list.retain(|k| k.build != kept.build);
        list.push_back(kept);
        while list.len() > KEPT_BUILDS {
            list.pop_front();
        }
        while list.len() > 1 && list.iter().map(|k| k.changed.len()).sum::<usize>() > KEPT_CELLS_PER_PLAYER {
            list.pop_front();
        }
    }

    /// Takes the builds kept for an account that left (none if it has none).
    fn take_away(&mut self, account: u64) -> VecDeque<KeptBuild> {
        self.kept_away_order.retain(|&a| a != account);
        self.kept_away.remove(&account).unwrap_or_default()
    }

    /// Keeps an account's builds after it left. Two connections of one account can leave one after
    /// the other, so the builds are merged with those already kept (as a player's own list is, by
    /// `put_kept`: at most `KEPT_BUILDS`, the oldest dropped), not replaced. The accounts are
    /// bounded (`KEPT_ACCOUNTS`) and so are the cells they hold together (`KEPT_CELLS_AWAY`); the
    /// account that left longest ago goes first. The newest account is never the one dropped.
    fn keep_away(&mut self, account: u64, list: VecDeque<KeptBuild>) {
        if list.is_empty() {
            return;
        }
        let mut all = self.take_away(account);
        for k in list {
            Self::put_kept(&mut all, k);
        }
        self.kept_away.insert(account, all);
        self.kept_away_order.push_back(account);
        while self.kept_away_order.len() > 1 && (self.kept_away_order.len() > KEPT_ACCOUNTS || self.kept_away_cells() > KEPT_CELLS_AWAY) {
            let Some(old) = self.kept_away_order.pop_front() else { break };
            self.kept_away.remove(&old);
        }
    }

    /// How many cells the builds kept for accounts that left hold, in all.
    fn kept_away_cells(&self) -> usize {
        self.kept_away.values().flatten().map(|k| k.changed.len()).sum()
    }

    /// A build found these cells already holding the block it would put there, so it relies on
    /// them: they come out of every kept build (of every player, and of the accounts that left),
    /// so undoing the earlier build leaves them. A queued undo that has not reached them yet loses
    /// them as well, each counted as left, as a cell changed since is. A build with nothing left
    /// to undo is no longer kept.
    fn rely_on(&mut self, cells: &HashSet<[i32; 3]>) {
        for p in self.players.values_mut() {
            Self::forget_cells(&mut p.kept, cells);
        }
        // an account left with no build to undo is forgotten, so it does not hold a place in the order
        self.kept_away.retain(|_, list| {
            Self::forget_cells(list, cells);
            !list.is_empty()
        });
        self.kept_away_order.retain(|a| self.kept_away.contains_key(a));
        for job in self.builds.iter_mut() {
            let Some(u) = job.undo.as_mut() else { continue };
            let mut blocks = VecDeque::with_capacity(job.blocks.len());
            let mut expect = VecDeque::with_capacity(u.expect.len());
            for ((cell, old), want) in job.blocks.drain(..).zip(u.expect.drain(..)) {
                if cells.contains(&cell) {
                    u.left += 1;
                } else {
                    blocks.push_back((cell, old));
                    expect.push_back(want);
                }
            }
            job.blocks = blocks;
            u.expect = expect;
        }
    }

    fn forget_cells(list: &mut VecDeque<KeptBuild>, cells: &HashSet<[i32; 3]>) {
        for k in list.iter_mut() {
            k.changed.retain(|(c, _, _)| !cells.contains(c));
        }
        list.retain(|k| !k.changed.is_empty());
    }

    /// A player's `Unbuild`: queues the undo of one of their kept builds (`KeptBuild`), applied
    /// by `build_step` like a build. Refused as `TooFast` over their edit rate, as `Unavailable`
    /// while one of their builds or undos is still running, and as `Changed` when no such build
    /// is kept for them. The kept build is used up by its undo. A cell now in a plot the player
    /// has no part in is left as it is, as a build there would have been refused.
    fn start_unbuild(&mut self, conn: u64, id: u32, build: u32) {
        let now = self.started.elapsed().as_secs_f64();
        // an editor the owner has since removed (as far as the cache already knows; the directory
        // is not asked, so a plain revert never waits on it) may not undo their build either
        let revoked = self.players.get(&conn).and_then(|p| p.account).and_then(|a| self.role_of(a)) == Some(Role::Builder);
        let Some(p) = self.players.get_mut(&conn) else { return };
        let (account, tx) = (p.account, p.tx.clone());
        if !p.edits.take(now) {
            return self.refuse_entity(conn, &tx, id, EntityWhy::TooFast);
        }
        if revoked {
            return self.refuse_entity(conn, &tx, id, EntityWhy::NotYours);
        }
        if self.builds.iter().any(|j| j.conn == conn) {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        }
        let Some(i) = p.kept.iter().position(|k| k.build == build) else {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Changed);
        };
        let Some(kept) = p.kept.remove(i) else { return };
        let (player, name, fill) = (p.id, p.name.clone(), kept.fill);
        let mut blocks = VecDeque::with_capacity(kept.changed.len());
        let mut expect = VecDeque::with_capacity(kept.changed.len());
        let mut left = 0;
        for (cell, old, new) in kept.changed {
            if self.plots.iter().any(|pl| pl.holds(cell) && !account.is_some_and(|a| pl.builders.contains(&a))) {
                left += 1;
                continue;
            }
            blocks.push_back((cell, old));
            expect.push_back(new);
        }
        self.builds.push_back(BuildJob {
            conn,
            id,
            // an undo of a fill is answered as one (`FillDone`); an undo of a build has no node
            node: if fill { None } else { Some(EntityId(0)) },
            player,
            name,
            account,
            blocks,
            last_seq: self.seq,
            undo: Some(Undo { expect, restored: 0, left }),
            changed: Vec::new(),
            left: 0,
        });
    }

    /// A box fill (`ToServer::Fill`, protocol 14), judged by `vox_core::edit::check_fill` and queued
    /// as a build with no node, so `build_step` applies it like a build and answers `FillDone`. The
    /// rules are docs/design/editor-camera-and-volumes.md, section 3. A fill of at most one batch is
    /// applied at once, so a click is not held behind other players' big jobs. A refusal goes to
    /// its sender alone.
    fn start_fill(&mut self, conn: u64, id: u32, min: [i32; 3], max: [i32; 3], block: u16, mode: edit::FillMode) {
        let now = self.started.elapsed().as_secs_f64();
        let Some(p) = self.players.get(&conn) else { return };
        let (player, name, account, tx, at) = (p.id, p.name.clone(), p.account, p.tx.clone(), p.at);
        // who is judged, and as what: a guest is an editor only on a local `--editors-all` world
        // (judged as its local account, see `guest_account`); a signed-in account whose rights are
        // not known (the kept answer lasts EDITOR_CACHE) is asked of the directory, and the fill is
        // held until it answers, as an entity edit is (one held fill at a time)
        let (role, judged) = match account {
            None if self.cfg.editors_all => (Role::Editor, Some(guest_account(conn))),
            None => return self.refuse_entity(conn, &tx, id, EntityWhy::NotYours),
            Some(a) => match self.role_of(a) {
                Some(role) => (role, Some(a)),
                None => {
                    // one held fill at a time, checked before asking, so a flood of fills cannot become a
                    // flood of directory calls
                    let free = self.players.get(&conn).is_some_and(|p| p.pending_fill.is_none());
                    if !free {
                        return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
                    }
                    let asked = self.editors.as_ref().is_some_and(|asks| asks.try_send(Asking { conn, account: a }).is_ok());
                    if !asked {
                        return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
                    }
                    if let Some(p) = self.players.get_mut(&conn) {
                        p.pending_fill = Some((id, min, max, block, mode));
                    }
                    return;
                }
            },
        };
        let plots: Vec<PlotArea> = self.plots.iter().map(Plot::area).collect();
        let check = edit::FillCheck { role, account: judged, bounds: self.cfg.bounds, plots: &plots, palette_len: self.cfg.palette.len() };
        let (min, max, count) = match edit::check_fill(&check, min, max, block, mode) {
            Ok(ok) => ok,
            Err(why) => return self.refuse_entity(conn, &tx, id, why),
        };
        // in view: a chunk of the box that the player's interest holds. A box of at most 64 cells
        // a side covers at most 3 chunks an axis, so every chunk it covers is checked (27 at most). With no
        // view, the box's nearest cell must be in reach, as an edit's is
        let (lo, hi) = (ChunkKey::of(min).0, ChunkKey::of(max).0);
        let mut probes = Vec::new();
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    probes.push(ChunkKey([x, y, z]));
                }
            }
        }
        let seen = match self.players.get(&conn).map(|p| p.interest.as_ref()) {
            Some(Some(i)) => probes.iter().any(|k| i.in_view(*k)),
            _ => {
                let nearest = at.map(|a| [0, 1, 2].map(|i| (a[i].floor() as i32).clamp(min[i], max[i])));
                nearest.is_some_and(|c| within_reach(at, c))
            }
        };
        if !seen {
            return self.refuse_entity(conn, &tx, id, EntityWhy::TooFar);
        }
        // one job at a time, as `start_unbuild` allows: checked before the rate, so a refusal here
        // costs no tokens. Per account when signed in, so one account's many connections still
        // queue one fill (each connection has its own buckets)
        if self.builds.iter().any(|j| j.conn == conn || (account.is_some() && j.account == account)) {
            return self.refuse_entity(conn, &tx, id, EntityWhy::Unavailable);
        }
        let Some(p) = self.players.get_mut(&conn) else { return };
        if !p.edits.take(now) || !p.fill_cells.take_n(now, count as f32) {
            return self.refuse_entity(conn, &tx, id, EntityWhy::TooFast);
        }
        // the cells the mode touches, each with the block it gets (Hollow clears its inside). A
        // Replace keeps only the cells holding `from`. Cells in a plot the account does not build
        // in are left out and counted, for an editor (a builder's were all checked above).
        // reserved up front: a full box is 262,144 cells, and growing by doubling would copy it
        let mut blocks: VecDeque<([i32; 3], u16)> = VecDeque::with_capacity(count as usize);
        let mut left = 0u32;
        for (cell, shell) in edit::fill_cells(min, max, mode) {
            if let edit::FillMode::Replace { from } = mode
                && self.world.get(cell) != from
            {
                continue;
            }
            if self.plots.iter().any(|pl| pl.holds(cell) && !judged.is_some_and(|a| pl.builders.contains(&a))) {
                left += 1;
                continue;
            }
            blocks.push_back((cell, if shell { block } else { 0 }));
        }
        if blocks.is_empty() {
            if !Self::send_to(&tx, &ToClient::FillDone { id, seq: self.seq, changed: 0, left }) {
                self.leave(conn);
            }
            return;
        }
        let small = blocks.len() <= FILL_AT_ONCE;
        let job = BuildJob { conn, id, node: None, player, name, account, blocks, last_seq: self.seq, undo: None, changed: Vec::new(), left };
        if small {
            self.builds.push_front(job);
            self.build_step();
        } else {
            self.builds.push_back(job);
        }
    }

    /// The blocks a node's recipe builds, as (cell, block id), or why they can't be built: the
    /// node must be there, the world must have a palette vox-art takes, the recipe must expand
    /// (`Invalid`, or `TooBig` over the cap), and every cell must be inside the world and outside
    /// other people's plots.
    fn expand_node(&self, node: EntityId, account: Option<u64>) -> Result<Vec<([i32; 3], u16)>, EntityWhy> {
        if let Some((_, Component::BiomePaint(b))) = self.entities.map.get(&node) {
            return self.expand_regrow(b, account);
        }
        let Some((_, Component::Node(n))) = self.entities.map.get(&node) else { return Err(EntityWhy::Changed) };
        let Some((palette, ids)) = &self.build_palette else { return Err(EntityWhy::Unavailable) };
        let graph = vox_graph::entity::from_entity(node.0, n).map_err(|_| EntityWhy::Invalid)?;
        let cells = vox_graph::expand(&graph, palette).map_err(|error| match error {
            vox_graph::ExpandError::TooBig { .. } => EntityWhy::TooBig,
            vox_graph::ExpandError::Invalid(_) => EntityWhy::Invalid,
        })?;
        let mut blocks = Vec::with_capacity(cells.len());
        for (at, name) in cells {
            let block = *ids.get(&name).ok_or(EntityWhy::Invalid)?;
            if !self.cfg.bounds.contains(at) {
                return Err(EntityWhy::Outside);
            }
            if self.plots.iter().any(|pl| pl.holds(at) && !account.is_some_and(|a| pl.builders.contains(&a))) {
                return Err(EntityWhy::NotYours);
            }
            blocks.push((at, block));
        }
        Ok(blocks)
    }

    /// A painted biome's regrow, as a build's blocks (`terrain::regrow`): its natural ground's
    /// top blocks made the biome's own, an atlas tile picking them as its generation would.
    /// Refused as `Invalid` for a biome the table doesn't know, `TooBig` over
    /// `MAX_REGROW_COLUMNS`, `Unavailable` when the palette has none of its top blocks; columns in
    /// other people's plots are left as they are, as a plot's builders own its ground.
    fn expand_regrow(&self, b: &vox_core::entity::BiomePaint, account: Option<u64>) -> Result<Vec<([i32; 3], u16)>, EntityWhy> {
        let biome = vox_core::biome::table().id(&b.biome).ok_or(EntityWhy::Invalid)?;
        let (seed, offset) = match &self.cfg.tile {
            Some(t) => (t.seed, [t.at[0].saturating_mul(vox_core::terrain::TILE), t.at[1].saturating_mul(vox_core::terrain::TILE)]),
            None => (0, [0, 0]),
        };
        let cells = vox_core::terrain::regrow(&self.world, b, biome, &self.cfg.palette, seed, offset).map_err(|why| match why {
            vox_core::terrain::RegrowWhy::TooBig => EntityWhy::TooBig,
            vox_core::terrain::RegrowWhy::NoBlocks => EntityWhy::Unavailable,
        })?;
        Ok(cells.into_iter().filter(|&(at, _)| !self.plots.iter().any(|pl| pl.holds(at) && !account.is_some_and(|a| pl.builders.contains(&a)))).collect())
    }

    /// Applies the next batch of the queued build at the front, once a tick: up to
    /// `BUILD_PER_TICK` blocks, each an ordinary edit made by the builder (a new edit number, a log
    /// row, a change to the chunk for the next save). Other players' edits made meanwhile are in the
    /// same order. A chunk this batch changes by more than `BULK_CHUNK` blocks is sent whole; the
    /// rest go out as `Applied`. When the last block is in, the builder is answered with
    /// `EntityDone` (a node's build or its undo), or `FillDone` (a box fill or its undo), if they
    /// are still here. A job with blocks left goes to the back of the queue, so jobs take turns:
    /// a big fill does not hold up a small one or another player's build. A batch is at most
    /// `BUILD_PER_TICK` cells looked at, changed or not.
    ///
    /// A build keeps going when its builder leaves; when the world closes
    /// mid-build, the blocks already applied are saved like any edit and the rest are lost, so
    /// the build is left part done.
    pub(super) fn build_step(&mut self) {
        let Some(mut job) = self.builds.pop_front() else { return };
        let mut made: Vec<(u64, [i32; 3], u16)> = Vec::new();
        let mut per_chunk: HashMap<ChunkKey, usize> = HashMap::new();
        // cells that held a block and now hold another: props may have lost what they stood on
        let mut changed_cells: Vec<[i32; 3]> = Vec::new();
        // cells this build found already holding the block it would put there (see `rely_on`)
        let mut relied: HashSet<[i32; 3]> = HashSet::new();
        // cells looked at this tick, changed or skipped: a fill that changes nothing (clearing an
        // empty box) must not run all its cells in one tick either
        let mut examined = 0usize;
        while made.len() < BUILD_PER_TICK && examined < BUILD_PER_TICK {
            let Some((cell, block)) = job.blocks.pop_front() else { break };
            examined += 1;
            // an undo puts the old block back only where the cell still holds what the build put
            if let Some(u) = job.undo.as_mut()
                && u.expect.pop_front() != Some(self.world.get(cell))
            {
                u.left += 1;
                continue;
            }
            // nor does a build or its undo put a solid block where a prop has come to stand, as an
            // ordinary edit may not (Why::Blocked)
            if block != 0
                && self.props.covers_cell(cell, |id| match self.entities.map.get(&id) {
                    Some((_, Component::Prop(q))) => Some(q),
                    _ => None,
                })
            {
                match job.undo.as_mut() {
                    Some(u) => u.left += 1,
                    None => job.left += 1,
                }
                continue;
            }
            // a block already there is no change, as an ordinary edit refuses it
            let old = match self.world.edit(cell, block) {
                Ok(old) => old,
                Err(why) => {
                    if why == Why::NoChange && job.undo.is_none() {
                        relied.insert(cell);
                    }
                    continue;
                }
            };
            self.flora.invalidate_column(cell[0], cell[2]);
            match job.undo.as_mut() {
                Some(u) => u.restored += 1,
                None => job.changed.push((cell, old, block)),
            }
            if old != 0 {
                changed_cells.push(cell);
            }
            self.seq += 1;
            self.log.push((self.seq, now_unix(), job.name.clone(), job.account, cell, old, block));
            self.reactions.wake(cell);
            let key = ChunkKey::of(cell);
            self.dirty.insert(key);
            let now_secs = self.started.elapsed().as_secs_f64();
            self.far.edit(cell, |c| self.world.get(c), &self.cfg.far_classes, now_secs);
            self.snap_changed.insert(vox_format::zone_of(key));
            *per_chunk.entry(key).or_default() += 1;
            made.push((self.seq, cell, block));
        }
        if !relied.is_empty() {
            self.rely_on(&relied);
        }
        if let Some(&(seq, _, _)) = made.last() {
            job.last_seq = seq;
        }
        let bulk: HashSet<ChunkKey> = per_chunk.iter().filter(|(_, n)| **n > BULK_CHUNK).map(|(k, _)| *k).collect();
        let applied: Vec<Applied> = made
            .iter()
            .filter(|(_, cell, _)| !bulk.contains(&ChunkKey::of(*cell)))
            // Id 0 is never a client's edit number (the client's `fresh_id` never returns 0), so a builder's
            // predicted edits, which the client drops by matching id, are not dropped by a build.
            .map(|&(seq, cell, block)| Applied { seq, player: job.player, id: 0, cell, block })
            .collect();
        if !applied.is_empty() {
            self.broadcast_edits(applied);
        }
        let mut whole: Vec<ChunkKey> = bulk.into_iter().collect();
        whole.sort();
        for key in whole {
            self.broadcast_chunk(key);
        }
        // after the blocks, so everyone sees the support go and then the prop
        if !changed_cells.is_empty() {
            self.drop_unsupported(&job.name, job.account, changed_cells);
        }
        if job.blocks.is_empty() {
            // counts are taken before `changed` may move into the kept build below
            let sat = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
            let (changed, left) = match &job.undo {
                Some(u) => (sat(u.restored), sat(u.left)),
                None => (sat(job.changed.len()), job.left),
            };
            let fill = job.node.is_none();
            // a build that changed nothing has nothing to undo, and would take a kept slot
            if job.undo.is_none() && !job.changed.is_empty() {
                let kept = KeptBuild { build: job.id, changed: std::mem::take(&mut job.changed), fill };
                self.keep_build(job.conn, job.account, kept);
            }
            if let Some(tx) = self.players.get(&job.conn).map(|p| p.tx.clone()) {
                let sent = match job.node {
                    Some(entity) => {
                        let done = ToClient::EntityDone { id: job.id, entity, seq: job.last_seq };
                        let mut sent = Self::send_to(&tx, &done);
                        if let Some(u) = &job.undo {
                            let text = format!("Undid the build: {} blocks back; {} changed since were left", u.restored, u.left);
                            sent = sent && Self::send_to(&tx, &ToClient::Notice { text });
                        }
                        sent
                    }
                    None => {
                        let done = ToClient::FillDone { id: job.id, seq: job.last_seq, changed, left };
                        Self::send_to(&tx, &done)
                    }
                };
                if !sent {
                    self.leave(job.conn);
                }
            }
        } else {
            // to the back, not the front: each job takes one batch per turn, so a big fill does not
            // hold up the others (a one-block fill waits at most one batch per other running job)
            self.builds.push_back(job);
        }
    }

    /// The streamed view of `conn`, if it has sent one (`ToServer::View`). Entity edits are
    /// judged by it: a body that stands still (the editor's camera) reaches what it streams.
    fn view_of(&self, conn: u64) -> Option<&Interest> {
        self.players.get(&conn).and_then(|p| p.interest.as_ref())
    }

    /// The rules for an edit, in order: staleness, then `vox_core::edit`'s checks (rights,
    /// destinations, place, caps), then the world's own: the old place is in reach too (so a
    /// far entity cannot be dragged), and at most one Objective and one Settings. Reach is the
    /// player's streamed view when they have one, else 8 m from their eyes.
    pub(super) fn judge(&self, edit: &Edit, role: Role, account: Option<u64>, at: Option<[f32; 3]>, view: Option<&Interest>) -> Result<(), EntityWhy> {
        let plots: Vec<PlotArea> = self.plots.iter().map(Plot::area).collect();
        let ground = |c: [i32; 3]| self.world.get(c) != 0;
        let spawns = self.entities.map.values().filter(|(_, c)| matches!(c, Component::Spawn(_))).count();
        // in reach: a chunk of the player's view when they stream one (as a fill is checked), else
        // 8 m from their eyes
        let eight_m = edit::reach_from(at);
        let reach = |c: [i32; 3]| match view {
            Some(i) => i.in_view(ChunkKey::of(c)),
            None => eight_m(c),
        };
        match edit {
            Edit::Put { entity, expect, component } => {
                // the values first: the zone and plot helpers below read the component's position
                component.validate()?;
                // the packs are fixed until the world's next open (signed-packs.md section 6): a
                // Settings Put that names other packs is refused, whoever sends it. Refused as the
                // level's own settings are ("that's not yours"): packs are changed in the level file.
                if let Component::Settings(s) = component {
                    let new: serde_json::Value = serde_json::from_str(&s.json).unwrap_or_default();
                    if crate::signed_packs::packs_changed(&self.opened_settings, &new) {
                        return Err(EntityWhy::NotYours);
                    }
                }
                let old = match entity {
                    None => None,
                    Some(id) => Some(self.held(*id, *expect)?),
                };
                let zone = entities::zone_key(component);
                let (known_prop, footprint_free, prop_cells, prop_supported) = self.prop_rules(*entity);
                let props_in_plot = match component {
                    Component::Prop(p) => props_in_plot(&plots, &self.props, &self.entities, prop_cell(p.at)),
                    _ => 0,
                };
                let ctx = Ctx {
                    role,
                    account,
                    at,
                    bounds: self.cfg.bounds,
                    plots: &plots,
                    props_in_plot,
                    prop_footprint_free: &footprint_free,
                    prop_cells: &prop_cells,
                    known_prop: &known_prop,
                    prop_supported: &prop_supported,
                    zone_entities: self.entities.zone_count(zone),
                    moves_zone: old.is_some_and(|o| entities::zone_key(o) != zone),
                    plot_portals: plot_portals_at(&plots, component, &self.entities),
                    spawns,
                    ground: &ground,
                    reach: &reach,
                };
                edit::check_put(&ctx, old, component)?;
                // a tile's Settings may close its edges (see over_edge), but may name only the
                // ways this tile has; bad JSON is already refused by `validate` above
                if let Component::Settings(s) = component
                    && let Some(tile) = &self.cfg.tile
                    && let Ok(v) = serde_json::from_str::<serde_json::Value>(&s.json)
                    && let Some(field) = v.get("atlas").and_then(|a| a.get("edges"))
                {
                    // anything but a list would read as "says nothing" in over_edge, so every
                    // edge would quietly open: refuse it instead
                    let Some(edges) = field.as_array() else { return Err(EntityWhy::Invalid) };
                    let allowed: Vec<&str> = tile.edges();
                    let mut seen: Vec<&str> = Vec::new();
                    for e in edges {
                        match e.as_str() {
                            Some(n) if allowed.contains(&n) && !seen.contains(&n) => seen.push(n),
                            _ => return Err(EntityWhy::Invalid),
                        }
                    }
                }
                if let Some(from) = old.and_then(entities::position)
                    && !reach(cell_of(from))
                {
                    return Err(EntityWhy::TooFar);
                }
                if is_objective_or_settings(component) {
                    let kind = std::mem::discriminant(component);
                    if self.entities.map.iter().any(|(&other, (_, c))| Some(other) != *entity && std::mem::discriminant(c) == kind) {
                        return Err(EntityWhy::TooMany);
                    }
                }
                Ok(())
            }
            Edit::Build { node } => {
                // advanced rights only, as every advanced edit; the node must be in reach (as a
                // Put of it would be), and a world starts one build per BUILD_EVERY
                if role != Role::Editor {
                    return Err(EntityWhy::NotYours);
                }
                match self.entities.map.get(node) {
                    None => return Err(EntityWhy::Changed),
                    Some((_, Component::Node(n))) if reach(n.at) => {}
                    Some((_, Component::Node(_))) => return Err(EntityWhy::TooFar),
                    // building a painted biome regrows the natural ground under it
                    // (`terrain::regrow`); its middle is measured at the editor's height, as
                    // placing it was (`edit::paint_cell`)
                    Some((_, Component::BiomePaint(b))) => {
                        let m = b.middle();
                        let y = at.map_or(0, |a| a[1].floor() as i32);
                        if !reach([m[0].floor() as i32, y, m[1].floor() as i32]) {
                            return Err(EntityWhy::TooFar);
                        }
                    }
                    Some(_) => return Err(EntityWhy::Invalid),
                }
                if self.last_build.is_some_and(|t| t.elapsed() < BUILD_EVERY) {
                    return Err(EntityWhy::TooFast);
                }
                Ok(())
            }
            Edit::Remove { entity, expect } => {
                let old = self.held(*entity, *expect)?;
                let (known_prop, footprint_free, prop_cells, prop_supported) = self.prop_rules(Some(*entity));
                let ctx = Ctx {
                    role,
                    account,
                    at,
                    bounds: self.cfg.bounds,
                    plots: &plots,
                    props_in_plot: 0,
                    prop_footprint_free: &footprint_free,
                    prop_cells: &prop_cells,
                    known_prop: &known_prop,
                    prop_supported: &prop_supported,
                    zone_entities: 0,
                    moves_zone: false,
                    plot_portals: 0,
                    spawns,
                    ground: &ground,
                    reach: &reach,
                };
                edit::check_remove(&ctx, old)
            }
        }
    }

    pub(super) fn message(&mut self, conn: u64, msg: ToServer) {
        let now = self.started.elapsed().as_secs_f64();
        let Some(p) = self.players.get_mut(&conn) else { return };
        // a block that held something and was changed: who changed it, and where (props that
        // stood on it are dealt with once the player is no longer borrowed)
        let mut broke: Option<(String, Option<u64>, [i32; 3])> = None;
        // a fire block placed: the blocks round it are lit once the edit is made (`ignite_around`)
        let mut lit_by: Option<([i32; 3], Option<u64>)> = None;
        match msg {
            ToServer::Hello { .. } | ToServer::Watch { .. } => {}
            ToServer::Use { id, cell } => {
                // a use takes the same rate budget as an edit
                let took = p.bucket.take(now);
                let (account, at) = (p.account, p.at);
                let done = if took { self.use_block(account, at, cell) } else { Err(Why::TooFast) };
                match done {
                    Err(why) => {
                        let sent = match self.players.get(&conn) {
                            Some(p) => Self::send_to(&p.tx, &ToClient::Refused { id: u32::from(id), why }),
                            None => true,
                        };
                        if !sent {
                            self.leave(conn);
                        }
                    }
                    Ok(applied) if !applied.is_empty() => self.broadcast_edits(applied),
                    Ok(_) => {}
                }
            }
            ToServer::Put { id, entity, expect, component } => {
                self.entity_edit(conn, id, Edit::Put { entity, expect, component });
            }
            ToServer::Remove { id, entity, expect } => {
                self.entity_edit(conn, id, Edit::Remove { entity, expect });
            }
            ToServer::Build { id, node } => self.entity_edit(conn, id, Edit::Build { node }),
            ToServer::Unbuild { id, build } => self.start_unbuild(conn, id, build),
            // a box fill (protocol 14): judged and queued by `start_fill`
            ToServer::Fill { id, min, max, block, mode } => self.start_fill(conn, id, min, max, block, mode),
            // where they are and how far they see: what comes into view is queued, nearest first;
            // a player who starts streaming only now is sent what's in view again
            ToServer::View(v) => {
                let (limits, bounds) = (self.limits(), self.cfg.bounds);
                let Some(p) = self.players.get_mut(&conn) else { return };
                let changed = match p.interest.as_mut() {
                    Some(i) => i.set_view(v, limits, bounds),
                    None => {
                        p.interest = Some(Interest::new(v, limits, bounds));
                        true
                    }
                };
                // the far tiles follow the same view
                match p.far.as_mut() {
                    Some(f) => {
                        f.set_view(v, limits, bounds);
                    }
                    None => p.far = Some(FarInterest::new(v, limits, bounds)),
                }
                // the same view again: nothing new to queue
                if changed && let Some(i) = p.interest.as_mut() {
                    i.queue(self.world.chunk_keys());
                }
            }
            ToServer::Through { portal, side, motion } => {
                if !p.bucket.take(now) {
                    return;
                }
                // how they say they move, held to what a player can do here
                let motion = motion.sane(self.cfg.block_size);
                if let Some(edge) = portal.strip_prefix("edge:") {
                    return self.over_edge(conn, edge, motion);
                }
                let (at, account, tx) = (p.at, p.account, p.tx.clone());
                // the doorway is a portal entity by name. A doorway within this world (no url)
                // is not a trip; a world or pair doorway is resolved by the directory (phase 2),
                // so it is not a trip here either. `travel` says which is which.
                let door = self.entities.map.values().find_map(|(_, c)| match c {
                    Component::Portal(p) if p.name == portal => self
                        .travel_of(p)
                        .filter(|(url, _)| url.is_some())
                        .map(|(url, arrive)| Door::from_portal(p, url, arrive)),
                    _ => None,
                });
                let Some((door, at)) = door.zip(at) else { return };
                // they must be in the doorway (or as good as: a pose or two behind), unless this
                // world takes positions on trust
                let side = if side < 0 { -1.0 } else { 1.0 };
                if !self.cfg.trust_moves && !(door.within(at) && door.side_of(at).abs() <= THROUGH_SLACK) {
                    return;
                }
                let arrive = door.carry(at, side);
                let frame = door.frame(side);
                let url = door.url.clone().unwrap_or_default();
                // what the doorway shows decides whether it lets them through now (decision 4)
                let dest = self.entities.map.values().find_map(|(_, c)| match c {
                    Component::Portal(p) if p.name == portal => Some(self.door_dest(p)),
                    _ => None,
                });
                let who = self.who(account);
                let state = dest.as_ref().map_or(DoorState::Unknown, |d| doors::state(d, who, self.cfg.directory.is_some(), self.cfg.ways.as_deref()));
                match (state, dest) {
                    (DoorState::Waking, Some(doors::Dest::World(name))) => {
                        let text = state.line(&door.name).unwrap_or_default();
                        let _ = Self::send_to(&tx, &ToClient::Notice { text });
                        self.held.retain(|h| h.conn != conn);
                        self.held.push(Held { conn, name, door: door.name.clone(), sill: door.at, reach: HOLD_NEAR.max(door.size[0] * 0.5 + vox_core::in_blocks(1.0)), url, arrive, motion: motion.through(&frame), frame, since: Instant::now() });
                    }
                    (s, _) if !s.lets_through() => {
                        let text = s.line(&door.name).unwrap_or_default();
                        let _ = Self::send_to(&tx, &ToClient::Notice { text });
                        // and the state itself, so the client stops waiting for an answer
                        self.tell_door(conn, &door.name, s);
                    }
                    _ => self.send_on(conn, account, &tx, url, arrive, motion.through(&frame), frame),
                }
            }
            ToServer::Climate(c) => {
                // no air here to change
                let Some(w) = &mut self.weather else { return };
                if !p.bucket.take(now) {
                    return;
                }
                let c = Climate { ground: w.climate.ground, ..c.sane() };
                eprintln!("{} changed the weather", p.name);
                w.climate = c;
                if let Ok(j) = serde_json::to_string(&c) {
                    let _ = self.db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('climate', ?1)", [j]);
                }
                self.send_weather();
            }
            ToServer::Pose { at, blob } => {
                // where they say they are must be somewhere they could have got to
                let b = self.cfg.bounds;
                let inside = at.iter().all(|v| v.is_finite())
                    && (at[0] as i32) > b.lo[0] - 64
                    && (at[0] as i32) < b.hi[0] + 64
                    && (at[2] as i32) > b.lo[2] - 64
                    && (at[2] as i32) < b.hi[2] + 64
                    && (at[1] as i32) > b.lo[1] - 64
                    && (at[1] as i32) < b.hi[1] + 128;
                let checked = if !inside {
                    Err(p.moves.last().unwrap_or(self.spawn))
                } else if self.cfg.trust_moves {
                    Ok(())
                } else {
                    p.moves.check(at, now, self.cfg.block_size, self.spawn)
                };
                match checked {
                    Ok(()) => {
                        p.at = Some(at);
                        let m = ToClient::Pose { player: p.id, blob };
                        self.broadcast(&m, Some(conn));
                        if !self.reached && self.objective.as_ref().is_some_and(|o| o.holds(at)) {
                            self.reach();
                        }
                    }
                    Err(back) => {
                        // not shown to anyone; they're told to go back
                        if now - p.corrected_at >= 0.5 {
                            p.corrected_at = now;
                            let tx = p.tx.clone();
                            let _ = Self::send_to(&tx, &ToClient::Correct { at: back });
                        }
                    }
                }
            }
            ToServer::Voice(packet) => {
                // only joined players get here (watchers are not in `players`); the shape and
                // the rate are checked before anything else is looked at
                if !p.voice.take(now) || !packet.valid() {
                    return;
                }
                let Some(at) = p.at else { return };
                let sender = VoiceWho { id: p.id, at, account: p.account };
                let others: Vec<VoiceWho> = self
                    .players
                    .iter()
                    .filter(|(c, _)| **c != conn)
                    .map(|(_, o)| VoiceWho { id: o.id, at: o.at.unwrap_or([f32::NAN; 3]), account: o.account })
                    .collect();
                let audience: HashSet<u32> = voice_audience(&sender, &others, self.cfg.voice_radius, &self.party_of, packet.channel).into_iter().collect();
                if audience.is_empty() {
                    return;
                }
                // relayed as they are: never kept, never logged. Encoded once; each recipient
                // gets a cheap clone of the same frame.
                let frame = Message::Binary(wire::encode(&ToClient::Voice { player: sender.id, packet }).into());
                for (c, o) in &self.players {
                    // a full queue drops the packet; speech is never worth waiting for
                    if *c != conn && audience.contains(&o.id) {
                        let _ = o.tx.try_send(frame.clone());
                    }
                }
            }
            ToServer::Edit { id, cell, block } => {
                let checked = if !p.bucket.take(now) {
                    Err(Why::TooFast)
                } else {
                    // the world's own checks first (bounds, palette), then reach, then plots
                    let account = p.account;
                    let claimed = self.plots.iter().any(|pl| pl.holds(cell) && !account.is_some_and(|a| pl.builders.contains(&a)));
                    self.world.check(cell, block).and_then(|_| {
                        // a solid block may not go where a colliding prop stands (breaking one is
                        // not refused here: a prop that loses its support is removed after it,
                        // see `drop_unsupported`)
                        let in_prop = block != 0
                            && self.props.covers_cell(cell, |id| match self.entities.map.get(&id) {
                                Some((_, Component::Prop(q))) => Some(q),
                                _ => None,
                            });
                        if !within_reach(p.at, cell) {
                            Err(Why::TooFar)
                        } else if claimed {
                            Err(Why::Claimed)
                        } else if in_prop {
                            Err(Why::Blocked)
                        } else {
                            self.world.edit(cell, block)
                        }
                    })
                };
                match checked {
                    Err(why) => {
                        if !Self::send_to(&p.tx, &ToClient::Refused { id, why }) {
                            self.leave(conn);
                        }
                    }
                    Ok(old) => {
                        self.flora.invalidate_column(cell[0], cell[2]);
                        if let Some(a) = p.account {
                            self.net.count(a, old, block);
                        }
                        self.seq += 1;
                        let a = Applied { seq: self.seq, player: p.id, id, cell, block };
                        self.log.push((self.seq, now_unix(), p.name.clone(), p.account, cell, old, block));
                        self.reactions.wake(cell);
                        self.dirty.insert(ChunkKey::of(cell));
                        let now_secs = self.started.elapsed().as_secs_f64();
                        self.far.edit(cell, |c| self.world.get(c), &self.cfg.far_classes, now_secs);
                        self.snap_changed.insert(vox_format::zone_of(ChunkKey::of(cell)));
                        if old != 0 {
                            broke = Some((p.name.clone(), p.account, cell));
                        }
                        if block != 0 && block == self.rules.fire_block && self.cfg.fire {
                            lit_by = Some((cell, p.account));
                        }
                        self.broadcast_edits(vec![a]);
                    }
                }
            }
        }
        if let Some((by, account, cell)) = broke {
            self.drop_unsupported(&by, account, vec![cell]);
        }
        if let Some((cell, account)) = lit_by {
            self.ignite_around(cell, account);
        }
    }
}

/// The solver's view of a world: each block, its wetness and its charge, as the states hold them.
struct CircuitView<'a> {
    world: &'a vox_core::world::World,
}

impl circuit::Grid for CircuitView<'_> {
    fn block(&self, c: [i32; 3]) -> u16 {
        self.world.get(c)
    }
    fn wet(&self, c: [i32; 3]) -> u16 {
        self.world.state(c, Kind::Wet)
    }
    fn charged(&self, c: [i32; 3]) -> u16 {
        self.world.state(c, Kind::Charged)
    }
}

/// What one scan of the world finds for the circuit tick (`circuit_parts`), every list in cell order.
struct CircuitScan {
    sources: Vec<[i32; 3]>,
    sinks: Vec<[i32; 3]>,
    /// plate cells: (cell, whether it is pressed, the id of its other state)
    plates: Vec<([i32; 3], bool, u16)>,
    /// pressed button cells: (cell, the id of its released state)
    buttons: Vec<([i32; 3], u16)>,
    sensors: Vec<[i32; 3]>,
}

/// The circuit's rules for a world, read from `cfg.circuits_json` against the palette, and the
/// palette ids the tick scans for (every part but conductors, which nothing lists). A
/// file that does not read is logged and the world runs with no parts, so a bad file cannot stop
/// it. `data/blocks.json` names no conducting blocks, so none is passed.
fn circuit_rules_for(cfg: &Config) -> (circuit::Rules, Vec<u16>) {
    const EMPTY: &str = r#"{"version": 1, "conducts_tag": "conducts", "parts": []}"#;
    let text = cfg.circuits_json.as_deref().unwrap_or(EMPTY);
    let rules = circuit::Rules::from_json(text, &cfg.palette, &[]).unwrap_or_else(|why| {
        eprintln!("{}: circuits: {why}; the world runs with no circuit parts", cfg.name);
        circuit::Rules::from_json(EMPTY, &[], &[]).expect("the empty circuits file reads")
    });
    let scan = (1..=cfg.palette.len())
        .filter_map(|i| u16::try_from(i).ok())
        .filter(|&id| rules.part(id).is_some_and(|p| !matches!(p.kind, circuit::PartKind::Conductor)))
        .collect();
    (rules, scan)
}

/// The body of a directory `Make` call for a new portal: where, which way, how big, and where it
/// leads (a world by id, or a pair's key). Other destinations never reach here: the rules refuse
/// them for a builder first.
fn make_body(p: &Portal) -> serde_json::Value {
    let mut body = serde_json::json!({ "at": p.at, "axis": axis_name(p.axis), "size": p.size, "yaw": p.yaw });
    match &p.to {
        Dest::World { world } => body["to"] = serde_json::json!(world),
        Dest::Pair { key } => body["pair"] = serde_json::json!(key),
        _ => {}
    }
    body
}

/// The directory call a keyed portal's edit needs, after the rules have passed it: `Update`
/// when its place, axis, size or yaw changed (and `moved` is not yet done), else `Link` when its
/// destination changed, else None. `current` is the world the portal leads to now (its rules
/// row's `to`). A pair is `Link` to its other end. A world is the portal's own world: from a
/// pair it is `Link` with no pair, and otherwise no call. Any other world is `Unavailable` (make
/// a new portal for it).
fn keyed_call(old: &Portal, new: &Portal, moved: bool, current: Option<&str>) -> Result<Option<(PortalCall, serde_json::Value)>, EntityWhy> {
    let key = old.key.unwrap_or_default();
    let changed = old.at != new.at || old.axis != new.axis || old.size != new.size || old.yaw != new.yaw;
    if changed && !moved {
        let body = serde_json::json!({ "key": key, "at": new.at, "axis": axis_name(new.axis), "size": new.size, "yaw": new.yaw });
        return Ok(Some((PortalCall::Update, body)));
    }
    if old.to == new.to {
        return Ok(None);
    }
    let was_paired = matches!(old.to, Dest::Pair { .. });
    match &new.to {
        Dest::Pair { key: other } => Ok(Some((PortalCall::Link, serde_json::json!({ "key": key, "pair": other })))),
        Dest::World { world } if current == Some(world.as_str()) => {
            if was_paired { Ok(Some((PortalCall::Link, serde_json::json!({ "key": key, "pair": null })))) } else { Ok(None) }
        }
        _ => Err(EntityWhy::Unavailable),
    }
}

/// The account a guest's edits are judged as on a local `--editors-all` world (no directory).
/// A directory's accounts are small numbers counted up from one, so `u64::MAX - conn` never
/// matches a real one; the world only uses it to judge the edit and never sends it anywhere.
fn guest_account(conn: u64) -> u64 {
    u64::MAX - conn
}

/// A new prop is owned by the account placing it (`judged`), whatever owner the client named.
/// An edit of an existing prop keeps the owner that prop has (`kept`), so nobody hands a prop
/// over or takes one; `vox_core::edit` still checks the owner is unchanged.
fn stamp_prop_owner(mut edit: Edit, judged: Option<u64>, kept: Option<Option<u64>>) -> Edit {
    match (&mut edit, judged, kept) {
        (Edit::Put { entity: None, component: Component::Prop(p), .. }, Some(account), _) => p.owner = Some(account),
        (Edit::Put { entity: Some(_), component: Component::Prop(p), .. }, _, Some(owner)) => p.owner = owner,
        _ => {}
    }
    edit
}

/// The name the directory's wire form gives an axis.
fn axis_name(a: Axis) -> &'static str {
    match a {
        Axis::X => "x",
        Axis::Z => "z",
    }
}

/// What a refused directory call says to the player: not enough Authority (the directory's 402)
/// is `CantAfford`, a portal not theirs or gone (403, 404) is `NotYours`, a request whose portal
/// was refunded (409, for a repeat of a `Make`) is `Changed`: the directory will not make it again,
/// so the player must not retry it. Anything else is `Unavailable`.
fn portal_refusal(call: PortalCall, status: u16) -> EntityWhy {
    match status {
        402 if call == PortalCall::Make => EntityWhy::CantAfford,
        409 if call == PortalCall::Make => EntityWhy::Changed,
        403 | 404 => EntityWhy::NotYours,
        _ => EntityWhy::Unavailable,
    }
}

/// The directory's request id for a portal this world asks it to make: 32 hex characters
/// from the world's name, the account, the edit id and the request's body (the canonical JSON of
/// the `Make`, whose object keys serde_json sorts). Hashed because the directory accepts at most
/// 64 characters of `[A-Za-z0-9._:-]` and a world's name can be long or hold other characters;
/// two 64-bit FNV-1a hashes with different offsets make a collision between two requests
/// practically impossible (and the directory also checks the world and account of a repeat).
/// The body is in it because the directory answers a repeat with the first portal, whatever the
/// repeat asks: the same id with another place is another purchase, so it needs its own id. The
/// connection is not in it: a retry after a reconnect resends the same body, so it is the same
/// request.
fn idem_key(world: &str, account: u64, id: u32, body: &serde_json::Value) -> String {
    let text = format!("{world}\u{0}{account}\u{0}{id}\u{0}{body}");
    let fnv = |offset: u64| text.bytes().fold(offset, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{:016x}{:016x}", fnv(0xcbf2_9ce4_8422_2325), fnv(0x6c62_272e_07bb_0142))
}

#[cfg(test)]
mod idem_tests {
    use super::idem_key;
    use serde_json::json;

    /// A `Make` body (as `make_body` builds it) with its place set to `x`.
    fn body(x: f64) -> serde_json::Value {
        json!({ "at": [x, 0.0, 2.5], "axis": "x", "size": [1.0, 2.0], "yaw": 0, "to": "yard" })
    }

    #[test]
    fn idem_key_is_stable_for_one_purchase() {
        // the same world, account, id and body give the same request id, whichever connection sends it
        assert_eq!(idem_key("yard", 8, 3, &body(1.5)), idem_key("yard", 8, 3, &body(1.5)));
        let key = idem_key("yard", 8, 3, &body(1.5));
        assert_eq!(key.len(), 32);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn idem_key_is_the_same_whatever_order_the_body_was_built_in() {
        // serde_json keeps object keys sorted (no preserve_order), so the body's text is canonical
        let a = json!({ "at": 1, "yaw": 2 });
        let b = json!({ "yaw": 2, "at": 1 });
        assert_eq!(idem_key("yard", 8, 3, &a), idem_key("yard", 8, 3, &b));
    }

    #[test]
    fn idem_key_differs_by_id_account_world_and_body() {
        let base = idem_key("yard", 8, 3, &body(1.5));
        assert_ne!(base, idem_key("yard", 8, 4, &body(1.5)));
        assert_ne!(base, idem_key("yard", 9, 3, &body(1.5)));
        assert_ne!(base, idem_key("void", 8, 3, &body(1.5)));
        // the same edit id with another place is another request, not the first portal again
        assert_ne!(base, idem_key("yard", 8, 3, &body(2.5)));
    }
}

#[cfg(test)]
mod kept_tests {
    //! The builds kept for accounts that left: merged when a second connection of the account
    //! leaves, capped per player, and forgotten once no build of theirs is left to undo. Only the
    //! lists are checked here, without a socket.

    use super::*;

    fn open(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-kept-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let mut c = Config::new(p.to_str().unwrap(), vec!["grass".into()]);
        c.name = "unit".into();
        WorldState::open(c).unwrap()
    }

    /// A finished build that changed one cell at each `x` of `xs` (on the floor, at z 0).
    fn build(n: u32, xs: std::ops::Range<i32>) -> KeptBuild {
        KeptBuild { build: n, changed: xs.map(|x| ([x, 0, 0], 0u16, 1u16)).collect(), fill: false }
    }

    /// The build numbers kept for an account, oldest first.
    fn ids(w: &WorldState, account: u64) -> Vec<u32> {
        w.kept_away.get(&account).map(|l| l.iter().map(|k| k.build).collect()).unwrap_or_default()
    }

    #[test]
    fn kept_away_a_second_connection_of_an_account_adds_to_its_builds() {
        let mut w = open("merge");
        w.keep_away(5, VecDeque::from([build(1, 0..2)]));
        w.keep_away(5, VecDeque::from([build(2, 10..12)]));
        assert_eq!(ids(&w, 5), vec![1, 2], "the first connection's build is not replaced");
        assert_eq!(w.kept_away_order.iter().filter(|&&a| a == 5).count(), 1, "the account is listed once");
    }

    #[test]
    fn kept_away_a_merge_keeps_the_per_player_cap() {
        let mut w = open("cap");
        w.keep_away(5, (1..=5).map(|n| build(n, 0..1)).collect());
        w.keep_away(5, (6..=10).map(|n| build(n, 0..1)).collect());
        // at most KEPT_BUILDS of them, the oldest dropped first
        assert_eq!(ids(&w, 5), (3..=10).collect::<Vec<_>>());
        assert_eq!(ids(&w, 5).len(), KEPT_BUILDS);
    }

    #[test]
    fn kept_away_an_empty_list_keeps_what_is_kept() {
        let mut w = open("empty-merge");
        w.keep_away(5, VecDeque::from([build(1, 0..2)]));
        w.keep_away(5, VecDeque::new());
        assert_eq!(ids(&w, 5), vec![1]);
    }

    #[test]
    fn kept_away_an_account_with_no_build_left_to_undo_is_forgotten() {
        let mut w = open("emptied");
        w.keep_away(5, VecDeque::from([build(1, 0..2)]));
        w.keep_away(6, VecDeque::from([build(2, 10..12)]));
        // another build relies on account 5's two cells: its only build has nothing left to undo
        w.rely_on(&HashSet::from([[0, 0, 0], [1, 0, 0]]));
        assert!(!w.kept_away.contains_key(&5), "the emptied list is removed");
        assert_eq!(w.kept_away_order.iter().copied().collect::<Vec<_>>(), vec![6], "and leaves the order");
        assert_eq!(ids(&w, 6), vec![2], "the other account keeps its build");
    }
}

#[cfg(test)]
mod build_queue_tests {
    //! The build queue: node builds and box fills share it and take turns a batch at a time. A
    //! node's build is answered with `EntityDone`, a fill with `FillDone`, and a finished build is
    //! kept for its undo within `KEPT_CELLS_PER_PLAYER`. No socket: jobs are queued directly and
    //! `build_step` is run by hand, as the tick runs it.

    use super::*;

    fn open(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-build-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let mut c = Config::new(p.to_str().unwrap(), vec!["grass".into(), "stone".into()]);
        c.name = "unit".into();
        WorldState::open(c).unwrap()
    }

    /// A signed-in player joins on `conn`. The receiver must live as long as the test: a player
    /// whose channel is closed is removed.
    fn join(s: &mut WorldState, conn: u64, account: u64) -> mpsc::Receiver<Message> {
        let (tx, rx) = mpsc::channel(16_384);
        s.join(conn, tx, PROTOCOL, format!("P{conn}"), vec![], Some(account), Some([0.5, 3.0, 0.5]), None);
        rx
    }

    /// A job of `cells` set to `block`, made by `conn`'s player.
    fn job(s: &WorldState, conn: u64, id: u32, node: Option<EntityId>, cells: Vec<[i32; 3]>, block: u16) -> BuildJob {
        BuildJob {
            conn,
            id,
            node,
            player: s.players[&conn].id,
            name: s.players[&conn].name.clone(),
            account: s.players[&conn].account,
            blocks: cells.into_iter().map(|c| (c, block)).collect(),
            last_seq: s.seq,
            undo: None,
            changed: Vec::new(),
            left: 0,
        }
    }

    /// `n` cells in rows of 128 along x, at z 100 (apart from `cells_b`).
    fn cells_a(n: usize) -> Vec<[i32; 3]> {
        (0..n).map(|i| [(i % 128) as i32, (i / 128) as i32 + 1, 100]).collect()
    }

    /// `n` cells in a row along x, at z 200.
    fn cells_b(n: usize) -> Vec<[i32; 3]> {
        (0..n).map(|i| [i as i32, 1, 200]).collect()
    }

    /// Everything waiting in a player's channel, decoded.
    fn drain(rx: &mut mpsc::Receiver<Message>) -> Vec<ToClient> {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m {
                out.push(wire::decode(&b).unwrap());
            }
        }
        out
    }

    /// A kept build of `cells` cells (a fill, or not).
    fn kept(n: u32, cells: usize, fill: bool) -> KeptBuild {
        KeptBuild { build: n, changed: (0..cells).map(|i| ([i as i32, 0, 0], 0u16, 1u16)).collect(), fill }
    }

    #[test]
    fn build_jobs_take_turns_a_batch_at_a_time() {
        let mut s = open("turns");
        let mut rx_a = join(&mut s, 1, 7);
        let mut rx_b = join(&mut s, 2, 8);
        // A needs three batches; B, queued second, needs one
        s.builds.push_back(job(&s, 1, 11, None, cells_a(2 * BUILD_PER_TICK + 10), 1));
        s.builds.push_back(job(&s, 2, 12, None, cells_b(5), 1));

        s.build_step();
        assert_eq!(s.builds.front().map(|j| j.id), Some(12), "after A's first batch, B is next in turn");
        s.build_step();
        let b_done = drain(&mut rx_b);
        assert!(b_done.iter().any(|m| matches!(m, ToClient::FillDone { id: 12, changed: 5, left: 0, .. })), "B finishes before A");
        assert_eq!(s.builds.len(), 1);
        assert_eq!(s.builds[0].id, 11);
        assert_eq!(s.builds[0].blocks.len(), BUILD_PER_TICK + 10, "A has its last batch left");
        assert!(!drain(&mut rx_a).iter().any(|m| matches!(m, ToClient::FillDone { .. })), "A is not answered yet");

        while !s.builds.is_empty() {
            s.build_step();
        }
        let a_done = drain(&mut rx_a);
        assert!(a_done.iter().any(|m| matches!(m, ToClient::FillDone { id: 11, changed: 8202, left: 0, .. })));
    }

    #[test]
    fn a_node_build_is_answered_with_entity_done_and_kept() {
        let mut s = open("node");
        let mut rx = join(&mut s, 1, 7);
        s.builds.push_back(job(&s, 1, 21, Some(EntityId(9)), cells_b(3), 1));
        s.build_step();
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::EntityDone { id: 21, entity: EntityId(9), .. })));
        assert!(!got.iter().any(|m| matches!(m, ToClient::FillDone { .. })));
        assert!(s.builds.is_empty());
        let kept = &s.players[&1].kept;
        assert_eq!(kept.len(), 1);
        assert!(!kept[0].fill, "a node's build is not kept as a fill");
    }

    #[test]
    fn a_fill_is_answered_with_fill_done_and_its_counts() {
        let mut s = open("fill");
        let mut rx = join(&mut s, 1, 7);
        let mut j = job(&s, 1, 31, None, cells_b(5), 1);
        // as if two cells had been skipped for props in the way (the skip itself is not tested here)
        j.left = 2;
        s.builds.push_back(j);
        s.build_step();
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 31, changed: 5, left: 2, .. })));
        assert!(!got.iter().any(|m| matches!(m, ToClient::EntityDone { .. })));
        let kept = &s.players[&1].kept;
        assert_eq!(kept.len(), 1);
        assert!(kept[0].fill);
        assert_eq!(kept[0].build, 31);
    }

    #[test]
    fn kept_build_cells_are_capped_per_player_but_never_the_newest() {
        let ids = |l: &VecDeque<KeptBuild>| l.iter().map(|k| k.build).collect::<Vec<_>>();
        let mut list = VecDeque::new();
        for n in 1..=3 {
            WorldState::put_kept(&mut list, kept(n, 200_000, true));
        }
        // 600,000 cells is over KEPT_CELLS_PER_PLAYER: the oldest goes
        assert_eq!(ids(&list), vec![2, 3]);
        // one build over the cap on its own is still kept: the newest is never dropped
        WorldState::put_kept(&mut list, kept(4, 600_000, true));
        assert_eq!(ids(&list), vec![4]);
    }

    /// Runs `build_step` until no job is queued (the tick, without the clock).
    fn finish(s: &mut WorldState) {
        for _ in 0..10_000 {
            if s.builds.is_empty() {
                return;
            }
            s.build_step();
        }
        panic!("the queue did not empty");
    }

    /// A solid box of `block` from `min` to `max`, sent by `conn` as request `id`.
    fn fill(s: &mut WorldState, conn: u64, id: u32, min: [i32; 3], max: [i32; 3], block: u16) {
        s.message(conn, ToServer::Fill { id, min, max, block, mode: edit::FillMode::Solid });
    }

    #[test]
    fn fill_an_editors_box_is_applied_and_answered() {
        let mut s = open("fill-editor");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        fill(&mut s, 1, 40, [0, 1, 0], [3, 4, 3], 1);
        finish(&mut s);
        for x in 0..4 {
            for y in 1..5 {
                for z in 0..4 {
                    assert_eq!(s.world.get([x, y, z]), 1);
                }
            }
        }
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 40, changed: 64, left: 0, .. })));
    }

    #[test]
    fn fill_that_changes_nothing_still_takes_a_batch_a_tick() {
        let mut s = open("fill-noop");
        s.cfg.editors_all = true;
        let _rx = join(&mut s, 1, 7);
        // clearing 8,192 cells of air: nothing changes, but a tick looks at only one batch
        s.message(1, ToServer::Fill { id: 41, min: [0, 1, 0], max: [15, 32, 15], block: 0, mode: edit::FillMode::Solid });
        assert_eq!(s.builds.len(), 1);
        s.build_step();
        assert_eq!(s.builds.len(), 1, "the second half waits for the next tick");
        s.build_step();
        assert!(s.builds.is_empty());
    }

    #[test]
    fn fill_a_builder_outside_their_plot_is_not_yours() {
        let mut s = open("fill-outside");
        let mut rx = join(&mut s, 1, 7);
        fill(&mut s, 1, 41, [0, 1, 0], [3, 4, 3], 1);
        assert!(s.builds.is_empty(), "nothing is queued");
        assert_eq!(s.world.get([0, 1, 0]), 0);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::EntityRefused { id: 41, why: EntityWhy::NotYours })));
    }

    #[test]
    fn fill_a_builder_fills_inside_their_plot() {
        let mut s = open("fill-builder");
        s.plots = vec![Plot { x0: 0, z0: 0, x1: 10, z1: 10, builders: vec![7] }];
        let mut rx = join(&mut s, 1, 7);
        fill(&mut s, 1, 42, [0, 1, 0], [3, 4, 3], 1);
        finish(&mut s);
        assert_eq!(s.world.get([3, 4, 3]), 1);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 42, changed: 64, left: 0, .. })));
    }

    #[test]
    fn fill_an_editor_leaves_other_plots_out_and_counts_them() {
        let mut s = open("fill-plots");
        s.cfg.editors_all = true;
        // a plot of someone else's: x 0 and 1 of this box, at z 0 to 3
        s.plots = vec![Plot { x0: 0, z0: 0, x1: 2, z1: 4, builders: vec![99] }];
        let mut rx = join(&mut s, 1, 7);
        fill(&mut s, 1, 43, [0, 1, 0], [3, 1, 3], 1);
        finish(&mut s);
        assert_eq!(s.world.get([0, 1, 0]), 0, "left as it was");
        assert_eq!(s.world.get([2, 1, 2]), 1);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 43, changed: 8, left: 8, .. })));
    }

    #[test]
    fn fill_replace_touches_only_the_cells_holding_from() {
        let mut s = open("fill-replace");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        s.world.edit([1, 1, 1], 2).unwrap();
        s.world.edit([2, 1, 2], 2).unwrap();
        s.world.edit([0, 1, 0], 1).unwrap();
        s.message(1, ToServer::Fill { id: 44, min: [0, 1, 0], max: [3, 1, 3], block: 1, mode: edit::FillMode::Replace { from: 2 } });
        finish(&mut s);
        assert_eq!(s.world.get([1, 1, 1]), 1);
        assert_eq!(s.world.get([2, 1, 2]), 1);
        assert_eq!(s.world.get([3, 1, 3]), 0, "air is not stone: left alone");
        assert_eq!(s.world.get([0, 1, 0]), 1);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 44, changed: 2, left: 0, .. })));
    }

    #[test]
    fn fill_outside_the_view_is_too_far() {
        let mut s = open("fill-view");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        s.message(1, ToServer::View(wire::View { centre: ChunkKey([0, 0, 0]), radius: 2, rings: 0, budget_kbps: 0 }));
        fill(&mut s, 1, 50, [0, 1, 0], [3, 4, 3], 1);
        finish(&mut s);
        // chunk 9 along x: 300 blocks is 9 chunks of 32 out, past a radius of 2
        fill(&mut s, 1, 51, [300, 1, 300], [303, 4, 303], 1);
        assert!(s.builds.is_empty());
        assert_eq!(s.world.get([300, 1, 300]), 0);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 50, changed: 64, .. })));
        assert!(got.iter().any(|m| matches!(m, ToClient::EntityRefused { id: 51, why: EntityWhy::TooFar })));
    }

    /// An objective at `x` (blocks) on the ground, for an entity edit's position.
    fn goal_at(x: f32) -> Component {
        Component::Objective(vox_core::entity::Objective { name: "goal".into(), at: [x, 3.0, 0.5], radius: 1.0 })
    }

    #[test]
    fn entity_edits_are_checked_by_the_streamed_view() {
        let mut s = open("entity-view");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        let mut rx_far = join(&mut s, 2, 8);
        // a view of chunks within 2 of the origin (32 blocks each); the body stands at x 0.5
        s.message(1, ToServer::View(wire::View { centre: ChunkKey([0, 0, 0]), radius: 2, rings: 0, budget_kbps: 0 }));
        // 80 blocks (20 m) along x: chunk 2, in the view, so placing it is in reach
        s.message(1, ToServer::Put { id: 70, entity: None, expect: None, component: goal_at(80.5) });
        let got = drain(&mut rx);
        let (entity, seq) = got
            .iter()
            .find_map(|m| match m {
                ToClient::EntityDone { id: 70, entity, seq } => Some((*entity, *seq)),
                _ => None,
            })
            .expect("a goal in view is placed");
        // moving it within the view is in reach too
        s.message(1, ToServer::Put { id: 71, entity: Some(entity), expect: Some(seq), component: goal_at(40.5) });
        let moved = drain(&mut rx);
        let seq = moved
            .iter()
            .find_map(|m| match m {
                ToClient::EntityDone { id: 71, seq, .. } => Some(*seq),
                _ => None,
            })
            .expect("a goal moved within the view is accepted");
        // chunk 9 along x (300 blocks) is past the view: a move there is too far
        s.message(1, ToServer::Put { id: 72, entity: Some(entity), expect: Some(seq), component: goal_at(300.5) });
        assert!(drain(&mut rx).iter().any(|m| matches!(m, ToClient::EntityRefused { id: 72, why: EntityWhy::TooFar })));
        // a player who has sent no view keeps the 8 m reach: 20 m away is too far for them
        s.message(2, ToServer::Put { id: 73, entity: None, expect: None, component: goal_at(80.5) });
        assert!(drain(&mut rx_far).iter().any(|m| matches!(m, ToClient::EntityRefused { id: 73, why: EntityWhy::TooFar })));
    }

    #[test]
    fn a_builders_wide_view_does_not_widen_their_rights() {
        // no directory and not --editors-all: everyone is a builder
        let mut s = open("entity-view-builder");
        let mut rx = join(&mut s, 1, 7);
        s.message(1, ToServer::View(wire::View { centre: ChunkKey([0, 0, 0]), radius: 2, rings: 0, budget_kbps: 0 }));
        // in view, 20 m away, but an objective is an editor's to place: the view gives no rights
        s.message(1, ToServer::Put { id: 74, entity: None, expect: None, component: goal_at(80.5) });
        assert!(drain(&mut rx).iter().any(|m| matches!(m, ToClient::EntityRefused { id: 74, why: EntityWhy::NotYours })));
    }

    #[test]
    fn fill_past_the_cell_bucket_is_too_fast() {
        let mut s = open("fill-rate");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        // a full-size fill (64 cubed) takes the whole burst; a second one has nothing left
        let now = s.started.elapsed().as_secs_f64();
        assert!(s.players.get_mut(&1).unwrap().fill_cells.take_n(now, MAX_FILL_CELLS as f32));
        s.message(1, ToServer::Fill { id: 60, min: [0, 1, 0], max: [63, 64, 63], block: 1, mode: edit::FillMode::Solid });
        assert!(s.builds.is_empty());
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::EntityRefused { id: 60, why: EntityWhy::TooFast })));
    }

    #[test]
    fn fill_a_second_one_at_a_time_is_unavailable() {
        let mut s = open("fill-busy");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        s.builds.push_back(job(&s, 1, 61, None, cells_b(100), 1));
        fill(&mut s, 1, 62, [0, 1, 0], [3, 4, 3], 1);
        assert_eq!(s.builds.len(), 1);
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::EntityRefused { id: 62, why: EntityWhy::Unavailable })));
    }

    #[test]
    fn fill_a_small_fill_is_applied_before_a_big_one_finishes() {
        let mut s = open("fill-small");
        s.cfg.editors_all = true;
        let _rx_a = join(&mut s, 1, 7);
        let mut rx_b = join(&mut s, 2, 8);
        s.builds.push_back(job(&s, 1, 51, None, cells_a(100_000), 1));
        fill(&mut s, 2, 60, [2, 1, 2], [2, 1, 2], 1);
        assert_eq!(s.world.get([2, 1, 2]), 1, "applied at once");
        let got = drain(&mut rx_b);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 60, changed: 1, left: 0, .. })));
        assert_eq!(s.builds.len(), 1, "the big job is still queued");
        assert_eq!(s.builds[0].id, 51);
        assert_eq!(s.builds[0].blocks.len(), 100_000);
    }

    #[test]
    fn fill_an_undo_puts_back_only_the_cells_still_as_filled() {
        let mut s = open("fill-undo");
        s.cfg.editors_all = true;
        let mut rx = join(&mut s, 1, 7);
        fill(&mut s, 1, 40, [0, 1, 0], [1, 2, 1], 1);
        finish(&mut s);
        // someone changes one cell since: the undo leaves it
        s.world.edit([0, 1, 0], 2).unwrap();
        s.message(1, ToServer::Unbuild { id: 70, build: 40 });
        finish(&mut s);
        assert_eq!(s.world.get([0, 1, 0]), 2, "left as it was");
        assert_eq!(s.world.get([1, 2, 1]), 0, "put back to air");
        let got = drain(&mut rx);
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 40, changed: 8, .. })));
        assert!(got.iter().any(|m| matches!(m, ToClient::FillDone { id: 70, changed: 7, left: 1, .. })));
    }

    /// The `Rights` messages in a player's channel, as (editor, plots), in order.
    fn rights_sent(rx: &mut mpsc::Receiver<Message>) -> Vec<(bool, Vec<wire::PlotRect>)> {
        drain(rx)
            .into_iter()
            .filter_map(|m| match m {
                ToClient::Rights { editor, plots } => Some((editor, plots)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rights_make_a_guest_an_editor_on_an_editors_all_world() {
        let mut s = open("rights-editors-all");
        s.cfg.editors_all = true;
        let (tx, mut rx) = mpsc::channel(16_384);
        s.join(1, tx, PROTOCOL, "Guest".into(), vec![], None, Some([0.5, 3.0, 0.5]), None);
        assert_eq!(rights_sent(&mut rx), vec![(true, vec![])]);
    }

    #[test]
    fn rights_mark_the_plots_a_player_builds_in() {
        let mut s = open("rights-mine");
        s.plots = vec![
            Plot { x0: 0, z0: 0, x1: 10, z1: 10, builders: vec![7] },
            Plot { x0: 20, z0: 0, x1: 30, z1: 10, builders: vec![8] },
        ];
        // no directory here: a signed-in account is a builder, so not an editor
        let mut rx = join(&mut s, 1, 7);
        assert_eq!(
            rights_sent(&mut rx),
            vec![(
                false,
                vec![
                    wire::PlotRect { x0: 0, z0: 0, x1: 10, z1: 10, mine: true },
                    wire::PlotRect { x0: 20, z0: 0, x1: 30, z1: 10, mine: false },
                ],
            )]
        );
    }

    #[test]
    fn rights_are_sent_again_only_when_a_plot_change_alters_them() {
        let mut s = open("rights-rules");
        let plots = vec![Plot { x0: 0, z0: 0, x1: 10, z1: 10, builders: vec![7] }];
        s.set_plots(plots.clone());
        let mut rx = join(&mut s, 1, 7);
        assert_eq!(rights_sent(&mut rx).len(), 1);
        s.set_plots(plots);
        assert!(rights_sent(&mut rx).is_empty(), "the same plots change nothing");
        s.set_plots(vec![Plot { x0: 0, z0: 0, x1: 12, z1: 10, builders: vec![7] }]);
        let sent = rights_sent(&mut rx);
        assert_eq!(sent.len(), 1, "different plots send new rights");
        assert_eq!(sent[0].1[0].x1, 12);
    }

    #[test]
    fn a_fill_waits_for_the_directory_answer_then_applies() {
        let mut s = open("fill-held");
        let (asks_tx, mut asks) = mpsc::channel(16);
        s.editors = Some(asks_tx);
        let mut rx = join(&mut s, 1, 7);
        while asks.try_recv().is_ok() {}
        // the kept answer has run out: the fill is held while the directory is asked again
        s.editor_cache.clear();
        fill(&mut s, 1, 50, [0, 1, 0], [1, 1, 1], 1);
        assert!(asks.try_recv().is_ok(), "the directory is asked");
        let held = drain(&mut rx);
        assert!(!held.iter().any(|m| matches!(m, ToClient::EntityRefused { id: 50, .. } | ToClient::FillDone { id: 50, .. })));
        // a second fill while one is held is refused, and the directory is not asked again
        fill(&mut s, 1, 51, [0, 1, 0], [1, 1, 1], 1);
        assert!(asks.try_recv().is_err(), "no second ask");
        assert!(drain(&mut rx).iter().any(|m| matches!(m, ToClient::EntityRefused { id: 51, why: EntityWhy::Unavailable })));
        s.editor_answer(1, 7, Some(true));
        finish(&mut s);
        assert!(drain(&mut rx).iter().any(|m| matches!(m, ToClient::FillDone { id: 50, changed: 4, .. })));
    }

    #[test]
    fn a_held_fill_is_refused_when_the_directory_does_not_answer() {
        let mut s = open("fill-held-none");
        let (asks_tx, mut asks) = mpsc::channel(16);
        s.editors = Some(asks_tx);
        let mut rx = join(&mut s, 1, 7);
        while asks.try_recv().is_ok() {}
        s.editor_cache.clear();
        fill(&mut s, 1, 52, [0, 1, 0], [1, 1, 1], 1);
        s.editor_answer(1, 7, None);
        assert!(drain(&mut rx).iter().any(|m| matches!(m, ToClient::EntityRefused { id: 52, why: EntityWhy::Unavailable })));
        assert!(s.builds.is_empty());
    }

    #[test]
    fn rights_follow_the_directory_answer() {
        let mut s = open("rights-answer");
        let (asks_tx, mut asks) = mpsc::channel(16);
        s.editors = Some(asks_tx);
        let mut rx = join(&mut s, 1, 7);
        // the role is not known yet, so the join asked the directory
        let ask = asks.try_recv().unwrap();
        assert_eq!((ask.conn, ask.account), (1, 7));
        assert_eq!(rights_sent(&mut rx), vec![(false, vec![])]);
        s.editor_answer(1, 7, Some(true));
        assert_eq!(rights_sent(&mut rx), vec![(true, vec![])]);
        // the kept answer runs out, then the plots change: still an editor, as last said
        s.editor_cache.clear();
        s.set_plots(vec![Plot { x0: 0, z0: 0, x1: 4, z1: 4, builders: vec![] }]);
        let sent = rights_sent(&mut rx);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0, "the plots changing does not take the editor's rights away");
    }
}

#[cfg(test)]
mod net_tests {
    //! What a report says about a player: the blocks they added net (a block into air counts, a
    //! break takes one back, a replacement or no change counts nothing), and whether they moved
    //! since the last report. No socket: edits go through `message`, the report through
    //! `report_players`.

    use super::*;

    /// Where the test player stands (feet, in blocks): every cell the tests edit is in reach.
    const AT: [f32; 3] = [0.5, 3.0, 0.5];

    fn open(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-net-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let mut c = Config::new(p.to_str().unwrap(), vec!["grass".into(), "stone".into()]);
        c.name = "unit".into();
        // the tests make thousands of edits in a row: the edit rate is not what they check
        c.edit_rate = 1_000_000.0;
        WorldState::open(c).unwrap()
    }

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));

    /// A world with the real palette and burn rules (leaves burn, fire is on), in dry air.
    fn open_burning(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-net-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let mut c = Config::new(p.to_str().unwrap(), vox_core::palette_names(BLOCKS).unwrap());
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.fire = true;
        c.edit_rate = 1_000_000.0;
        let mut s = WorldState::open(c).unwrap();
        s.sim_env_override = Some(sim::Env::dry());
        s
    }

    fn block_id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// A signed-in player joins standing at `at`. The receiver must live as long as the test: a
    /// player whose channel is closed is removed.
    fn join(s: &mut WorldState, at: [f32; 3]) -> (u64, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel(16_384);
        s.join(1, tx, PROTOCOL, "Ann".into(), vec![], Some(7), Some(at), None);
        (1, rx)
    }

    fn edit(s: &mut WorldState, conn: u64, cell: [i32; 3], block: u16) {
        s.message(conn, ToServer::Edit { id: 0, cell, block });
    }

    /// Moves the player on `conn` to `to`, as a pose they could reach would.
    fn move_to(s: &mut WorldState, conn: u64, to: [f32; 3]) {
        s.players.get_mut(&conn).unwrap().at = Some(to);
    }

    /// The report's (edits, active) for the one signed-in player in the world.
    fn report(s: &mut WorldState) -> (i64, bool) {
        let v = s.report_players();
        assert_eq!(v.len(), 1, "one signed-in player is reported");
        (v[0]["edits"].as_i64().unwrap(), v[0]["active"].as_bool().expect("the report says whether the player moved"))
    }

    /// `n` by `n` cells at height `y`, from the origin, all in reach of `AT`.
    fn square(n: i32, y: i32) -> Vec<[i32; 3]> {
        (0..n).flat_map(|x| (0..n).map(move |z| [x, y, z])).collect()
    }

    #[test]
    fn placing_and_breaking_the_same_block_over_and_over_earns_nothing() {
        let mut s = open("loop");
        let (conn, _rx) = join(&mut s, AT);
        let c = [1, 0, 1];
        for _ in 0..1000 {
            edit(&mut s, conn, c, 1);
            edit(&mut s, conn, c, 0);
        }
        assert_eq!(s.world.get(c), 0, "the cell is air again");
        assert_eq!(report(&mut s).0, 0, "a block placed and broken again adds nothing net");
    }

    #[test]
    fn placing_blocks_reports_each_once() {
        let mut s = open("place");
        let (conn, _rx) = join(&mut s, AT);
        let cells: Vec<[i32; 3]> = (0..3).flat_map(|y| square(10, y)).collect();
        assert_eq!(cells.len(), 300);
        for &c in &cells {
            assert_eq!(s.world.get(c), 0, "the test cells start as air");
            edit(&mut s, conn, c, 1);
        }
        assert_eq!(report(&mut s).0, 300, "each block placed into air counts once");
        assert_eq!(report(&mut s).0, 0, "the next report starts again");
    }

    #[test]
    fn breaking_blocks_then_placing_them_back_earns_nothing() {
        let mut s = open("break");
        let (conn, _rx) = join(&mut s, AT);
        let cells = square(10, 0);
        for &c in &cells {
            s.world.set(c, 1);
        }
        for &c in &cells {
            edit(&mut s, conn, c, 0);
        }
        assert_eq!(report(&mut s).0, 0, "breaking takes nothing from a report");
        for &c in &cells {
            edit(&mut s, conn, c, 1);
        }
        assert_eq!(report(&mut s).0, 0, "placing them back pays off the breaks, and nothing more");
    }

    #[test]
    fn a_break_is_paid_off_by_later_placements() {
        let mut s = open("debt");
        let (conn, _rx) = join(&mut s, AT);
        let cells = square(10, 0);
        for &c in &cells {
            s.world.set(c, 1);
            edit(&mut s, conn, c, 0);
        }
        assert_eq!(report(&mut s).0, 0, "a break owes the next placements");
        // 150 new blocks, one layer up: the first 100 pay off the breaks
        let more: Vec<[i32; 3]> = square(10, 1).into_iter().chain(square(10, 2).into_iter().take(50)).collect();
        for &c in &more {
            edit(&mut s, conn, c, 1);
        }
        assert_eq!(report(&mut s).0, 50, "only the placements past the breaks count");
    }

    #[test]
    fn replacing_a_block_counts_only_the_placement_into_air() {
        let mut s = open("replace");
        let (conn, _rx) = join(&mut s, AT);
        let c = [2, 0, 2];
        edit(&mut s, conn, c, 1);
        edit(&mut s, conn, c, 2);
        edit(&mut s, conn, c, 2);
        edit(&mut s, conn, [3, 0, 3], 0);
        assert_eq!(report(&mut s).0, 1, "one block into air; the replacement and the no-ops count nothing");
    }

    #[test]
    fn building_without_moving_is_not_active() {
        let mut s = open("idle-build");
        let (conn, _rx) = join(&mut s, AT);
        assert!(!report(&mut s).1, "the first report has nothing to compare with");
        for x in 0..5 {
            edit(&mut s, conn, [x, 0, 1], 1);
        }
        let (edits, active) = report(&mut s);
        assert_eq!(edits, 5);
        assert!(!active, "edits alone are not presence");
    }

    #[test]
    fn a_player_is_active_only_after_moving_since_the_last_report() {
        let mut s = open("moves");
        let (conn, _rx) = join(&mut s, AT);
        assert!(!report(&mut s).1, "the first report has nothing to compare with");
        assert!(!report(&mut s).1, "standing still");
        move_to(&mut s, conn, [AT[0] + 3.0, AT[1], AT[2]]);
        assert!(report(&mut s).1, "three blocks across since the last report");
        assert!(!report(&mut s).1, "and not again until they move");
        move_to(&mut s, conn, [AT[0] + 3.0, AT[1] + 1.5, AT[2]]);
        assert!(report(&mut s).1, "a jump up counts too");
    }

    /// The squares of `square` at each height in `ys`: 100 cells per height.
    fn layers(ys: &[i32]) -> Vec<[i32; 3]> {
        ys.iter().flat_map(|&y| square(10, y)).collect()
    }

    /// A signed-in player of `account` on `conn`, joined at `AT`. Its receiver must be kept.
    fn join_conn(s: &mut WorldState, conn: u64, account: u64) -> mpsc::Receiver<Message> {
        let (tx, rx) = mpsc::channel(16_384);
        s.join(conn, tx, PROTOCOL, "Ann".into(), vec![], Some(account), Some(AT), None);
        rx
    }

    /// Sets `cells` to a block (stone's id 1 here), as they were before a player broke them.
    fn fill(s: &mut WorldState, cells: &[[i32; 3]]) {
        for &c in cells {
            s.world.set(c, 1);
        }
    }

    #[test]
    fn a_debt_follows_the_account_across_leaving_and_rejoining() {
        let mut s = open("debt-rejoin");
        let _first = join_conn(&mut s, 1, 7);
        for &c in &layers(&[1, 2]) {
            edit(&mut s, 1, c, 1);
        }
        assert_eq!(report(&mut s).0, 200, "200 placed");
        let broken = layers(&[0, 3]);
        fill(&mut s, &broken);
        for &c in &broken {
            edit(&mut s, 1, c, 0);
        }
        s.leave(1);
        let _again = join_conn(&mut s, 1, 7);
        for &c in &layers(&[4, 5]) {
            edit(&mut s, 1, c, 1);
        }
        assert_eq!(report(&mut s).0, 0, "the 200 placed after rejoining only pay off the 200 broken before leaving");
    }

    #[test]
    fn two_connections_of_one_account_share_one_net() {
        let mut s = open("two-conns");
        let _a = join_conn(&mut s, 1, 7);
        let _b = join_conn(&mut s, 2, 7);
        for &c in &layers(&[1, 2]) {
            edit(&mut s, 1, c, 1);
        }
        let broken = layers(&[0, 3]);
        fill(&mut s, &broken);
        for &c in &broken {
            edit(&mut s, 2, c, 0);
        }
        let v = s.report_players();
        assert_eq!(v.len(), 1, "one account is one entry, however many connections it has");
        assert_eq!(v[0]["edits"].as_i64(), Some(0), "200 placed by one connection, 200 broken by the other");
        s.leave(2);
        assert_eq!(report(&mut s).0, 0, "the breaking connection leaving does not bring the debt back");
    }

    #[test]
    fn the_net_is_bounded_per_account_and_zero_is_not_stored() {
        let mut n = Net::default();
        let last = NET_ACCOUNTS as u64 + 1;
        for a in 1..=last {
            n.count(a, 0, 1);
        }
        assert_eq!(n.by_account.len(), NET_ACCOUNTS, "the oldest account is dropped at the bound");
        assert_eq!(n.get(1), 0, "the one that became non-zero first is gone");
        assert_eq!(n.get(last), 1, "the newest is kept");
        // account 9 goes back to zero: it is not stored, so nothing else is dropped when it returns
        n.count(9, 1, 0);
        assert_eq!(n.by_account.len(), NET_ACCOUNTS - 1, "a zero is not stored");
        n.count(9, 0, 1);
        assert_eq!(n.get(2), 1, "no account was dropped for account 9 coming back");
    }

    #[test]
    fn the_net_is_clamped_and_a_debt_is_paid_only_by_placements() {
        let mut n = Net::default();
        for _ in 0..5_000 {
            n.count(42, 0, 1);
        }
        assert_eq!(n.get(42), EDITS_REPORTED_MOST, "the credit is capped");
        assert_eq!(n.pay(42), EDITS_REPORTED_MOST);
        assert_eq!(n.get(42), 0, "paying takes the credit");
        n.count(43, 1, 0);
        assert_eq!(n.pay(43), 0, "a debt is not paid out");
        assert_eq!(n.get(43), -1, "and stays");
    }

    /// Places 200 leaves as account 7, lights them from a fire block beside them (lit by
    /// `igniter`), lets them burn out, and returns the report's edits for account 7.
    fn burn_out_placed_leaves(name: &str, igniter: Option<u64>) -> i64 {
        let mut s = open_burning(name);
        let leaves = block_id(&s, "leaves");
        let fire = block_id(&s, "fire");
        let _rx = join_conn(&mut s, 1, 7);
        let cells = layers(&[0, 1]);
        for &c in &cells {
            edit(&mut s, 1, c, leaves);
        }
        // the fire block is put in as the world's own (no edit, so it is not counted)
        let spark = [-1, 0, 0];
        s.world.set(spark, fire);
        s.ignite_around(spark, igniter);
        assert!(!s.fire.is_empty(), "the leaves beside the fire did not light");
        s.sim_run(400);
        assert!(cells.iter().all(|&c| s.world.get(c) == 0), "the leaves did not all burn out");
        assert!(s.fire.is_empty(), "the fire did not end");
        report(&mut s).0
    }

    #[test]
    fn fire_that_burns_out_leaves_a_player_placed_counts_as_breaking_them() {
        assert_eq!(burn_out_placed_leaves("burnout", Some(7)), 0, "200 placed, 200 burnt by their own igniter");
    }

    #[test]
    fn fire_lit_by_nobody_charges_nobody() {
        assert_eq!(burn_out_placed_leaves("nobody", None), 200, "the burnt leaves are not charged to anyone");
    }
}

pub(super) fn within_reach(at: Option<[f32; 3]>, cell: [i32; 3]) -> bool {
    let Some(at) = at else { return false };
    let eye = [at[0], at[1] + EYES, at[2]];
    let d2: f32 = (0..3).map(|i| (cell[i] as f32 + 0.5 - eye[i]).powi(2)).sum();
    d2 <= REACH * REACH
}

/// The most blocks a report carries for one player, and the most a player's debt may be. The
/// directory pays for at most this many per report too (`EDITS_REPORTED_MOST` there), so the two
/// are kept equal on purpose. The debt cap keeps a long break spree to one report's worth of debt.
const EDITS_REPORTED_MOST: i64 = 4_800;

/// How far (in blocks) a player must go across, or up or down, between two reports to count as
/// having moved. A player standing still does not drift this far; a walk or a jump does.
const MOVED_ACROSS: f32 = 2.0;
const MOVED_UP: f32 = 1.0;

/// Accounts whose net the world keeps (a bound on memory). The account whose net became non-zero
/// longest ago is dropped first.
const NET_ACCOUNTS: usize = 4_096;

/// The blocks each signed-in account added net in this world: a block into air is +1, a block
/// broken to air is -1, and a replacement or no change is nothing. So placing and breaking the same
/// cell earns nothing, and a replacement is not a new block. Only non-zero values are stored. A
/// debt (negative) is kept until later placements pay it off, and it is kept across leaving and
/// rejoining: the account's, not the connection's.
#[derive(Default)]
pub(super) struct Net {
    by_account: HashMap<u64, i64>,
    /// the accounts stored, the one that became non-zero longest ago first
    order: VecDeque<u64>,
}

impl Net {
    fn get(&self, account: u64) -> i64 {
        self.by_account.get(&account).copied().unwrap_or(0)
    }

    /// Counts one accepted change to a block. Clamped to `EDITS_REPORTED_MOST` either way.
    pub(super) fn count(&mut self, account: u64, old: u16, block: u16) {
        let change = match (old, block) {
            (0, b) if b != 0 => 1,
            (o, 0) if o != 0 => -1,
            _ => 0,
        };
        if change != 0 {
            self.set(account, (self.get(account) + change).clamp(-EDITS_REPORTED_MOST, EDITS_REPORTED_MOST));
        }
    }

    /// Takes what a report owes an account: its positive net, which is then zero. A debt stays.
    pub(super) fn pay(&mut self, account: u64) -> i64 {
        let net = self.get(account);
        self.set(account, net.min(0));
        net.max(0)
    }

    fn set(&mut self, account: u64, value: i64) {
        if value == 0 {
            if self.by_account.remove(&account).is_some() {
                self.order.retain(|&a| a != account);
            }
            return;
        }
        if self.by_account.insert(account, value).is_none() {
            self.order.push_back(account);
            while self.order.len() > NET_ACCOUNTS {
                let Some(old) = self.order.pop_front() else { break };
                self.by_account.remove(&old);
            }
        }
    }
}

/// Did a player move between two reports? See `MOVED_ACROSS`.
fn moved(before: [f32; 3], now: [f32; 3]) -> bool {
    let across = ((now[0] - before[0]).powi(2) + (now[2] - before[2]).powi(2)).sqrt();
    across > MOVED_ACROSS || (now[1] - before[1]).abs() > MOVED_UP
}

/// The cell a position (feet, in blocks) stands in.
fn cell_of(at: [f32; 3]) -> [i32; 3] {
    [at[0].floor() as i32, at[1].floor() as i32, at[2].floor() as i32]
}

/// Objective and Settings are the world's own: at most one of each, and a change to one is taken
/// up by the running world (`refresh_from_entities`).
fn is_objective_or_settings(c: &Component) -> bool {
    matches!(c, Component::Objective(_) | Component::Settings(_))
}

/// The props standing in the plot that `cell` is in (0 when `cell` is in no plot). Counted from
/// the props' columns (`PropLibrary::count_in`), so a Put costs its plot, not every entity.
fn props_in_plot(plots: &[PlotArea], props: &props::PropLibrary, ents: &Entities, cell: [i32; 3]) -> usize {
    let Some(plot) = plots.iter().find(|p| p.holds(cell[0], cell[2])) else { return 0 };
    props.count_in(plot.x0..plot.x1, plot.z0..plot.z1, |id| match ents.map.get(&id) {
        Some((_, Component::Prop(q))) => Some(q),
        _ => None,
    })
}

/// The keyed portals (the directory's player portals) already in the plot a new component
/// stands in: the cap a builder's new portal is checked against.
fn plot_portals_at(plots: &[PlotArea], c: &Component, ents: &entities::Entities) -> usize {
    let Some(at) = entities::position(c) else { return 0 };
    let cell = cell_of(at);
    let Some(plot) = plots.iter().find(|p| p.holds(cell[0], cell[2])) else { return 0 };
    ents.map
        .values()
        .filter(|(_, c)| matches!(c, Component::Portal(Portal { key: Some(_), .. })))
        .filter(|(_, c)| entities::position(c).is_some_and(|p| plot.holds(cell_of(p)[0], cell_of(p)[2])))
        .count()
}

/// A joined player as voice routing sees them. `at` is NaN for someone who has not reported
/// a position yet: they can still hear a party, but not what is nearby.
struct VoiceWho {
    id: u32,
    at: [f32; 3],
    account: Option<u64>,
}

/// The chunk heights a world's bounds cover (lo inclusive, hi exclusive, in blocks).
fn chunk_y(bounds: Bounds) -> std::ops::RangeInclusive<i32> {
    let c = vox_core::world::CHUNK;
    bounds.lo[1].div_euclid(c)..=(bounds.hi[1] - 1).div_euclid(c)
}

/// The ground a settings' `floor` gives, scaled by the block size (as it always was).
fn ground_of(set: &serde_json::Value, block_size: f32) -> f32 {
    set.get("floor").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32 * block_size
}

/// The sun a settings' sky and time give: the earth's by the hour, a steady half for any other sky.
fn sun_for(set: &serde_json::Value) -> f32 {
    match set.get("sky").and_then(|v| v.as_str()) {
        Some("earth") | None => sun_at(set.get("time").and_then(|v| v.as_f64()).unwrap_or(15.0) as f32),
        _ => 0.5,
    }
}

/// The weather a world runs with `climate`: none when its settings say "none" (no air to
/// simulate or send), else the weather with the sun the settings give, the air settled before
/// anyone arrives. The settling is `VOX_WEATHER_PRESTEP` seconds (default 120, at most 3600): a
/// test knob, so a shot can start with the weather already in its state (`tools/dev/state_shots.sh`).
fn weather_from(climate: Climate, set: &serde_json::Value, seed: u32) -> Option<Weather> {
    let airless = set.get("weather").and_then(|v| v.as_str()) == Some("none");
    (!airless).then(|| {
        let mut weather = Weather::new(climate, seed);
        weather.sun = sun_for(set);
        // one step: Weather::step cuts it into pieces of 2 s itself (exact in time, unlike
        // a loop of odd-sized steps, which leaves the clock a rounding short of its total)
        weather.step(prestep_secs());
        weather
    })
}

/// The seconds `weather_from` settles the air for: `VOX_WEATHER_PRESTEP`, 120 when unset or not
/// a number, held to 0 to 3600 (an hour). The step runs once, when the world starts, so the
/// cap keeps a typo from holding up the first connection (`vox-host` starts worlds lazily).
fn prestep_secs() -> f32 {
    parse_prestep(std::env::var("VOX_WEATHER_PRESTEP").ok().as_deref())
}

/// [`prestep_secs`]'s reading of the variable's text (`None` when unset).
fn parse_prestep(text: Option<&str>) -> f32 {
    text.and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(120.0, |v| v.clamp(0.0, 3600.0))
}

#[cfg(test)]
mod prestep_tests {
    use super::parse_prestep;

    #[test]
    fn prestep_reads_seconds_and_is_held_to_an_hour() {
        assert_eq!(parse_prestep(None), 120.0, "unset");
        assert_eq!(parse_prestep(Some(" 300 ")), 300.0, "a number, trimmed");
        assert_eq!(parse_prestep(Some("0")), 0.0);
        assert_eq!(parse_prestep(Some("-5")), 0.0, "below zero is zero");
        assert_eq!(parse_prestep(Some("7200")), 3600.0, "held to an hour");
        assert_eq!(parse_prestep(Some("inf")), 120.0, "not finite is unset");
        assert_eq!(parse_prestep(Some("soon")), 120.0, "not a number is unset");
    }
}

/// The seed of a world's weather: a hash of its name, so the same world always starts alike.
fn name_seed(name: &str) -> u32 {
    name.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

/// The Env of chunk `k`: the air at its centre, read the way the client reads the air at a
/// position (blocks times `block_size` give metres), and quantised by `Env::from_air`. A world
/// with no weather (orbit) is dry. `over` (tests) replaces the air.
fn env_at(weather: Option<&Weather>, over: Option<sim::Env>, k: ChunkKey, block_size: f32) -> sim::Env {
    if let Some(e) = over {
        return e;
    }
    let Some(w) = weather else { return sim::Env::dry() };
    let o = k.origin();
    let mid = vox_core::world::CHUNK as f32 / 2.0;
    let at = [0usize, 1, 2].map(|i| (o[i] as f32 + mid) * block_size);
    let a = w.air(at);
    sim::Env::from_air(a.temperature, a.humidity, a.wind, a.rain)
}

/// The reaction rows the config's `reactions_json` gives, checked against the palette (with `air`)
/// and the tags its blocks have. A file that does not check leaves the world with no reactions, and
/// the reason is noted once at open, as the circuits do.
fn reaction_table_for(cfg: &Config, rules: &sim::Rules) -> vox_core::reaction::Table {
    let empty = vox_core::reaction::Table { rows: Vec::new() };
    let Some(text) = cfg.reactions_json.as_deref() else { return empty };
    let mut names = cfg.palette.clone();
    names.push("air".to_string());
    let mut tags: Vec<String> = Vec::new();
    for i in 0..cfg.palette.len() {
        let Ok(id) = u16::try_from(i + 1) else { break };
        for t in rules.tags(id) {
            if !tags.contains(t) {
                tags.push(t.clone());
            }
        }
    }
    match vox_core::reaction::Table::parse(text, &names, &tags) {
        Ok(table) => table,
        Err(e) => {
            eprintln!("{}: reactions: {e}; the world runs with no reactions", cfg.name);
            empty
        }
    }
}

/// The plot rule for fire (docs/design/block-state.md §4): fire never enters a cell in a plot its
/// igniter cannot build in. The same test the edit path makes (`Why::Claimed`).
fn may_burn(plots: &[Plot], cell: [i32; 3], account: Option<u64>) -> bool {
    !plots.iter().any(|pl| pl.holds(cell) && !account.is_some_and(|a| pl.builders.contains(&a)))
}

/// The cell a state index sits at in chunk `k`. The index is the one `vox_core::world` keeps for
/// a chunk: y, then z, then x, each 0 to 31.
fn cell_at(k: ChunkKey, idx: u16) -> [i32; 3] {
    let i = i32::from(idx);
    let o = k.origin();
    let c = vox_core::world::CHUNK;
    [o[0] + i % c, o[1] + i / (c * c), o[2] + (i / c) % c]
}

/// Rebuilds the world's plants from its settings and its painted biomes. The entities are the
/// source of truth, as for the other settings; the plants are placed again on their next ask.
fn build_flora(flora: &mut flora::Flora, ents: &Entities, world_name: &str) {
    let paints = ents.map.values().filter_map(|(_, c)| match c {
        Component::BiomePaint(b) => Some(b),
        _ => None,
    });
    flora.rebuild(&settings_of(ents), world_name, paints);
}

/// A biome paint: the plants it grows depend on it (see `build_flora`).
fn is_biome_paint(c: &Component) -> bool {
    matches!(c, Component::BiomePaint(_))
}

/// The Settings entity's JSON (`{}` when there is none), read as `settings_now` reads it.
fn settings_of(ents: &Entities) -> serde_json::Value {
    let json = ents
        .map
        .values()
        .find_map(|(_, c)| match c {
            Component::Settings(s) => Some(s.json.as_str()),
            _ => None,
        })
        .unwrap_or("{}");
    serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({}))
}

/// The world's objective, from its Objective entity (the first, if there are two).
fn objective_of(ents: &Entities) -> Option<Objective> {
    ents.map.values().find_map(|(_, c)| match c {
        Component::Objective(o) => Some(Objective { name: o.name.clone(), at: o.at, radius: o.radius.min(vox_core::in_blocks(32.0)) }),
        _ => None,
    })
}

/// The entities a world from before entities takes from its stored settings. A stored value
/// that doesn't seed (a malformed objective, say) is logged and left out, and the rest is
/// seeded, so the world still opens: first all of it, then without the objective, then without
/// the portals too, and at last with no settings entity (the world then reads its defaults).
fn seed_from_settings(settings: &str) -> Vec<Component> {
    let mut world: serde_json::Map<String, serde_json::Value> = serde_json::from_str(settings).unwrap_or_default();
    for drop in [None, Some("objective"), Some("portals")] {
        if let Some(key) = drop {
            world.remove(key);
        }
        match vox_core::level::entities(&serde_json::json!({ "world": world }).to_string()) {
            Ok(list) => return list,
            Err(why) => eprintln!("stored settings don't seed entities (without {drop:?}): {why}"),
        }
    }
    Vec::new()
}

fn finite(p: [f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite())
}

/// Who hears a packet from `sender` on `channel`, as player ids. Nearby: everyone within
/// `radius` blocks (3D, inclusive). Party: everyone whose account is in the sender's raid
/// party, at any distance; a guest has no party, so a guest's party packet goes nowhere.
/// The sender never hears their own packet, and an unknown channel reaches nobody.
fn voice_audience(sender: &VoiceWho, others: &[VoiceWho], radius: f32, party_of: &HashMap<u64, u32>, channel: u8) -> Vec<u32> {
    match channel {
        wire::VOICE_NEARBY => {
            if !finite(sender.at) {
                return Vec::new();
            }
            let r2 = radius * radius;
            others
                .iter()
                .filter(|o| o.id != sender.id && finite(o.at))
                .filter(|o| {
                    let d = [o.at[0] - sender.at[0], o.at[1] - sender.at[1], o.at[2] - sender.at[2]];
                    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= r2
                })
                .map(|o| o.id)
                .collect()
        }
        wire::VOICE_PARTY => {
            let Some(party) = sender.account.and_then(|a| party_of.get(&a)) else { return Vec::new() };
            others
                .iter()
                .filter(|o| o.id != sender.id && o.account.and_then(|a| party_of.get(&a)) == Some(party))
                .map(|o| o.id)
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    #[test]
    fn a_stored_objective_that_does_not_seed_leaves_the_rest() {
        // no radius: the objective can't be read, so it is left out and the settings are kept
        let list = seed_from_settings(r#"{"sky":"earth","objective":{"name":"altar","at":[0,0,0]}}"#);
        assert!(list.iter().any(|c| matches!(c, Component::Settings(s) if s.json.contains("earth"))));
        assert!(!list.iter().any(|c| matches!(c, Component::Objective(_))));
    }

    #[test]
    fn a_stored_portal_that_does_not_seed_leaves_the_settings() {
        // a name past MAX_NAME: the portals are left out, the settings are not
        let long = "p".repeat(vox_core::entity::MAX_NAME + 1);
        let s = format!(r#"{{"sky":"earth","portals":[{{"name":"{long}","at":[0,0,5],"level":"x","url":":7781","arrive":[0,0,0]}}]}}"#);
        let list = seed_from_settings(&s);
        assert!(list.iter().any(|c| matches!(c, Component::Settings(_))));
        assert!(!list.iter().any(|c| matches!(c, Component::Portal(_))));
    }
}

#[cfg(test)]
mod voice_tests {
    use super::*;

    fn who(id: u32, at: [f32; 3], account: Option<u64>) -> VoiceWho {
        VoiceWho { id, at, account }
    }

    fn parties(list: &[(u64, u32)]) -> HashMap<u64, u32> {
        list.iter().copied().collect()
    }

    #[test]
    fn nearby_within_radius_only() {
        let s = who(1, [0.0, 0.0, 0.0], None);
        let others = [who(2, [10.0, 0.0, 0.0], None), who(3, [0.0, 0.0, 40.0], None)];
        let none = HashMap::new();
        assert_eq!(voice_audience(&s, &others, 32.0, &none, wire::VOICE_NEARBY), vec![2]);
    }

    #[test]
    fn boundary_is_inclusive_in_3d() {
        let s = who(1, [0.0, 0.0, 0.0], None);
        let none = HashMap::new();
        // exactly on the radius counts
        let on = [who(2, [3.0, 0.0, 4.0], None)];
        assert_eq!(voice_audience(&s, &on, 5.0, &none, wire::VOICE_NEARBY), vec![2]);
        // a hair past it does not
        let past = [who(2, [3.0, 0.0, 4.001], None)];
        assert!(voice_audience(&s, &past, 5.0, &none, wire::VOICE_NEARBY).is_empty());
        // height counts too
        let up = [who(2, [0.0, 6.0, 0.0], None)];
        assert!(voice_audience(&s, &up, 5.0, &none, wire::VOICE_NEARBY).is_empty());
    }

    #[test]
    fn party_hears_at_any_distance() {
        let p = parties(&[(100, 0), (200, 0), (300, 1)]);
        let s = who(1, [0.0, 0.0, 0.0], Some(100));
        let others = [
            who(2, [5000.0, 0.0, 0.0], Some(200)),
            who(3, [0.0, 0.0, 0.0], Some(300)),
            who(4, [1.0, 0.0, 0.0], None),
        ];
        assert_eq!(voice_audience(&s, &others, 32.0, &p, wire::VOICE_PARTY), vec![2]);
    }

    #[test]
    fn party_member_without_position_still_hears_party() {
        let p = parties(&[(100, 0), (200, 0)]);
        let s = who(1, [0.0, 0.0, 0.0], Some(100));
        let others = [who(2, [f32::NAN; 3], Some(200))];
        assert_eq!(voice_audience(&s, &others, 32.0, &p, wire::VOICE_PARTY), vec![2]);
    }

    #[test]
    fn guest_has_no_party() {
        let p = parties(&[(100, 0), (200, 0)]);
        // a guest sends to party: nobody, even a party member nearby
        let guest = who(1, [0.0, 0.0, 0.0], None);
        let others = [who(2, [0.0, 0.0, 0.0], Some(100)), who(3, [0.0, 0.0, 0.0], Some(200))];
        assert!(voice_audience(&guest, &others, 32.0, &p, wire::VOICE_PARTY).is_empty());
        // a signed-in player with no party: nobody either
        let loner = who(1, [0.0, 0.0, 0.0], Some(999));
        assert!(voice_audience(&loner, &others, 32.0, &p, wire::VOICE_PARTY).is_empty());
        // and a guest's nearby packet still reaches those nearby
        assert_eq!(voice_audience(&guest, &others, 32.0, &p, wire::VOICE_NEARBY), vec![2, 3]);
    }

    #[test]
    fn sender_never_hears_self() {
        let p = parties(&[(100, 0)]);
        let s = who(1, [0.0, 0.0, 0.0], Some(100));
        let same = [who(1, [0.0, 0.0, 0.0], Some(100))];
        assert!(voice_audience(&s, &same, 32.0, &p, wire::VOICE_NEARBY).is_empty());
        assert!(voice_audience(&s, &same, 32.0, &p, wire::VOICE_PARTY).is_empty());
    }

    #[test]
    fn non_finite_positions_hear_nothing_nearby() {
        let none = HashMap::new();
        let others = [who(2, [f32::NAN, 0.0, 0.0], None), who(3, [0.0, f32::INFINITY, 0.0], None)];
        let s = who(1, [0.0, 0.0, 0.0], None);
        assert!(voice_audience(&s, &others, 32.0, &none, wire::VOICE_NEARBY).is_empty());
        // a sender with a non-finite position reaches nobody nearby
        let bad = who(1, [f32::NAN, 0.0, 0.0], None);
        let near = [who(2, [0.0, 0.0, 0.0], None)];
        assert!(voice_audience(&bad, &near, 32.0, &none, wire::VOICE_NEARBY).is_empty());
    }

    #[test]
    fn unknown_channel_reaches_nobody() {
        let p = parties(&[(100, 0)]);
        let s = who(1, [0.0, 0.0, 0.0], Some(100));
        let others = [who(2, [0.0, 0.0, 0.0], Some(100))];
        assert!(voice_audience(&s, &others, 32.0, &p, 7).is_empty());
    }
}

#[cfg(test)]
mod state_tests {
    //! Block state on the world thread without a socket: what joining players are sent, what a
    //! tick sends, and what is written to and read from the database.

    use super::*;
    use vox_core::state::Kind;
    use vox_core::wire::View;

    /// A database file of its own for one test.
    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-state-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    fn open(db: &str) -> WorldState {
        let mut c = Config::new(db, vec!["grass".into(), "stone".into()]);
        c.name = "unit".into();
        WorldState::open(c).unwrap()
    }

    /// Everything waiting in a player's channel, decoded.
    fn drain(rx: &mut mpsc::Receiver<Message>) -> Vec<ToClient> {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m {
                out.push(wire::decode(&b).unwrap());
            }
        }
        out
    }

    #[test]
    fn a_state_reads_back_after_a_reopen() {
        let path = db("reopen");
        let c = [1, -1, 1];
        {
            let mut s = open(&path);
            stone(&mut s, &[c]);
            assert!(s.set_cell_state(c, Kind::Char, 5));
            s.flush().unwrap();
        }
        let s = open(&path);
        assert_eq!(s.world.state(c, Kind::Char), 5);
        assert_eq!(s.world.state_chunks(), vec![ChunkKey::of(c)]);
    }

    #[test]
    fn a_block_change_clears_its_states_and_their_row() {
        let path = db("clear");
        let c = [1, -1, 1];
        let mut s = open(&path);
        stone(&mut s, &[c]);
        assert!(s.set_cell_state(c, Kind::Char, 5));
        s.flush().unwrap();
        // what an accepted edit does: World::set clears the cell's states, and the chunk is dirty
        s.world.set(c, 2);
        s.dirty.insert(ChunkKey::of(c));
        assert_eq!(s.world.state(c, Kind::Char), 0);
        s.flush().unwrap();
        drop(s);
        let s = open(&path);
        assert!(s.world.state_chunks().is_empty(), "the row went with the block change");
    }

    #[test]
    fn a_state_change_reaches_each_player_once_and_not_one_who_cannot_see_it() {
        let path = db("broadcast");
        let mut s = open(&path);
        let (tx_all, mut rx_all) = mpsc::channel(64);
        s.join(1, tx_all, PROTOCOL, "All".into(), vec![], None, None, None);
        // a view standing over the cell's chunk, and one a hundred chunks away
        let view = View { centre: ChunkKey([0, 0, 0]), radius: 2, rings: 0, budget_kbps: 0 };
        let (tx_near, mut rx_near) = mpsc::channel(64);
        s.join(2, tx_near, PROTOCOL, "Near".into(), vec![], None, Some([1.0, -1.0, 1.0]), Some(view));
        let (tx_far, mut rx_far) = mpsc::channel(64);
        s.join(3, tx_far, PROTOCOL, "Far".into(), vec![], None, Some([3200.0, 0.0, 3200.0]), Some(view));
        drain(&mut rx_all);
        drain(&mut rx_near);
        drain(&mut rx_far);

        let c = [1, -1, 1];
        let change = StateChange { cell: c, kind: Kind::Char as u8, value: 5 };
        stone(&mut s, &[c]);
        assert!(s.set_cell_state(c, Kind::Char, 5));
        assert!(drain(&mut rx_all).is_empty(), "nothing is sent until the tick");
        s.broadcast_states();
        assert_eq!(drain(&mut rx_all), vec![ToClient::State(vec![change])]);
        assert_eq!(drain(&mut rx_near), vec![ToClient::State(vec![change])]);
        assert!(drain(&mut rx_far).is_empty(), "a player whose view is far off is not sent it");
        // a tick with nothing new sends nothing
        s.broadcast_states();
        assert!(drain(&mut rx_all).is_empty());
        assert!(drain(&mut rx_near).is_empty());
    }

    /// The changes in some `State` messages, in order; any other message is a failure.
    fn states_in(msgs: &[ToClient]) -> Vec<StateChange> {
        msgs.iter()
            .flat_map(|m| match m {
                ToClient::State(v) => v.clone(),
                m => panic!("{m:?}"),
            })
            .collect()
    }

    /// A block at each cell, so a state can go on it (states are on non-air blocks only).
    fn stone(s: &mut WorldState, cells: &[[i32; 3]]) {
        for &c in cells {
            s.world.set(c, 1);
            s.dirty.insert(ChunkKey::of(c));
        }
    }

    #[test]
    fn a_block_change_before_the_tick_sends_the_state_as_cleared() {
        let path = db("cleared-first");
        let c = [1, -1, 1];
        let mut s = open(&path);
        stone(&mut s, &[c]);
        assert!(s.set_cell_state(c, Kind::Char, 5));
        // the block changes before the tick: World::set clears the cell's states
        s.world.set(c, 2);
        s.dirty.insert(ChunkKey::of(c));
        let (tx, mut rx) = mpsc::channel(64);
        s.join(1, tx, PROTOCOL, "All".into(), vec![], None, None, None);
        drain(&mut rx);
        s.broadcast_states();
        let msgs = drain(&mut rx);
        let want = StateChange { cell: c, kind: Kind::Char as u8, value: 0 };
        assert_eq!(msgs, vec![ToClient::State(vec![want])], "sent at the value now, which is 0");
        // a client that holds the chunk reads 0 after it
        let mut view = vox_core::predict::View::default();
        view.confirmed.set(c, 2);
        view.state_changes(&states_in(&msgs));
        assert_eq!(view.confirmed.state(c, Kind::Char), 0);
    }

    #[test]
    fn a_tick_over_the_budget_sends_the_rest_on_the_next_tick() {
        let path = db("budget");
        let mut s = open(&path);
        let (tx, mut rx) = mpsc::channel(64);
        s.join(1, tx, PROTOCOL, "All".into(), vec![], None, None, None);
        drain(&mut rx);
        let n = STATE_PER_TICK as i32 + 10;
        let cells: Vec<[i32; 3]> = (0..n).map(|i| [i % 1024, -1, i / 1024]).collect();
        stone(&mut s, &cells);
        for &c in &cells {
            assert!(s.set_cell_state(c, Kind::Snow, 1));
        }
        s.broadcast_states();
        let first = states_in(&drain(&mut rx));
        assert_eq!(first.len(), STATE_PER_TICK, "the first tick takes its budget");
        s.broadcast_states();
        let second = states_in(&drain(&mut rx));
        assert_eq!(second.len(), 10, "the rest go on the next tick");
        s.broadcast_states();
        assert!(drain(&mut rx).is_empty(), "then nothing is left");
        // in cell order, each once: the first tick has the lowest cells
        let mut sorted = cells.clone();
        sorted.sort();
        let mut got: Vec<[i32; 3]> = first.iter().chain(&second).map(|ch| ch.cell).collect();
        assert_eq!(first.iter().map(|ch| ch.cell).collect::<Vec<_>>(), sorted[..STATE_PER_TICK].to_vec());
        got.sort();
        assert_eq!(got, sorted);
    }

    #[test]
    fn a_state_on_air_is_refused() {
        let path = db("air");
        let c = [1, -1, 1];
        let mut s = open(&path);
        assert!(!s.set_cell_state(c, Kind::Char, 5), "no block there: air");
        assert_eq!(s.world.state(c, Kind::Char), 0);
        assert!(s.pending_states.is_empty());
        assert!(s.state_dirty.is_empty());
        stone(&mut s, &[c]);
        assert!(s.set_cell_state(c, Kind::Char, 5), "a block there takes it");
    }

    #[test]
    fn a_no_op_set_is_refused_and_queues_nothing() {
        let path = db("noop");
        let c = [1, -1, 1];
        let mut s = open(&path);
        stone(&mut s, &[c]);
        assert!(s.set_cell_state(c, Kind::Char, 5));
        let (tx, mut rx) = mpsc::channel(64);
        s.join(1, tx, PROTOCOL, "All".into(), vec![], None, None, None);
        drain(&mut rx);
        // the first set goes out on the tick; then the queue is empty
        s.broadcast_states();
        assert_eq!(drain(&mut rx).len(), 1);
        assert!(!s.set_cell_state(c, Kind::Char, 5), "the same value again");
        assert!(s.pending_states.is_empty(), "nothing queued");
        // a second value before the tick is one key, sent once at the value then
        assert!(s.set_cell_state(c, Kind::Char, 6));
        assert!(s.set_cell_state(c, Kind::Char, 7));
        assert_eq!(s.pending_states.len(), 1);
        s.broadcast_states();
        assert_eq!(states_in(&drain(&mut rx)), vec![StateChange { cell: c, kind: Kind::Char as u8, value: 7 }]);
    }

    #[test]
    fn a_restore_clears_the_table_in_the_flush_that_commits_it() {
        let path = db("restore-flag");
        let c = [1, -1, 1];
        {
            let mut s = open(&path);
            stone(&mut s, &[c]);
            assert!(s.set_cell_state(c, Kind::Char, 5));
            s.flush().unwrap();
        }
        let mut s = open(&path);
        assert_eq!(s.world.state(c, Kind::Char), 5);
        // what a restore asks for: the table goes in the next flush, with nothing else changed
        s.clear_state_table = true;
        s.flush().unwrap();
        assert!(!s.clear_state_table, "cleared once the flush committed");
        let rows: i64 = s.db.query_row("SELECT COUNT(*) FROM chunk_state", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "the rows went with the flush");
    }

    #[test]
    fn a_state_row_for_a_chunk_with_no_blocks_is_left_out_on_open() {
        let path = db("orphan");
        drop(open(&path));
        let mut st = ChunkStates::new();
        st.set(0, Kind::Char, 3).unwrap();
        let c = Connection::open(&path).unwrap();
        c.execute("INSERT OR REPLACE INTO chunk_state(x, y, z, data) VALUES (9, 9, 9, ?1)", [st.encode()]).unwrap();
        drop(c);
        let s = open(&path);
        assert!(s.world.state_chunks().is_empty(), "no chunk, so nothing to put the state on");
    }
}

#[cfg(test)]
mod fire_tests {
    //! Fire on the world thread without a socket: what lights it, how a tick changes the world,
    //! what a reopen keeps, and what the plot rule and rain do. The air is pinned to dry (or to
    //! rain) with `sim_env_override`, so a test does not depend on the weather's floats.

    use super::*;
    use std::time::Duration;
    use vox_core::state::Kind;

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));

    /// A database file of its own for one test.
    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-fire-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    /// A world with the real palette and burn rules, in dry air.
    fn open(db: &str) -> WorldState {
        open_fire(db, true)
    }

    /// As `open`, with fire on or off.
    fn open_fire(db: &str, fire: bool) -> WorldState {
        let palette = vox_core::palette_names(BLOCKS).unwrap();
        let mut c = Config::new(db, palette);
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.fire = fire;
        let mut s = WorldState::open(c).unwrap();
        s.sim_env_override = Some(sim::Env::dry());
        s
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// A block at `cell`, put as an edit would (the chunk is dirty).
    fn put(s: &mut WorldState, cell: [i32; 3], block: u16) {
        s.world.set(cell, block);
        s.flora.invalidate_column(cell[0], cell[2]);
        s.dirty.insert(ChunkKey::of(cell));
    }

    /// A forest world for the plant tests: the Settings entity names the forest biome, a biome
    /// paint makes it forest over x and z -20..20 (a plant's seed needs a paint), and a grass floor
    /// at y 10 covers the same area, so plants root on it.
    fn forest_world(db: &str) -> WorldState {
        forest_of(db, 20)
    }

    /// As `forest_world`, over x and z `-r..r` blocks.
    fn forest_of(db: &str, r: i32) -> WorldState {
        let mut s = open(db);
        let grass = id(&s, "grass");
        for x in -r..r {
            for z in -r..r {
                put(&mut s, [x, 10, z], grass);
            }
        }
        let settings = Component::Settings(Settings { json: r#"{"biome":"forest"}"#.into() });
        let side = u16::try_from(2 * r).expect("a paint's size");
        let paint = Component::BiomePaint(vox_core::entity::BiomePaint { at: [-r, -r], size: [side, side], biome: "forest".into() });
        let seq = s.seq + 1;
        s.entities.put(seq, 0, "unit".into(), None, None, settings).expect("a settings entity");
        s.entities.put(seq + 1, 0, "unit".into(), None, None, paint).expect("a biome paint");
        s.seq = seq + 1;
        s.refresh_from_entities();
        s
    }

    /// The first plant the forest grows near the origin.
    fn first_plant(s: &mut WorldState) -> flora::Plant {
        for cx in -5..5 {
            for cz in -5..5 {
                let skips = s.rules.root_skips();
                if let Some(p) = s.flora.at_cell([cx, cz], &s.world, &s.cfg.palette, &skips).cloned() {
                    return p;
                }
            }
        }
        panic!("no plant near the origin");
    }

    /// A fire block placed beside the plant's first cell, lit by an igniter. Returns the plant's
    /// anchor and the fire's cell.
    fn light_beside(s: &mut WorldState, p: &flora::Plant) -> ([i32; 3], [i32; 3]) {
        let fire_cell = [p.cells[0][0] + 1, p.cells[0][1], p.cells[0][2]];
        let fire = id(s, "fire");
        put(s, fire_cell, fire);
        s.ignite_around(fire_cell, Some(7));
        (p.anchor, fire_cell)
    }

    #[test]
    fn a_fire_beside_a_plant_burns_it_to_char_on_its_anchor() {
        let path = db("plant-burns");
        let mut s = forest_world(&path);
        let p = first_plant(&mut s);
        let (anchor, _) = light_beside(&mut s, &p);
        assert_ne!(s.world.state(anchor, Kind::Burning), 0, "the plant beside the fire did not light");
        s.sim_run(200);
        assert_eq!(s.world.state(anchor, Kind::PlantChar), 255, "the plant did not burn out");
        assert_eq!(s.world.state(anchor, Kind::Burning), 0);
        assert!(s.fire.is_empty());
    }

    #[test]
    fn a_plant_fire_survives_a_reopen() {
        let path = db("plant-reopen");
        let (anchor, value);
        {
            let mut s = forest_world(&path);
            let p = first_plant(&mut s);
            let (a, _) = light_beside(&mut s, &p);
            s.sim_run(10);
            anchor = a;
            value = s.world.state(a, Kind::Burning);
            assert_ne!(value, 0);
            s.flush().unwrap();
        }
        let mut s = open(&path);
        assert_eq!(s.world.state(anchor, Kind::Burning), value, "the plant's fire was not kept");
        assert!(!s.fire.is_empty(), "the burning plant was not woken");
        s.sim_run(200);
        assert_eq!(s.world.state(anchor, Kind::PlantChar), 255, "the woken plant did not burn out");
    }

    #[test]
    fn a_fire_block_on_a_plant_root_keeps_the_plant() {
        let path = db("plant-root-fire");
        let mut s = forest_world(&path);
        let p = first_plant(&mut s);
        // the fire block takes the root's own cell: a root scan passes over it, as the clients do
        let root = [p.anchor[0], p.anchor[1] + 1, p.anchor[2]];
        let fire = id(&s, "fire");
        put(&mut s, root, fire);
        let skips = s.rules.root_skips();
        assert_eq!(s.flora.plant_at_anchor(p.anchor, &s.world, &s.cfg.palette, &skips).cloned(), Some(p), "the plant went under a fire block");
    }

    /// Timing: one tick over 256 burning plants (the forest's first 256 in a 40 x 40 cell area, or
    /// all of them when there are fewer), with the real flora. The limit is loose for a debug build.
    #[test]
    fn a_step_over_a_forest_of_burning_plants_is_quick() {
        let path = db("plant-timing");
        // a forest over 640 x 640 blocks: the 40 x 40 cells of the area are all inside it
        let mut s = forest_of(&path, 320);
        let mut found = Vec::new();
        for cx in -20..20 {
            for cz in -20..20 {
                let skips = s.rules.root_skips();
                if let Some(p) = s.flora.at_cell([cx, cz], &s.world, &s.cfg.palette, &skips).cloned() {
                    found.push((p.anchor, p.species));
                }
            }
        }
        let burning = found.iter().filter(|(_, sp)| sim::plant_burn(*sp).is_some()).count().min(256);
        assert!(burning > 0, "no plant in the area");
        for &(anchor, species) in found.iter().filter(|(_, sp)| sim::plant_burn(*sp).is_some()).take(burning) {
            let burn = sim::plant_burn(species).unwrap();
            let Some(sim::Change::Burning { cell, value }) = s.fire.ignite_plant(anchor, None, &s.world, &s.rules, burn, s.sim_tick, s.sim_seed) else {
                panic!("the plant at {anchor:?} did not light");
            };
            assert!(s.set_cell_state(cell, Kind::Burning, value), "{cell:?} refused");
        }
        let started = Instant::now();
        s.sim_run(1);
        let took = started.elapsed();
        eprintln!("one step, {burning} burning plants of {} in the area: {took:?} ({} burning after)", found.len(), s.fire.len());
        let limit = Duration::from_millis(if cfg!(debug_assertions) { 1500 } else { 100 });
        assert!(s.fire.len() >= burning, "the fire went out in one tick");
        assert!(took < limit, "one step over {burning} burning plants took {took:?}");
    }

    #[test]
    fn a_charred_plant_does_not_light_again() {
        let path = db("plant-charred");
        let mut s = forest_world(&path);
        let p = first_plant(&mut s);
        let (anchor, fire_cell) = light_beside(&mut s, &p);
        s.sim_run(200);
        assert_eq!(s.world.state(anchor, Kind::PlantChar), 255);
        s.ignite_around(fire_cell, Some(7));
        assert_eq!(s.world.state(anchor, Kind::Burning), 0, "a charred plant caught again");
        assert!(s.fire.is_empty());
    }

    #[test]
    fn a_fire_block_lights_the_log_by_it_and_the_fire_burns_its_leaves_to_air() {
        let path = db("ignite");
        let mut s = open(&path);
        let (fire, log, leaves) = (id(&s, "fire"), id(&s, "log"), id(&s, "leaves"));
        let (log_cell, fire_cell, leaves_cell) = ([0, 10, 0], [1, 10, 0], [0, 11, 0]);
        put(&mut s, log_cell, log);
        put(&mut s, leaves_cell, leaves);
        put(&mut s, fire_cell, fire);
        let (tx, mut rx) = mpsc::channel(4096);
        s.join(1, tx, PROTOCOL, "Ann".into(), vec![], None, None, None);
        while rx.try_recv().is_ok() {}

        s.ignite_around(fire_cell, Some(7));
        assert_ne!(s.world.state(log_cell, Kind::Burning), 0, "the log did not light");
        assert_eq!(s.world.get(fire_cell), fire, "the hearth is inert");
        // 400 ticks (200 s) is past the log's burn (120 ticks plus a little) and the leaves' (24)
        s.sim_run(400);

        assert_eq!(s.world.get(leaves_cell), 0, "the leaves did not burn away");
        assert_eq!(s.world.state(log_cell, Kind::Char), 255, "the log did not char");
        assert_eq!(s.world.state(log_cell, Kind::Burning), 0);
        assert!(s.fire.is_empty(), "fires still burning: {}", s.fire.len());
        assert!(s.log.iter().any(|e| e.2 == "fire" && e.4 == leaves_cell && e.6 == 0), "the leaves' burn is not logged as fire");
        // the fire's block changes went to the players as edits by the fire's own number
        let mut fire_edit = false;
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m
                && let Ok(ToClient::Edits(v)) = wire::decode(&b)
            {
                fire_edit |= v.iter().any(|a| a.player == wire::FIRE_PLAYER && a.cell == leaves_cell && a.block == 0);
            }
        }
        assert!(fire_edit, "no Applied edit by FIRE_PLAYER reached the player");
    }

    #[test]
    fn burning_fires_and_the_sim_tick_survive_a_reopen() {
        let path = db("reopen");
        let (log_cell, fire_cell) = ([0, 10, 0], [1, 10, 0]);
        let (tick, value);
        {
            let mut s = open(&path);
            let (fire, log) = (id(&s, "fire"), id(&s, "log"));
            put(&mut s, log_cell, log);
            put(&mut s, fire_cell, fire);
            s.ignite_around(fire_cell, None);
            s.sim_run(10);
            assert!(!s.fire.is_empty());
            tick = s.sim_tick;
            value = s.world.state(log_cell, Kind::Burning);
            assert_ne!(value, 0);
            s.flush().unwrap();
        }
        let mut s = open(&path);
        assert_eq!(s.sim_tick, tick, "the sim tick was not kept");
        assert_eq!(s.world.state(log_cell, Kind::Burning), value, "the fire's end was not kept");
        assert_eq!(s.fire.len(), 1, "the burning log was not woken");
        s.sim_run(5);
        assert_eq!(s.sim_tick, tick + 5);
        assert!(!s.fire.is_empty(), "the fire went out at once");
        assert_eq!(s.world.state(log_cell, Kind::Burning), value);
    }

    #[test]
    fn a_stall_runs_at_most_four_ticks_and_the_lost_time_is_not_owed() {
        let path = db("stall");
        let mut s = open(&path);
        // ten seconds behind: four ticks run, and the clock is set to now rather than kept behind
        s.sim_at = Instant::now().checked_sub(Duration::from_secs(10)).expect("a clock that far back");
        s.sim_step();
        assert_eq!(s.sim_tick, 4, "a stall ran more than four ticks");
        assert!(s.sim_at.elapsed() < Duration::from_millis(sim::TICK_MS), "the lost time is still owed");
        s.sim_step();
        assert_eq!(s.sim_tick, 4, "a tick ran straight after the catch-up");
        // the rule itself: whole ticks, capped; the time they take is what is paid
        let ms = Duration::from_millis;
        assert_eq!(sim_ticks_due(ms(1_200)), (2, ms(1_000)));
        assert_eq!(sim_ticks_due(ms(499)), (0, ms(0)));
        assert_eq!(sim_ticks_due(ms(2_000)), (4, ms(2_000)));
        assert_eq!(sim_ticks_due(Duration::from_secs(3_600)), (4, ms(2_000)));
    }

    #[test]
    fn a_saved_fire_is_put_out_when_the_world_opens_with_fire_off() {
        let path = db("fire-off-open");
        let (log_cell, fire_cell) = ([0, 10, 0], [1, 10, 0]);
        {
            let mut s = open(&path);
            let (fire, log) = (id(&s, "fire"), id(&s, "log"));
            put(&mut s, log_cell, log);
            put(&mut s, fire_cell, fire);
            s.ignite_around(fire_cell, None);
            assert_ne!(s.world.state(log_cell, Kind::Burning), 0, "the log did not light");
            s.flush().unwrap();
        }
        let s = open_fire(&path, false);
        assert!(s.fire.is_empty(), "a fire woke with fire off");
        assert_eq!(s.world.state(log_cell, Kind::Burning), 0, "the saved fire was not put out");
        assert_eq!(s.world.state(log_cell, Kind::Char), 0, "fire off charred the log");
        assert_eq!(s.world.get(log_cell), id(&s, "log"));
        drop(s);
        // the clearing was saved: a reopen with fire on finds nothing burning
        let s = open(&path);
        assert_eq!(s.world.state(log_cell, Kind::Burning), 0, "the clearing was not saved");
        assert!(s.fire.is_empty());
    }

    #[test]
    fn a_chunk_that_fire_changes_by_more_than_bulk_chunk_goes_out_whole() {
        let path = db("bulk");
        let mut s = open(&path);
        let leaves = id(&s, "leaves");
        // 1,024 leaves in the chunk at the origin, and 10 in the next chunk along x: all lit to end
        // at tick 1, so one tick burns them all to air
        let mut cells = Vec::new();
        for x in 0..32 {
            for z in 0..32 {
                cells.push([x, 10, z]);
            }
        }
        cells.extend((40..50).map(|x| [x, 10, 0]));
        for &c in &cells {
            put(&mut s, c, leaves);
            s.world.set_state(c, Kind::Burning, 1).unwrap();
            s.fire.wake(c, None);
        }
        let (tx, mut rx) = mpsc::channel(4096);
        s.join(1, tx, PROTOCOL, "Ann".into(), vec![], None, None, None);
        while rx.try_recv().is_ok() {}

        s.sim_run(1);
        assert!(cells.iter().all(|&c| s.world.get(c) == 0), "the leaves did not burn away");
        let (mut whole, mut fire_edits) = (Vec::new(), 0);
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m {
                match wire::decode(&b) {
                    Ok(ToClient::Chunk { key, .. }) => whole.push(key),
                    Ok(ToClient::Edits(v)) => fire_edits += v.iter().filter(|a| a.player == wire::FIRE_PLAYER).count(),
                    _ => {}
                }
            }
        }
        assert_eq!(whole, vec![ChunkKey::of([0, 10, 0])], "the big chunk did not go out whole alone");
        assert_eq!(fire_edits, 10, "the small chunk's fire edits did not go out one by one");
    }

    #[test]
    fn with_fire_off_nothing_lights_and_the_clock_does_nothing() {
        let path = db("off");
        let mut s = open(&path);
        s.cfg.fire = false;
        let (fire, log) = (id(&s, "fire"), id(&s, "log"));
        put(&mut s, [0, 10, 0], log);
        put(&mut s, [1, 10, 0], fire);
        s.ignite_around([1, 10, 0], None);
        assert!(s.fire.is_empty());
        assert_eq!(s.world.state([0, 10, 0], Kind::Burning), 0);
        s.sim_step();
        assert_eq!(s.sim_tick, 0, "a tick ran with fire off");
        assert_eq!(s.world.get([0, 10, 0]), log);
    }

    #[test]
    fn fire_does_not_light_a_plot_its_igniter_cannot_build_in() {
        let path = db("plot");
        let mut s = open(&path);
        let (fire, log) = (id(&s, "fire"), id(&s, "log"));
        // account 2 builds in the plot; account 1 places a fire just outside its edge
        s.plots = vec![Plot { x0: 0, z0: 0, x1: 10, z1: 10, builders: vec![2] }];
        put(&mut s, [0, 10, 5], log);
        put(&mut s, [-1, 10, 5], fire);
        s.ignite_around([-1, 10, 5], Some(1));
        assert_eq!(s.world.state([0, 10, 5], Kind::Burning), 0, "lit by a stranger");
        assert!(s.fire.is_empty());
        // the builder may light it
        s.ignite_around([-1, 10, 5], Some(2));
        assert_ne!(s.world.state([0, 10, 5], Kind::Burning), 0, "not lit by a builder");
    }

    #[test]
    fn rain_puts_out_an_exposed_fire_and_a_charred_block_does_not_catch_again() {
        let path = db("rain");
        let mut s = open(&path);
        let (fire, log) = (id(&s, "fire"), id(&s, "log"));
        let log_cell = [0, 10, 0];
        s.sim_env_override = Some(sim::Env { rain_tenths: 50, ..sim::Env::dry() });
        put(&mut s, log_cell, log);
        put(&mut s, [1, 10, 0], fire);
        s.ignite_around([1, 10, 0], None);
        assert!(!s.fire.is_empty());
        s.sim_run(200);
        assert!(s.fire.is_empty(), "the rain did not put it out");
        assert_eq!(s.world.get(log_cell), log, "the log is still there");
        assert_eq!(s.world.state(log_cell, Kind::Char), 128, "the rain's char");
        // the wet log is charred: a fire beside it does not take it again
        s.ignite_around([1, 10, 0], None);
        assert!(s.fire.is_empty());
        assert_eq!(s.world.state(log_cell, Kind::Burning), 0);
    }
}

#[cfg(test)]
mod snow_tests {
    //! Snow on the world thread without a socket: what cold snowfall builds on a leaf, what a
    //! reopen keeps, what an edit clears, what a fire takes away, and what `--snow off` does. The
    //! air is pinned with `sim_env_override`, so a test does not depend on the weather's floats.

    use super::*;
    use vox_core::state::Kind;

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));

    /// A database file of its own for one test.
    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-snow-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    /// A world with the real palette and no weather of its own.
    fn open(db: &str, snow: bool) -> WorldState {
        let palette = vox_core::palette_names(BLOCKS).unwrap();
        let mut c = Config::new(db, palette);
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.snow = snow;
        WorldState::open(c).unwrap()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// A block at `cell`, put as an edit would (the chunk is dirty).
    fn put(s: &mut WorldState, cell: [i32; 3], block: u16) {
        s.world.set(cell, block);
        s.flora.invalidate_column(cell[0], cell[2]);
        s.dirty.insert(ChunkKey::of(cell));
    }

    /// Cold snowfall over open ground.
    fn snowfall() -> sim::Env {
        sim::Env { temp_dc: -50, humidity: 90, wind_dms: [0, 0], rain_tenths: 30, snowing: true }
    }

    /// A leaf with nothing above it: its top is open to the snow.
    const LEAF: [i32; 3] = [4, 10, 4];

    #[test]
    fn a_leaf_under_open_sky_gains_snow_in_cold_snowfall_and_keeps_it() {
        let path = db("gain");
        {
            let mut s = open(&path, true);
            let leaves = id(&s, "leaves");
            put(&mut s, LEAF, leaves);
            s.sim_env_override = Some(snowfall());
            s.sim_run(200);
            assert_eq!(s.world.state(LEAF, Kind::Snow), 10, "snow did not reach the leaf's hold of 10");
            s.flush().unwrap();
        }
        let s = open(&path, true);
        assert_eq!(s.world.state(LEAF, Kind::Snow), 10, "the snow did not survive a reopen");
    }

    #[test]
    fn an_edit_clears_the_snow_on_its_block() {
        let path = db("edit");
        let mut s = open(&path, true);
        let (leaves, stone) = (id(&s, "leaves"), id(&s, "stone"));
        put(&mut s, LEAF, leaves);
        s.world.set_state(LEAF, Kind::Snow, 6).unwrap();
        s.world.edit(LEAF, stone).unwrap();
        assert_eq!(s.world.state(LEAF, Kind::Snow), 0, "a new block kept the old block's snow");
    }

    #[test]
    fn snow_needs_the_flag_and_weather() {
        let path = db("off");
        let mut s = open(&path, false);
        let leaves = id(&s, "leaves");
        put(&mut s, LEAF, leaves);
        s.sim_env_override = Some(snowfall());
        s.sim_run(200);
        assert_eq!(s.world.state(LEAF, Kind::Snow), 0, "snow made with --snow off");
        assert!(s.world.states(ChunkKey::of(LEAF)).is_none());

        // on, but no weather at all (orbit): nothing is made either. The world is given no
        // weather here, so the case is not the default one (which has weather)
        let mut s = open(&db("noweather"), true);
        assert!(s.weather.is_some(), "the test world starts with weather");
        s.weather = None;
        put(&mut s, LEAF, leaves);
        s.sim_run(200);
        assert_eq!(s.world.state(LEAF, Kind::Snow), 0, "snow made in a world with no weather");
    }

    #[test]
    fn a_block_that_catches_fire_loses_its_snow() {
        let path = db("kindle");
        let mut s = open(&path, true);
        let (leaves, fire) = (id(&s, "leaves"), id(&s, "fire"));
        put(&mut s, LEAF, leaves);
        s.world.set_state(LEAF, Kind::Snow, 6).unwrap();
        let lit = [4, 10, 5];
        put(&mut s, lit, fire);
        s.ignite_around(lit, None);
        assert_ne!(s.world.state(LEAF, Kind::Burning), 0, "the leaf did not catch");
        assert_eq!(s.world.state(LEAF, Kind::Snow), 0, "a burning block kept its snow");

        // snow keeps falling on the burning leaf. At 0.3 mm/h it does not rain the fire out (that
        // takes 0.5 mm/h), so the leaf burns on, and the sweep must not give it snow back
        s.sim_env_override = Some(sim::Env { temp_dc: -50, humidity: 90, wind_dms: [0, 0], rain_tenths: 3, snowing: true });
        for _ in 0..5 {
            s.sim_run(1);
            assert_ne!(s.world.state(LEAF, Kind::Burning), 0, "the leaf stopped burning in the test");
            assert_eq!(s.world.state(LEAF, Kind::Snow), 0, "a burning block gained snow");
        }
    }

    /// A forest over x and z -96..96 with a grass floor at y 10, as fire's forest tests build it
    /// (theirs is smaller): plants root on the grass. Wide, so the forest's cover (a grass tuft is
    /// a small share of it) is in the cells the tests look at.
    fn forest(s: &mut WorldState) {
        let grass = id(s, "grass");
        for x in -96..96 {
            for z in -96..96 {
                put(s, [x, 10, z], grass);
            }
        }
        let settings = Component::Settings(Settings { json: r#"{"biome":"forest"}"#.into() });
        let paint = Component::BiomePaint(vox_core::entity::BiomePaint { at: [-96, -96], size: [192, 192], biome: "forest".into() });
        let seq = s.seq + 1;
        s.entities.put(seq, 0, "unit".into(), None, None, settings).expect("a settings entity");
        s.entities.put(seq + 1, 0, "unit".into(), None, None, paint).expect("a biome paint");
        s.seq = seq + 1;
        s.refresh_from_entities();
    }

    /// The plants the forest grows in the 4 m cells near the origin (the grass floor's cells).
    fn plants_near_origin(s: &mut WorldState) -> Vec<flora::Plant> {
        let mut out = Vec::new();
        for cx in -6..6 {
            for cz in -6..6 {
                let skips = s.rules.root_skips();
                out.extend(s.flora.at_cell([cx, cz], &s.world, &s.cfg.palette, &skips).cloned());
            }
        }
        out
    }

    #[test]
    fn a_tree_takes_snow_on_its_ground_and_a_shrub_does_not() {
        use vox_art::grow::Species;
        let path = db("plant-anchors");
        let mut s = open(&path, true);
        forest(&mut s);
        let found = plants_near_origin(&mut s);
        let tree = found.iter().find(|p| snow::snow_plant(p.species)).expect("no tree near the origin").clone();
        // the forest grows shrubs (its ground cover that is not a tree); it grows no grass tuft here
        let shrub = found.iter().find(|p| p.species == Species::Shrub).expect("no shrub near the origin").clone();
        s.sim_env_override = Some(snowfall());
        s.sim_run(200);
        assert_eq!(s.world.state(tree.anchor, Kind::Snow), 10, "a tree's ground took no snow");
        assert_eq!(s.world.state(shrub.anchor, Kind::Snow), 0, "a shrub's ground took snow");
    }

    #[test]
    fn a_plant_whose_ground_is_dug_out_takes_no_snow() {
        let path = db("plant-dug");
        let mut s = open(&path, true);
        forest(&mut s);
        let tree = plants_near_origin(&mut s).into_iter().find(|p| snow::snow_plant(p.species)).expect("no tree near the origin");
        put(&mut s, tree.anchor, 0);
        s.sim_env_override = Some(snowfall());
        s.sim_run(50);
        assert_eq!(s.world.state(tree.anchor, Kind::Snow), 0, "an air anchor took snow");
    }
}

#[cfg(test)]
mod wet_tests {
    //! Wetness on the world thread without a socket: rain wets an open top and not a covered one,
    //! `--wet off` makes none, and a chunk at its state cap refuses wetness and counts the refusals.
    //! The air is pinned with `sim_env_override`, as the snow tests pin theirs.

    use super::*;
    use vox_core::state::Kind;

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));

    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-wet-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    /// A world with the real palette and no weather of its own; `wet` is `--wet on|off`.
    fn open(name: &str, wet: bool) -> WorldState {
        let palette = vox_core::palette_names(BLOCKS).unwrap();
        let mut c = Config::new(db(name), palette);
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.wet = wet;
        WorldState::open(c).unwrap()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// Rain at 3 mm/h over air at 10 C.
    fn rain() -> sim::Env {
        sim::Env { temp_dc: 100, humidity: 90, wind_dms: [0, 0], rain_tenths: 30, snowing: false }
    }

    /// A sand block at `cell` with nothing above it: an open top.
    const TOP: [i32; 3] = [4, 10, 4];

    #[test]
    fn rain_wets_an_open_top_and_no_top_under_a_block() {
        let mut s = open("rain", true);
        let (sand, stone) = (id(&s, "sand"), id(&s, "stone"));
        s.world.set(TOP, sand);
        // the same sand with stone above it: covered, so it stays dry
        let covered = [9, 10, 9];
        s.world.set(covered, sand);
        s.world.set([9, 11, 9], stone);
        s.sim_env_override = Some(rain());
        s.sim_run(200);
        assert!(s.world.state(TOP, Kind::Wet) > 0, "rain did not wet an open top");
        assert_eq!(s.world.state(covered, Kind::Wet), 0, "rain wetted a covered top");
    }

    #[test]
    fn wet_off_makes_no_wetness() {
        let mut s = open("off", false);
        let sand = id(&s, "sand");
        s.world.set(TOP, sand);
        s.sim_env_override = Some(rain());
        s.sim_run(200);
        assert_eq!(s.world.state(TOP, Kind::Wet), 0, "wetness made with --wet off");
        assert!(s.world.states(ChunkKey::of(TOP)).is_none());
    }

    #[test]
    fn a_full_chunk_refuses_wetness_and_counts_the_refusals() {
        let mut s = open("full", true);
        let (stone, sand) = (id(&s, "stone"), id(&s, "sand"));
        // 16 layers of stone fill 16384 cells of chunk 0; 4096 of them get a `Char` state, which is
        // the cap, so no cell of the chunk can take a `Wet` state
        for y in 0..16 {
            for z in 0..32 {
                for x in 0..32 {
                    s.world.set([x, y, z], stone);
                }
            }
        }
        let mut n = 0;
        'fill: for y in 0..16 {
            for z in 0..32 {
                for x in 0..32 {
                    if s.world.set_state([x, y, z], Kind::Char, 1).is_err() {
                        break 'fill;
                    }
                    n += 1;
                }
            }
        }
        assert_eq!(n, 4096, "the chunk did not fill to its cap");
        // an open sand top in the same chunk, above the stone
        let top = [1, 20, 1];
        s.world.set(top, sand);
        s.sim_env_override = Some(rain());
        s.sim_run(60);
        assert_eq!(s.world.state(top, Kind::Wet), 0, "a full chunk took new wetness");
        assert!(s.wet_refused > 0, "the refused wetness was not counted");
        assert!(s.world.states(ChunkKey::of(top)).unwrap().len() <= 4096);
    }
}

#[cfg(test)]
mod palette_tests {
    //! A saved world keeps its ids. The chunks store palette ids, so the palette a world was made
    //! with is the one it reopens with: a name a later palette lists in another place does not
    //! move the ids the world already has, and new names are added at the end.

    use super::*;

    /// A database file of its own for one test.
    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-palette-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    fn open(db: &str, palette: &[&str]) -> WorldState {
        let mut c = Config::new(db, palette.iter().map(|n| n.to_string()).collect());
        c.name = "unit".into();
        WorldState::open(c).unwrap()
    }

    #[test]
    fn palette_keeps_stored_order() {
        let path = db("palette-order");
        let cell = [1, -1, 1];
        {
            let mut s = open(&path, &["stone", "dirt"]);
            s.world.set(cell, 1);
            s.dirty.insert(ChunkKey::of(cell));
            s.flush().unwrap();
        }
        // the code now lists the names in another order, with a new one at the end
        let s = open(&path, &["dirt", "stone", "glass"]);
        assert_eq!(s.cfg.palette, ["stone", "dirt", "glass"]);
        assert_eq!(s.world.get(cell), 1);
        assert_eq!(s.cfg.palette[usize::from(s.world.get(cell)) - 1], "stone");
    }

    #[test]
    fn far_classes_follow_the_stored_palette() {
        const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));
        const SHAPES: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/shapes.json"));
        let fresh = vox_core::palette_names_with(BLOCKS, SHAPES).unwrap();
        let bases = vox_core::palette_names(BLOCKS).unwrap();
        // the first planks variant the code lists (a slab), which the old world had and planks did not
        let variant = fresh
            .iter()
            .find(|n| vox_core::shape::base_of_any(n, &bases) == Some("planks"))
            .unwrap()
            .clone();
        let path = db("palette-far");
        {
            let mut s = open(&path, &["stone", variant.as_str()]);
            let cell = [1, -1, 1];
            s.world.set(cell, 1);
            s.dirty.insert(ChunkKey::of(cell));
            s.flush().unwrap();
        }
        // the open the server does: the classes come from the fresh palette, as main builds them
        let mut c = Config::new(&path, fresh.clone());
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.far_classes = vox_core::octree::Classes::from_palette(&fresh, BLOCKS).unwrap();
        let s = WorldState::open(c).unwrap();
        assert_eq!(s.cfg.palette[1], variant, "the stored order holds");
        let at = |name: &str| s.cfg.palette.iter().position(|n| n == name).unwrap() as u16 + 1;
        let fresh_at = fresh.iter().position(|n| n == "planks").unwrap() as u16 + 1;
        assert_ne!(at("planks"), fresh_at, "the two palettes must put planks at different ids");
        assert_eq!(s.cfg.far_classes.base(2), at("planks"), "the variant counts as its base in this world");
    }
}

#[cfg(test)]
mod circuit_tests {
    //! The circuit's tick without a socket (block-catalogue.md §8): a generator, conductors and a
    //! sink charge in one tick; a door panel sink opens while it is charged and shuts when it is not;
    //! the circuit runs with fire, snow and wetness off; a source that goes clears what it charged,
    //! through wet cells too; the cap bounds the charges a tick sets; and 600 ticks with one seed give
    //! the same states twice. Each world gets its own rules, from `PARTS`.

    use super::*;
    use vox_core::state::Kind;

    /// The test palette: the parts, a plain block (`stone`, which conducts only when wet), and both
    /// states of an oak door panel facing north.
    const PALETTE: [&str; 8] = ["gen", "wire", "lamp", "stone", "oak_door_n_shut_low", "oak_door_n_open_low", "relay", "inverter"];

    /// The test rules: a generator, a conductor, a sink lamp, the two door panels (both sinks, so a
    /// door stays on the list whichever way it swings), and a relay that passes on after two ticks.
    const PARTS: &str = r#"{"version": 1, "conducts_tag": "conducts", "parts": [
        {"name": "gen", "kind": "generator"},
        {"name": "wire", "kind": "conductor"},
        {"name": "lamp", "kind": "sink"},
        {"name": "oak_door_n_shut_low", "kind": "sink"},
        {"name": "oak_door_n_open_low", "kind": "sink"},
        {"name": "relay", "kind": "relay", "delay": 2, "facing": "+x"},
        {"name": "inverter", "kind": "inverter", "facing": "+x"}
    ]}"#;

    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-circuit-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    /// A world with the test rules; `live` sets `--fire`, `--snow` and `--wet` together.
    fn open_with(name: &str, live: bool) -> WorldState {
        open_path(&db(name), live)
    }

    /// The world at `path` with the test rules, opened as it is (a reopen keeps what was saved).
    fn open_path(path: &str, live: bool) -> WorldState {
        let mut c = Config::new(path.to_string(), PALETTE.iter().map(|n| n.to_string()).collect());
        c.name = "unit".into();
        c.circuits_json = Some(PARTS.into());
        c.fire = live;
        c.snow = live;
        c.wet = live;
        WorldState::open(c).unwrap()
    }

    /// Everything waiting in a player's channel, decoded.
    fn drain(rx: &mut mpsc::Receiver<Message>) -> Vec<ToClient> {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m {
                out.push(wire::decode(&b).unwrap());
            }
        }
        out
    }

    /// The state changes in some messages; other kinds of message are skipped.
    fn sent_states(msgs: &[ToClient]) -> Vec<StateChange> {
        msgs.iter()
            .filter_map(|m| match m {
                ToClient::State(v) => Some(v.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    fn put(s: &mut WorldState, c: [i32; 3], name: &str) {
        let b = id(s, name);
        s.world.set(c, b);
    }

    fn charged(s: &WorldState, c: [i32; 3]) -> u16 {
        s.world.state(c, Kind::Charged)
    }

    /// A generator at `(0, 0, z)`, three wires along x, and a lamp at the end; returns the lamp.
    fn lamp_row(s: &mut WorldState, z: i32) -> [i32; 3] {
        put(s, [0, 0, z], "gen");
        for x in 1..=3 {
            put(s, [x, 0, z], "wire");
        }
        put(s, [4, 0, z], "lamp");
        [4, 0, z]
    }

    #[test]
    fn circuit_generator_wires_and_a_sink_charge_in_one_tick() {
        let mut s = open_with("charge", true);
        let lamp = lamp_row(&mut s, 0);
        s.sim_run(1);
        assert_eq!(charged(&s, [1, 0, 0]), 14, "the first wire is one less than the generator");
        assert_eq!(charged(&s, [3, 0, 0]), 12);
        assert_eq!(charged(&s, lamp), 11, "the lamp is charged after one tick");
    }

    #[test]
    fn circuit_door_sink_opens_when_charged_and_stays_open() {
        let mut s = open_with("door", true);
        put(&mut s, [0, 0, 10], "gen");
        put(&mut s, [1, 0, 10], "wire");
        put(&mut s, [2, 0, 10], "oak_door_n_shut_low");
        let door = [2, 0, 10];
        let (shut, open) = (id(&s, "oak_door_n_shut_low"), id(&s, "oak_door_n_open_low"));
        s.sim_run(1);
        assert_eq!(s.world.get(door), open, "a charged door opens");
        assert_eq!(charged(&s, door), 13, "the door keeps its charge through the swap");
        assert!(s.log.iter().any(|e| e.2 == "circuit"), "the swap is logged as a circuit edit");
        s.sim_run(5);
        assert_eq!(s.world.get(door), open, "the door stays open while it is charged");
        s.world.set([0, 0, 10], 0);
        s.sim_run(1);
        assert_eq!(s.world.get(door), shut, "the door shuts once its charge is gone");
        assert_eq!(charged(&s, door), 0);
    }

    #[test]
    fn circuit_runs_with_fire_snow_and_wet_off() {
        let mut s = open_with("alone", false);
        let lamp = lamp_row(&mut s, 0);
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 11, "the circuit ran with fire, snow and wetness off");
    }

    #[test]
    fn circuit_source_removed_clears_every_charge_through_wet_cells() {
        let mut s = open_with("clear", false);
        put(&mut s, [0, 0, 20], "gen");
        put(&mut s, [1, 0, 20], "wire");
        for x in [2, 3] {
            put(&mut s, [x, 0, 20], "stone");
            s.world.set_state([x, 0, 20], Kind::Wet, 4).unwrap();
        }
        put(&mut s, [4, 0, 20], "lamp");
        s.sim_run(1);
        assert_eq!(charged(&s, [4, 0, 20]), 11, "the charge goes through the wet stone");
        s.world.set([0, 0, 20], 0);
        s.sim_run(1);
        for x in 1..=4 {
            assert_eq!(charged(&s, [x, 0, 20]), 0, "the cell at x={x} keeps its charge after the source went");
        }
    }

    #[test]
    fn circuit_cap_sets_at_most_cap_charges_a_tick() {
        let mut s = open_with("cap", false);
        s.cfg.circuit_cap = 2;
        put(&mut s, [0, 0, 30], "gen");
        for x in 1..=5 {
            put(&mut s, [x, 0, 30], "wire");
        }
        let cells: Vec<[i32; 3]> = (0..=5).map(|x| [x, 0, 30]).collect();
        let lit = |s: &WorldState| cells.iter().filter(|c| charged(s, **c) > 0).count();
        s.sim_run(1);
        assert_eq!(lit(&s), 2, "two charges a tick, in cell order");
        s.sim_run(10);
        assert_eq!(lit(&s), 6, "the rest are set on later ticks");
    }

    /// A generator, a wire, a relay, a wire and a lamp in a row, with fire, snow and wetness on.
    fn busy(name: &str) -> WorldState {
        let mut s = open_with(name, true);
        put(&mut s, [0, 0, 50], "gen");
        put(&mut s, [1, 0, 50], "wire");
        put(&mut s, [2, 0, 50], "relay");
        put(&mut s, [3, 0, 50], "wire");
        put(&mut s, [4, 0, 50], "lamp");
        s
    }

    /// Every chunk's states, encoded, in chunk order.
    fn state_bytes(s: &WorldState) -> Vec<(ChunkKey, Vec<u8>)> {
        let mut keys = s.world.state_chunks();
        keys.sort();
        keys.into_iter().map(|k| (k, s.world.states(k).unwrap().encode())).collect()
    }

    #[test]
    fn circuit_600_ticks_with_one_seed_give_the_same_states() {
        let mut a = busy("det-a");
        let mut b = busy("det-b");
        a.sim_run(600);
        b.sim_run(600);
        assert!(charged(&a, [4, 0, 50]) > 0, "the lamp is lit after 600 ticks");
        assert_eq!(state_bytes(&a), state_bytes(&b));
    }

    #[test]
    fn circuit_reopen_clears_the_charge_until_the_first_tick() {
        let path = db("reopen-charge");
        let lamp = {
            let mut s = open_path(&path, false);
            let lamp = lamp_row(&mut s, 0);
            s.sim_run(1);
            assert_eq!(charged(&s, lamp), 11);
            s.dirty.extend(s.world.keys());
            s.flush().unwrap();
            let stored: i64 = s.db.query_row("SELECT COUNT(*) FROM chunk_state", [], |r| r.get(0)).unwrap();
            assert!(stored > 0, "the charge was saved with the world");
            lamp
        };
        let mut s = open_path(&path, false);
        assert_eq!(charged(&s, lamp), 0, "no charge before the first tick");
        assert_eq!(charged(&s, [1, 0, 0]), 0);
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 11, "the first tick solves from the generator again");
        assert_eq!(charged(&s, [1, 0, 0]), 14);
    }

    #[test]
    fn circuit_clock_of_inverters_runs_again_after_a_reopen() {
        let path = db("reopen-clock");
        // an inverter facing +x, its output wire looping round to its input: a clock
        let build = |s: &mut WorldState| {
            put(s, [0, 0, 0], "inverter");
            for c in [[1, 0, 0], [1, 0, 1], [0, 0, 1], [-1, 0, 1], [-1, 0, 0]] {
                put(s, c, "wire");
            }
        };
        // over six ticks: whether the front wire was charged at some tick, and whether it was not
        let front = [1, 0, 0];
        let swings = |s: &mut WorldState| -> (bool, bool) {
            let (mut on, mut off) = (false, false);
            for _ in 0..6 {
                s.sim_run(1);
                if charged(s, front) > 0 {
                    on = true;
                } else {
                    off = true;
                }
            }
            (on, off)
        };
        {
            let mut s = open_path(&path, false);
            build(&mut s);
            assert_eq!(swings(&mut s), (true, true), "the clock runs");
            s.dirty.extend(s.world.keys());
            s.flush().unwrap();
        }
        let mut s = open_path(&path, false);
        assert_eq!(charged(&s, front), 0);
        assert_eq!(swings(&mut s), (true, true), "the clock runs again after the reopen");
    }

    #[test]
    fn state_per_tick_a_big_charge_arrives_over_several_ticks() {
        let mut s = open_with("state_per_tick", false);
        let (tx, mut rx) = mpsc::channel(4096);
        s.join(1, tx, PROTOCOL, "All".into(), vec![], None, None, None);
        drain(&mut rx);
        // a cube of wire, 29 cells a side, with a generator at its centre. The charge reaches every
        // cell within 14 steps of it: 1 + the sum of (4k^2 + 2) for k = 1..=14, which is 4089 cells,
        // more than one tick's `STATE_PER_TICK`.
        for x in 0..29 {
            for y in 0..29 {
                for z in 0..29 {
                    put(&mut s, [x, y, z], "wire");
                }
            }
        }
        put(&mut s, [14, 14, 14], "gen");
        s.sim_run(1);
        let mut lit = Vec::new();
        for x in 0..29 {
            for y in 0..29 {
                for z in 0..29 {
                    if charged(&s, [x, y, z]) > 0 {
                        lit.push([x, y, z]);
                    }
                }
            }
        }
        assert_eq!(lit.len(), 4089);
        assert!(lit.len() > STATE_PER_TICK);
        let mut ticks: Vec<Vec<StateChange>> = Vec::new();
        loop {
            s.broadcast_states();
            let got = sent_states(&drain(&mut rx));
            if got.is_empty() {
                break;
            }
            ticks.push(got);
        }
        assert_eq!(ticks.len(), lit.len().div_ceil(STATE_PER_TICK), "sent over several ticks");
        assert_eq!(ticks[0].len(), STATE_PER_TICK, "the first tick takes its budget");
        let mut sent: Vec<[i32; 3]> = ticks.iter().flatten().map(|ch| ch.cell).collect();
        assert!(ticks.iter().flatten().all(|ch| ch.kind == Kind::Charged as u8 && ch.value > 0), "each is a charge, at its value");
        assert_eq!(sent.len(), lit.len(), "each cell is sent once");
        sent.sort();
        lit.sort();
        assert_eq!(sent, lit, "every charged cell arrives");
    }

    #[test]
    fn charged_chunk_full_stops_the_wire_and_notes_once() {
        use vox_core::state::MAX_STATES_PER_CHUNK;
        let mut s = open_with("charged_chunk_full", false);
        // a generator, three wires and a lamp in a row, all in chunk 0
        put(&mut s, [0, 0, 0], "gen");
        for x in 1..=3 {
            put(&mut s, [x, 0, 0], "wire");
        }
        put(&mut s, [4, 0, 0], "lamp");
        // chunk 0 is filled with Char states on cells off the wire, leaving two slots free
        let fill: Vec<[i32; 3]> = (28..32)
            .flat_map(|z| (0..32).flat_map(move |y| (0..32).map(move |x| [x, y, z])))
            .take(MAX_STATES_PER_CHUNK - 2)
            .collect();
        for c in &fill {
            s.world.set_state(*c, Kind::Char, 1).unwrap();
        }
        let chunk = ChunkKey::of([0, 0, 0]);
        assert_eq!(s.world.states(chunk).map(|t| t.len()), Some(MAX_STATES_PER_CHUNK - 2));
        s.sim_run(1);
        // the first two cells in cell order take their charge; the rest are refused, without a panic
        assert_eq!(charged(&s, [0, 0, 0]), 15);
        assert_eq!(charged(&s, [1, 0, 0]), 14);
        for c in [[2, 0, 0], [3, 0, 0], [4, 0, 0]] {
            assert_eq!(charged(&s, c), 0, "{c:?} is past the full chunk");
        }
        assert_eq!(s.world.states(chunk).unwrap().len(), MAX_STATES_PER_CHUNK);
        assert!(s.circuit_noted, "the refusal is noted");
        assert_eq!(s.circuit_refused, 3);
        s.sim_run(5);
        assert_eq!(s.circuit_refused, 3 * 6, "the solver offers the refused cells again each tick");
        assert_eq!(s.world.states(chunk).unwrap().len(), MAX_STATES_PER_CHUNK);
    }
}
