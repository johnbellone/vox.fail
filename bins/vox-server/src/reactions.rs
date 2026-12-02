//! Reactions: the rows of `data/reactions.json` (magma meets water, snow melts, ice melts, charge
//! ignites), run once per sim tick after the circuits. `vox_core::reaction` reads and checks the
//! rows. This module decides what they do and returns the changes; `world.rs` applies them, as it
//! applies fire's and the circuit's. The design is docs/design/block-catalogue.md, section 9 and
//! steps P8.3 to P8.7.
//!
//! The awake set: a cell is examined only while it is awake. A cell wakes when it or one of its
//! six neighbours changes (a block or a state), and it sleeps once it is examined with no row's
//! conditions holding. A row whose conditions hold but whose roll fails keeps its cell awake, so a
//! melt with a chance of 64 gets its turns on later ticks instead of sleeping after one miss.
//!
//! Determinism: every decision reads the world as it was at the start of the tick, the rows are
//! tried in file order, and the rolls are `sim::roll`, so the same seed and world give the same
//! changes. A cell whose target another change of the same tick already touched waits for a later
//! tick.

use std::collections::{BTreeSet, HashSet};
use std::ops::Bound::{Excluded, Unbounded};

use vox_core::reaction::{On, Outcome, Pred, Row, Table, Where, matches};
use vox_core::state::Kind;
use vox_core::world::{Cell, World};

use crate::sim::{self, Fire, Rules};

/// Most cells the awake set holds. A wake past this drops the largest cells first (so the same
/// sequence of changes always keeps the same cells). A dropped cell wakes again on its next change.
/// The bound keeps the set's memory fixed; `--reaction-cap` bounds the work per tick.
pub const MAX_AWAKE: usize = 65_536;

/// The six faces.
const FACES: [[i32; 3]; 6] = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];
/// The ten cells of a `ten` check: the same offsets as fire's `REACH` in `sim.rs`.
const TEN: [[i32; 3]; 10] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
    [1, 1, 0],
    [-1, 1, 0],
    [0, 1, 1],
    [0, 1, -1],
];

/// What `step` reads: the world, the palette (block `n` is `palette[n - 1]`; 0 is air), the block
/// rules and the checked table.
pub struct View<'a> {
    pub world: &'a World,
    pub palette: &'a [String],
    pub rules: &'a Rules,
    pub table: &'a Table,
}

/// One change a reaction makes. `world.rs` applies it: a block as an edit under
/// `wire::REACTION_PLAYER` (logged "reaction"), a state as a state, an ignite as fire's `kindle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Block { cell: Cell, block: u16 },
    State { cell: Cell, kind: Kind, value: u16 },
    Ignite { cell: Cell, value: u16 },
}

/// The awake set and the rotating window over it.
#[derive(Clone, Debug, Default)]
pub struct Reactions {
    awake: BTreeSet<Cell>,
    /// the last cell a window examined; the next window starts after it
    window: Option<Cell>,
}

impl Reactions {
    /// No cell is awake: a tick then examines nothing.
    pub fn is_empty(&self) -> bool {
        self.awake.is_empty()
    }

    /// Wake `cell` and its six neighbours. Past `MAX_AWAKE` the largest cells are dropped.
    pub fn wake(&mut self, cell: Cell) {
        self.awake.insert(cell);
        for d in FACES {
            self.awake.insert(offset(cell, d));
        }
        while self.awake.len() > MAX_AWAKE {
            self.awake.pop_last();
        }
    }

    /// The next `cap` awake cells in cell order, after the last window's end and wrapping to the
    /// start. Every awake cell is returned within `len / cap` windows if the set does not change.
    fn next_window(&mut self, cap: usize) -> Vec<Cell> {
        let cells: Vec<Cell> = match self.window {
            None => self.awake.iter().take(cap).copied().collect(),
            Some(w) => self
                .awake
                .range((Excluded(w), Unbounded))
                .chain(self.awake.range(..=w))
                .take(cap)
                .copied()
                .collect(),
        };
        if let Some(&last) = cells.last() {
            self.window = Some(last);
        }
        cells
    }

    /// One tick: examine the window's cells and return their changes. A cell whose conditions held
    /// for no row leaves the awake set. `may(cell, igniter)` is the plot rule for an ignite; a
    /// reaction has no igniter (`None`), so it never lights a cell in a claimed plot.
    pub fn step(
        &mut self,
        view: &View,
        fire: &mut Fire,
        tick: u64,
        seed: u32,
        cap: usize,
        may: &dyn Fn(Cell, Option<u64>) -> bool,
    ) -> Vec<Change> {
        let cells = self.next_window(cap);
        let mut changes = Vec::new();
        let mut touched: HashSet<Cell> = HashSet::new();
        for cell in cells {
            let mut held = false;
            for row in &view.table.rows {
                let Some(matched) = near_matched(view, row, cell) else { continue };
                held = true;
                if sim::roll(seed, tick, cell, row.salt) >= row.chance {
                    continue;
                }
                // the first row whose conditions hold and whose roll passes decides the cell
                let targets: Vec<Vec<Cell>> = row.then.iter().map(|a| targets_of(a.on, cell, &matched)).collect();
                let all: Vec<Cell> = targets.iter().flatten().copied().collect();
                if !all.iter().any(|c| touched.contains(c)) {
                    for (action, cells) in row.then.iter().zip(&targets) {
                        for &target in cells {
                            if let Some(change) = act(view, fire, &action.outcome, target, tick, seed, may) {
                                changes.push(change);
                            }
                        }
                    }
                    touched.extend(all);
                }
                break;
            }
            if !held {
                self.awake.remove(&cell);
            }
        }
        changes
    }
}

/// The cells `row`'s neighbourhood check finds, when the cell's own condition and the check both
/// hold; `None` otherwise. The matched cells are those that hold the row's predicate.
fn near_matched(view: &View, row: &Row, cell: Cell) -> Option<Vec<Cell>> {
    if !pred_holds(view, &row.when, cell) {
        return None;
    }
    let around: Vec<Cell> = match row.near.at {
        Where::SelfCell => vec![cell],
        Where::Faces => FACES.iter().map(|d| offset(cell, *d)).collect(),
        Where::Above => vec![offset(cell, [0, 1, 0])],
        Where::Below => vec![offset(cell, [0, -1, 0])],
        Where::Ten => TEN.iter().map(|d| offset(cell, *d)).collect(),
    };
    let matched: Vec<Cell> = around.into_iter().filter(|c| pred_holds(view, &row.near.pred, *c)).collect();
    let need = usize::from(row.near.count.max(1));
    (matched.len() >= need).then_some(matched)
}

/// The cells an action with `on` changes: the decided cell, the matched neighbours, or the cell
/// below the decided cell.
fn targets_of(on: On, cell: Cell, matched: &[Cell]) -> Vec<Cell> {
    match on {
        On::Cell => vec![cell],
        On::Near => matched.to_vec(),
        On::Below => vec![offset(cell, [0, -1, 0])],
    }
}

/// One outcome at one target cell, or `None` when it would change nothing (or may not happen).
fn act(
    view: &View,
    fire: &mut Fire,
    outcome: &Outcome,
    cell: Cell,
    tick: u64,
    seed: u32,
    may: &dyn Fn(Cell, Option<u64>) -> bool,
) -> Option<Change> {
    match outcome {
        Outcome::SetBlock(name) => {
            let block = block_id(view.palette, name)?;
            (view.world.get(cell) != block).then_some(Change::Block { cell, block })
        }
        Outcome::SetState(kind, value) => {
            (view.world.state(cell, *kind) != *value).then_some(Change::State { cell, kind: *kind, value: *value })
        }
        Outcome::Clear(kind) => {
            // fire keeps its own record of what burns, so a cleared fire is forgotten there too
            if *kind == Kind::Burning {
                fire.forget(cell);
            }
            (view.world.state(cell, *kind) != 0).then_some(Change::State { cell, kind: *kind, value: 0 })
        }
        Outcome::Ignite => {
            if !may(cell, None) {
                return None;
            }
            match fire.ignite(cell, None, view.world, view.rules, tick, seed) {
                Some(sim::Change::Burning { cell, value }) => Some(Change::Ignite { cell, value }),
                _ => None,
            }
        }
    }
}

/// Whether `pred` holds at `cell`: its block (or tag), and its state range.
fn pred_holds(view: &View, pred: &Pred, cell: Cell) -> bool {
    let id = view.world.get(cell);
    matches(pred, block_name(view.palette, id), view.rules.tags(id), |k| view.world.state(cell, k))
}

/// The name of block `id`; air is `"air"`, which is not in the palette.
fn block_name(palette: &[String], id: u16) -> &str {
    if id == 0 {
        return "air";
    }
    palette.get(usize::from(id) - 1).map_or("", String::as_str)
}

/// The id of the block named `name` (`"air"` is 0), or `None` when the palette has no such block.
fn block_id(palette: &[String], name: &str) -> Option<u16> {
    if name == "air" {
        return Some(0);
    }
    palette.iter().position(|p| p == name).and_then(|i| u16::try_from(i + 1).ok())
}

/// `c` moved by `d`.
fn offset(c: Cell, d: [i32; 3]) -> Cell {
    [c[0] + d[0], c[1] + d[1], c[2] + d[2]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Plot, WorldState};

    const BLOCKS: &str = include_str!("../../../data/blocks.json");
    const REACTIONS: &str = include_str!("../../../data/reactions.json");
    const CIRCUITS: &str = include_str!("../../../data/circuits.json");

    /// A database path under the temp dir (TMPDIR is set for the acceptance run).
    fn db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("vox-reaction-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        p.to_str().unwrap().to_string()
    }

    /// A world with the real palette, burn rules and reaction rows, and fire, snow, wet and
    /// circuits as the defaults have them.
    fn open(name: &str) -> WorldState {
        let palette = vox_core::palette_names(BLOCKS).unwrap();
        let mut c = Config::new(db(name), palette);
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.reactions_json = Some(REACTIONS.into());
        WorldState::open(c).unwrap()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        if name == "air" {
            return 0;
        }
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// Place `name` at `cell` and wake it, as a player's edit does.
    fn place(s: &mut WorldState, cell: Cell, name: &str) {
        let block = id(s, name);
        s.world.set(cell, block);
        s.reactions.wake(cell);
    }

    #[test]
    fn reactions_magma_with_water_above_becomes_obsidian() {
        let mut s = open("magma_above");
        let cell = [4, 10, 4];
        place(&mut s, cell, "magma");
        place(&mut s, [4, 11, 4], "water");
        s.sim_run(20);
        assert_eq!(s.world.get(cell), id(&s, "obsidian"));
    }

    #[test]
    fn reactions_magma_with_water_beside_becomes_basalt() {
        let mut s = open("magma_beside");
        let cell = [4, 10, 4];
        place(&mut s, cell, "magma");
        place(&mut s, [5, 10, 4], "water");
        s.sim_run(20);
        assert_eq!(s.world.get(cell), id(&s, "basalt"));
    }

    #[test]
    fn reactions_no_water_no_change() {
        let mut s = open("no_water");
        let cell = [4, 10, 4];
        place(&mut s, cell, "magma");
        s.sim_run(50);
        assert_eq!(s.world.get(cell), id(&s, "magma"));
        assert!(s.reactions.is_empty(), "a cell whose conditions never held stayed awake");
    }

    #[test]
    fn reactions_same_seed_same_result() {
        // two worlds with the same name (so the same seed) and the same ice and fire layout
        let layout = |s: &mut WorldState| {
            for x in 0..8 {
                place(s, [x, 10, 0], "ice");
                place(s, [x, 11, 1], "fire");
            }
        };
        let mut a = open("seed_a");
        let mut b = open("seed_b");
        layout(&mut a);
        layout(&mut b);
        a.sim_run(30);
        b.sim_run(30);
        for x in 0..8 {
            let cell = [x, 10, 0];
            assert_eq!(a.world.get(cell), b.world.get(cell), "cell {cell:?} differs");
        }
    }

    #[test]
    fn reactions_cap_one_examines_every_awake_cell_in_n_windows() {
        let mut r = Reactions::default();
        let cells: Vec<Cell> = (0..5).map(|i| [i * 3, 0, 0]).collect();
        for c in &cells {
            r.awake.insert(*c);
        }
        let mut seen = Vec::new();
        for _ in 0..cells.len() {
            seen.extend(r.next_window(1));
        }
        seen.sort();
        assert_eq!(seen, cells, "a window missed an awake cell");
        // the window goes on round: the next one is the first cell again
        assert_eq!(r.next_window(1), vec![cells[0]]);
    }

    #[test]
    fn reactions_awake_set_is_bounded() {
        let mut r = Reactions::default();
        for i in 0..(MAX_AWAKE as i32 + 100) {
            r.wake([i, 0, 0]);
        }
        assert_eq!(r.awake.len(), MAX_AWAKE);
        assert!(r.awake.contains(&[0, 0, 0]), "the smallest cell was dropped");
    }

    #[test]
    fn reactions_quiet_world_examines_nothing() {
        let mut s = open("quiet");
        assert!(s.reactions.is_empty());
        s.sim_run(100);
        assert!(s.reactions.is_empty());
        assert!(s.log.is_empty(), "a quiet world changed a block");
    }

    #[test]
    fn reactions_run_with_fire_snow_wet_and_circuits_off() {
        let mut s = open("all_off");
        s.cfg.fire = false;
        s.cfg.snow = false;
        s.cfg.wet = false;
        s.cfg.circuits = false;
        let cell = [4, 10, 4];
        place(&mut s, cell, "ice");
        place(&mut s, [5, 10, 4], "fire");
        s.sim_run(60);
        assert_eq!(s.world.get(cell), id(&s, "water"), "a reaction did not run with the others off");
    }

    #[test]
    fn reactions_ice_next_to_fire_block_becomes_water() {
        let mut s = open("ice_fire");
        let cell = [4, 10, 4];
        place(&mut s, cell, "dense_ice");
        place(&mut s, [4, 10, 5], "fire");
        s.sim_run(60);
        assert_eq!(s.world.get(cell), id(&s, "water"));
    }

    #[test]
    fn reactions_snow_under_fire_becomes_air_and_ground_below_is_wet() {
        let mut s = open("snow_fire");
        let (ground, snow) = ([4, 9, 4], [4, 10, 4]);
        place(&mut s, ground, "stone");
        place(&mut s, snow, "snow");
        place(&mut s, [4, 11, 4], "fire");
        // checked on the tick the snow goes: the reactions run last in a tick, and the wetness sweep
        // dries an exposed top again on later ticks
        let mut melted = false;
        for _ in 0..200 {
            s.sim_run(1);
            if s.world.get(snow) == 0 {
                melted = true;
                break;
            }
        }
        assert!(melted, "the snow did not melt");
        assert_eq!(s.world.state(ground, Kind::Wet), 8, "the ground below is not Wet 8");
    }

    #[test]
    fn reactions_charged_wire_next_to_planks_ignites_them() {
        let mut s = open("charge_planks");
        s.cfg.fire = true;
        let (wire, planks) = ([4, 10, 4], [5, 10, 4]);
        place(&mut s, wire, "wire");
        place(&mut s, planks, "planks");
        s.set_cell_state(wire, Kind::Charged, 5);
        let mut lit = false;
        for _ in 0..200 {
            s.sim_run(1);
            if s.world.state(planks, Kind::Burning) > 0 {
                lit = true;
                break;
            }
        }
        assert!(lit, "the charged wire did not light the planks");
    }

    #[test]
    fn reactions_charged_wire_in_a_claimed_plot_does_not_ignite() {
        let mut s = open("charge_plot");
        s.plots = vec![Plot { x0: 0, z0: 0, x1: 10, z1: 10, builders: vec![7] }];
        let (wire, planks) = ([4, 10, 4], [5, 10, 4]);
        place(&mut s, wire, "wire");
        place(&mut s, planks, "planks");
        s.set_cell_state(wire, Kind::Charged, 5);
        s.sim_run(200);
        assert_eq!(s.world.state(planks, Kind::Burning), 0, "a reaction lit a claimed plot");
        assert!(!s.fire.contains(planks));
    }

    #[test]
    fn reactions_never_write_charged() {
        // the real circuits, with no source: nothing may hold charge after 600 ticks, and the
        // reaction rows (planks and wire beside each other) must not set it
        let palette = vox_core::palette_names(BLOCKS).unwrap();
        let mut c = Config::new(db("never_charged"), palette);
        c.name = "unit".into();
        c.blocks_json = Some(BLOCKS.into());
        c.circuits_json = Some(CIRCUITS.into());
        c.reactions_json = Some(REACTIONS.into());
        let mut s = WorldState::open(c).unwrap();
        for x in 0..4 {
            place(&mut s, [x, 10, 4], "wire");
            place(&mut s, [x, 10, 5], "planks");
        }
        s.sim_run(600);
        for x in 0..4 {
            for z in 4..6 {
                assert_eq!(s.world.state([x, 10, z], Kind::Charged), 0, "a cell holds Charged");
            }
        }
    }
}
