//! The circuit solver: how charge moves through blocks in one tick, as integer rules over a
//! [`Grid`] (the blocks, their wetness and their `Charged`). Nothing here touches the network or
//! the server's state. The caller applies the [`Change`]s it gets back, so the same rules run on
//! any server and in tests. The design is docs/design/block-catalogue.md, sections 8 and 9 and
//! step P7.4.
//!
//! - A source (a lever, button, plate or sensor) or a generator that the caller lists as active
//!   this tick charges at [`CHARGE_MAX`]. A conductor passes its strength minus one to each face,
//!   so a wire's reach is bounded and a loop settles.
//! - A conductor is a block tagged as one in `data/blocks.json`, a `conductor` part, or any plain
//!   block with [`WET_CONDUCT`] or more `Wet`. A sink (a lamp, a door) takes charge and passes none
//!   on. So does a logic part.
//! - A relay, an inverter or a gate writes its output to the cell in front of it, later: a relay
//!   after its delay (1, 2, 4 or 8 ticks), the others one tick later. The output waits in
//!   [`Timers`], so a delay is a delay line and a loop of inverters can run.
//! - Facing is "+x", "-x", "+z" or "-z" (the front). A relay's and an inverter's input is behind
//!   it. A gate's two inputs are its left and right, as you stand facing the front with y up.
//! - Everything is ordered: strength from high to low, then cell order. There is no clock, no
//!   random number and no float, so the same input gives the same changes.
//!
//! The file `data/circuits.json` lists the parts; [`Rules::from_json`] reads it and refuses what
//! it cannot check (it is untrusted input).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Deserialize;

use crate::world::Cell;

/// The strength of a source's charge, and of a relay's or gate's output. It fits the state's `u16`.
/// A conductor one block from a source has `CHARGE_MAX - 1`, so a wire of fourteen blocks is the
/// longest that still carries charge from a full source.
pub const CHARGE_MAX: u16 = 15;
/// Most cells charged at once in one world. A solve keeps the first this many cells in cell
/// order; the rest are not charged this tick. It is the same count as `MAX_BURNING` in `sim.rs`.
pub const MAX_CHARGED: usize = 16_384;
/// Most logic parts (relays, inverters, gates) evaluated in one tick. Like [`MAX_CHARGED`], the
/// first in cell order are kept.
pub const MAX_LOGIC: usize = 16_384;
/// Most sources (listed cells, emitters and logic parts alike) one solve takes. The first this many
/// in cell order are active; the rest are off this tick, as an unlisted source is. It bounds the
/// flood, which starts from every source, before the flood runs.
pub const MAX_SOURCES: usize = 4096;
/// How many blocks away a sensor reads a player. The solver never reads players; a caller that
/// lists a sensor as active uses this range, so the number lives with the other circuit rules.
pub const SENSOR_RANGE: i32 = 8;
/// A plain block whose `Wet` is this or more conducts. It is the same number as `WET_NO_CATCH` in
/// `bins/vox-server/src/sim.rs` (one fact about wetness); vox-core cannot read the server's value,
/// so the two are kept equal by hand.
pub const WET_CONDUCT: u16 = 4;
/// Most parts a circuits file may list.
pub const MAX_PARTS: usize = 256;
/// Longest circuits file [`Rules::from_json`] reads.
/// The most bytes a circuits file may hold. A signed pack's `circuits` files take the same cap.
pub const MAX_JSON: usize = 64 * 1024;
/// The delays a relay may have, in ticks.
const RELAY_DELAYS: [u8; 4] = [1, 2, 4, 8];
/// The six faces: what charge spreads to from a conductor.
const FACES: [Cell; 6] = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];

/// What the solver reads from the world, one cell at a time. A cell with no block is air (0), and
/// no wetness or charge is 0. The server implements it over its blocks and states.
pub trait Grid {
    fn block(&self, c: Cell) -> u16;
    fn wet(&self, c: Cell) -> u16;
    fn charged(&self, c: Cell) -> u16;
}

/// One change to `Charged`, for the caller to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// set `Charged` at `cell` to `strength` (1 to [`CHARGE_MAX`])
    Charge { cell: Cell, strength: u16 },
    /// remove `Charged` at `cell`: it held charge before and no source reaches it now
    Clear { cell: Cell },
}

/// What a circuit part does. The names are the ones in `data/circuits.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// a lever, button, plate or sensor: charges when the caller lists it as active
    Source,
    /// a battery-like block that is always on while listed
    Generator,
    /// a source that reads the players near it (the caller decides when it is listed)
    Sensor,
    /// passes charge on, as a conductor block does, whatever its tags
    Conductor,
    /// takes charge (a lamp, a door) and passes none on
    Sink,
    /// passes its input on after its delay, at full strength
    Relay,
    /// full strength one tick later when its input is off
    Inverter,
    /// full strength one tick later when both inputs are on
    And,
    /// full strength one tick later when either input is on
    Or,
    /// full strength one tick later when exactly one input is on
    Xor,
}

impl PartKind {
    fn parse(s: &str) -> Option<PartKind> {
        Some(match s {
            "source" => PartKind::Source,
            "generator" => PartKind::Generator,
            "sensor" => PartKind::Sensor,
            "conductor" => PartKind::Conductor,
            "sink" => PartKind::Sink,
            "relay" => PartKind::Relay,
            "inverter" => PartKind::Inverter,
            "and" => PartKind::And,
            "or" => PartKind::Or,
            "xor" => PartKind::Xor,
            _ => return None,
        })
    }
    fn is_emitter(self) -> bool {
        matches!(self, PartKind::Source | PartKind::Generator | PartKind::Sensor)
    }
    fn is_logic(self) -> bool {
        matches!(self, PartKind::Relay | PartKind::Inverter | PartKind::And | PartKind::Or | PartKind::Xor)
    }
}

/// Which way a part faces. The front is the output; the back and sides are its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    PosX,
    NegX,
    PosZ,
    NegZ,
}

impl Facing {
    fn parse(s: &str) -> Option<Facing> {
        match s {
            "+x" => Some(Facing::PosX),
            "-x" => Some(Facing::NegX),
            "+z" => Some(Facing::PosZ),
            "-z" => Some(Facing::NegZ),
            _ => None,
        }
    }
    /// The step from a cell to the one in front of it.
    fn step(self) -> Cell {
        match self {
            Facing::PosX => [1, 0, 0],
            Facing::NegX => [-1, 0, 0],
            Facing::PosZ => [0, 0, 1],
            Facing::NegZ => [0, 0, -1],
        }
    }
    fn front(self, c: Cell) -> Cell {
        add(c, self.step())
    }
    fn back(self, c: Cell) -> Cell {
        let [x, y, z] = self.step();
        add(c, [-x, -y, -z])
    }
    /// With y up, facing `f`: right is `f` x up, left is its opposite.
    fn right(self, c: Cell) -> Cell {
        let [x, _, z] = self.step();
        add(c, [-z, 0, x])
    }
    fn left(self, c: Cell) -> Cell {
        let [x, _, z] = self.step();
        add(c, [z, 0, -x])
    }
}

/// One part of the circuit: what it is, and its relay delay (0 for other kinds) and facing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: PartKind,
    pub delay: u8,
    pub facing: Option<Facing>,
}

/// The parts of the circuit, by block id, and which blocks conduct by their tag.
#[derive(Debug)]
pub struct Rules {
    parts: HashMap<u16, Part>,
    /// by block id (index 0 is air); true for a block with the conducting tag
    conducts: Vec<bool>,
    conducts_tag: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CircuitsFile {
    version: u32,
    conducts_tag: String,
    parts: Vec<PartFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartFile {
    name: String,
    kind: String,
    delay: Option<u8>,
    facing: Option<String>,
}

impl Rules {
    /// Read `data/circuits.json`. `block_names` is the palette in id order (id = index + 1);
    /// `conducting` names the blocks that carry the conducting tag. Every name must be in
    /// `block_names`, every kind must be known, a relay needs a delay of 1, 2, 4 or 8, a gate or
    /// an inverter or a relay needs a facing, and no part may be listed twice.
    pub fn from_json(text: &str, block_names: &[String], conducting: &[String]) -> Result<Rules, String> {
        if text.len() > MAX_JSON {
            return Err(format!("circuits file is over {MAX_JSON} bytes"));
        }
        let file: CircuitsFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != 1 {
            return Err(format!("circuits version {} (this build reads 1)", file.version));
        }
        let tag = &file.conducts_tag;
        if tag.is_empty() || tag.len() > 32 || !tag.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            return Err(format!("conducts_tag \"{tag}\" is not a plain tag"));
        }
        if file.parts.len() > MAX_PARTS {
            return Err(format!("{} parts (at most {MAX_PARTS})", file.parts.len()));
        }
        if block_names.len() >= usize::from(u16::MAX) {
            return Err("too many block names".to_string());
        }
        let ids: HashMap<&str, u16> =
            block_names.iter().enumerate().map(|(i, n)| (n.as_str(), (i + 1) as u16)).collect();
        let id_of = |name: &str| -> Result<u16, String> {
            ids.get(name).copied().ok_or_else(|| format!("unknown block \"{name}\""))
        };

        let mut conducts = vec![false; block_names.len() + 1];
        for name in conducting {
            conducts[usize::from(id_of(name)?)] = true;
        }

        let mut parts = HashMap::new();
        for p in file.parts {
            let id = id_of(&p.name)?;
            let kind = PartKind::parse(&p.kind).ok_or_else(|| format!("{}: unknown kind \"{}\"", p.name, p.kind))?;
            let delay = match (kind, p.delay) {
                (PartKind::Relay, Some(d)) if RELAY_DELAYS.contains(&d) => d,
                (PartKind::Relay, _) => return Err(format!("{}: a relay needs a delay of 1, 2, 4 or 8", p.name)),
                (_, None) => 0,
                (_, Some(_)) => return Err(format!("{}: only a relay has a delay", p.name)),
            };
            let facing = match p.facing.as_deref() {
                Some(f) => Some(Facing::parse(f).ok_or_else(|| format!("{}: facing must be +x, -x, +z or -z", p.name))?),
                None => None,
            };
            if kind.is_logic() && facing.is_none() {
                return Err(format!("{}: a {} part needs a facing", p.name, p.kind));
            }
            if parts.insert(id, Part { kind, delay, facing }).is_some() {
                return Err(format!("{}: listed twice", p.name));
            }
        }
        Ok(Rules { parts, conducts, conducts_tag: file.conducts_tag })
    }

    /// The part a block is, if it is one.
    pub fn part(&self, block: u16) -> Option<&Part> {
        self.parts.get(&block)
    }

    /// Whether a block carries the conducting tag.
    pub fn conducts(&self, block: u16) -> bool {
        self.conducts.get(usize::from(block)).copied().unwrap_or(false)
    }

    /// The tag that marks conducting blocks (`conducts` in the shipped data).
    pub fn conducts_tag(&self) -> &str {
        &self.conducts_tag
    }
}

/// What the solver keeps between ticks. It lives in memory only: a reopened world starts with
/// none of it (block-catalogue.md, section 8, "Persistence").
#[derive(Clone, Debug, Default)]
pub struct Timers {
    /// the logic outputs still to come, as (tick they are due, cell); each is a full-strength
    /// charge at the cell's front. An output that is off is not kept.
    pending: BTreeSet<(u64, Cell)>,
    /// the logic parts evaluated every tick: the inverters, which run with no input, and any part
    /// with an output still due. Other logic parts wait until charge reaches them.
    live: BTreeSet<Cell>,
    /// the cells the last solve charged, with their strength
    charged: BTreeMap<Cell, u16>,
}

impl Timers {
    /// Whether a solve with no sources would change nothing: no output is due, no logic part is
    /// kept and no charge is held. A caller may skip the solve when this is true and it lists no
    /// sources. An inverter keeps the timers busy, so a world with one is never idle.
    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.live.is_empty() && self.charged.is_empty()
    }
}

/// The strengths reached this tick, and the cells waiting at each strength. Cells are taken from
/// the highest strength down, in cell order, so a cell's strength is final when it is taken.
struct Reach<'a> {
    grid: &'a dyn Grid,
    rules: &'a Rules,
    /// the sources the caller listed as active, sorted: the only sources that take or pass charge
    listed: Vec<Cell>,
    reached: BTreeMap<Cell, u16>,
    levels: Vec<BTreeSet<Cell>>,
}

impl Reach<'_> {
    /// Charge `cell` to `strength` if that is more than it has. Air takes no charge, and a source
    /// that is not listed is off this tick: it neither takes nor passes charge.
    fn push(&mut self, cell: Cell, strength: u16) {
        let strength = strength.min(CHARGE_MAX);
        if strength == 0 || self.grid.block(cell) == 0 {
            return;
        }
        let off_source = self.rules.part(self.grid.block(cell)).is_some_and(|p| p.kind.is_emitter())
            && self.listed.binary_search(&cell).is_err();
        if off_source {
            return;
        }
        if self.reached.get(&cell).is_some_and(|&s| s >= strength) {
            return;
        }
        self.reached.insert(cell, strength);
        self.levels[usize::from(strength)].insert(cell);
    }
}

/// Solve one tick. `sources` are the cells whose part the caller says is active this tick: a
/// source or generator charges, and a logic part is evaluated (an inverter with no input outputs
/// charge one tick later). `tick` is the sim tick; `timers` carries the delayed outputs and the
/// charge of the last solve from one call to the next.
///
/// The result says, cell by cell, the cells whose `Charged` must become a new strength and the
/// cells that held charge and are no longer reached. Applying them in order gives the new world.
pub fn solve(grid: &dyn Grid, rules: &Rules, sources: &[Cell], tick: u64, timers: &mut Timers) -> Vec<Change> {
    // Sorting first makes the order the same whatever order the caller gave.
    let mut listed: Vec<Cell> = sources.to_vec();
    listed.sort_unstable();
    listed.dedup();
    listed.truncate(MAX_SOURCES);
    let mut reach = Reach {
        grid,
        rules,
        listed: listed.clone(),
        reached: BTreeMap::new(),
        levels: vec![BTreeSet::new(); usize::from(CHARGE_MAX) + 1],
    };

    // Outputs due now (and any left over from a skipped tick) enter at the cell in front of
    // their part. The rest stay pending.
    let later = timers.pending.split_off(&(tick.saturating_add(1), [i32::MIN; 3]));
    let due = std::mem::replace(&mut timers.pending, later);
    for (_, cell) in due {
        if let Some(facing) = logic(grid, rules, cell).and_then(|part| part.facing) {
            reach.push(facing.front(cell), CHARGE_MAX);
        }
    }

    // Listed sources charge at full strength. A listed logic part joins the evaluated set.
    let mut cands = std::mem::take(&mut timers.live);
    for &cell in &listed {
        match rules.part(grid.block(cell)) {
            Some(p) if p.kind.is_emitter() => reach.push(cell, CHARGE_MAX),
            Some(p) if p.kind.is_logic() => {
                cands.insert(cell);
            }
            _ => {}
        }
    }

    // Spread: each cell that passes charge gives its faces one less, highest strength first.
    for s in (1..=CHARGE_MAX).rev() {
        while let Some(cell) = reach.levels[usize::from(s)].pop_first() {
            if reach.reached.get(&cell) != Some(&s) || s < 2 || !passes(grid, rules, cell) {
                continue;
            }
            for step in FACES {
                reach.push(add(cell, step), s - 1);
            }
        }
    }

    // Logic parts next to charge are evaluated too, so a relay or gate placed on a live network
    // starts to run on its own.
    for &cell in reach.reached.keys() {
        for step in FACES {
            let n = add(cell, step);
            if logic(grid, rules, n).is_some() {
                cands.insert(n);
            }
        }
    }

    // Each logic part reads its inputs as the spread left them, and writes its output for a
    // later tick. Nothing it writes changes this tick's charge.
    let mut live = BTreeSet::new();
    for &cell in cands.iter().take(MAX_LOGIC) {
        let Some(part) = logic(grid, rules, cell) else { continue };
        let Some(facing) = part.facing else { continue };
        let on = |c: Cell| reach.reached.get(&c).is_some_and(|&s| s > 0);
        let (fired, due) = match part.kind {
            PartKind::Relay => (on(facing.back(cell)), tick.saturating_add(u64::from(part.delay))),
            PartKind::Inverter => (!on(facing.back(cell)), tick.saturating_add(1)),
            PartKind::And => (on(facing.left(cell)) && on(facing.right(cell)), tick.saturating_add(1)),
            PartKind::Or => (on(facing.left(cell)) || on(facing.right(cell)), tick.saturating_add(1)),
            PartKind::Xor => (on(facing.left(cell)) != on(facing.right(cell)), tick.saturating_add(1)),
            _ => continue,
        };
        if fired {
            timers.pending.insert((due, cell));
        }
        // An inverter runs with no input, so it is always kept. Any other part is kept only while
        // an output is due (below): with no charge near it, a relay or gate has nothing to do.
        if part.kind == PartKind::Inverter {
            live.insert(cell);
        }
    }
    live.extend(timers.pending.iter().map(|&(_, c)| c));
    timers.live = live;

    // The cap keeps the first cells in cell order.
    while reach.reached.len() > MAX_CHARGED {
        reach.reached.pop_last();
    }

    // Set where the strength differs; clear where the last solve charged and nothing reaches now.
    let mut changes = Vec::new();
    for (&cell, &strength) in &reach.reached {
        if grid.charged(cell) != strength {
            changes.push(Change::Charge { cell, strength });
        }
    }
    for &cell in timers.charged.keys() {
        if !reach.reached.contains_key(&cell) && grid.charged(cell) != 0 {
            changes.push(Change::Clear { cell });
        }
    }
    timers.charged = reach.reached;
    changes
}

/// Whether charge goes on through `cell` to its faces. A source drives its faces; a sink or a logic
/// part takes charge and stops it; any other block conducts by its tag or by its wetness.
fn passes(grid: &dyn Grid, rules: &Rules, cell: Cell) -> bool {
    let block = grid.block(cell);
    match rules.part(block) {
        Some(p) if p.kind.is_emitter() || p.kind == PartKind::Conductor => true,
        Some(_) => false,
        None => rules.conducts(block) || grid.wet(cell) >= WET_CONDUCT,
    }
}

/// The part at `cell`, if it is a relay, an inverter or a gate.
fn logic(grid: &dyn Grid, rules: &Rules, cell: Cell) -> Option<Part> {
    rules.part(grid.block(cell)).copied().filter(|p| p.kind.is_logic())
}

fn add(a: Cell, b: Cell) -> Cell {
    [a[0].wrapping_add(b[0]), a[1].wrapping_add(b[1]), a[2].wrapping_add(b[2])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const COPPER: u16 = 1;
    const LEVER: u16 = 2;
    const LAMP: u16 = 3;
    const RELAY: u16 = 4;
    const INVERTER: u16 = 5;
    const AND: u16 = 6;
    const STONE: u16 = 7;

    const PARTS: &str = r#"{"version":1,"conducts_tag":"conducts","parts":[
        {"name":"lever","kind":"source"},
        {"name":"lamp","kind":"sink"},
        {"name":"relay","kind":"relay","delay":2,"facing":"+x"},
        {"name":"inverter","kind":"inverter","facing":"+x"},
        {"name":"and","kind":"and","facing":"+x"}]}"#;

    fn names() -> Vec<String> {
        ["copper", "lever", "lamp", "relay", "inverter", "and", "stone"].iter().map(|s| s.to_string()).collect()
    }

    fn rules() -> Rules {
        Rules::from_json(PARTS, &names(), &["copper".to_string()]).unwrap()
    }

    #[derive(Default)]
    struct Field {
        blocks: HashMap<Cell, u16>,
        wet: HashMap<Cell, u16>,
        charged: HashMap<Cell, u16>,
    }

    impl Grid for Field {
        fn block(&self, c: Cell) -> u16 {
            self.blocks.get(&c).copied().unwrap_or(0)
        }
        fn wet(&self, c: Cell) -> u16 {
            self.wet.get(&c).copied().unwrap_or(0)
        }
        fn charged(&self, c: Cell) -> u16 {
            self.charged.get(&c).copied().unwrap_or(0)
        }
    }

    impl Field {
        fn put(&mut self, cells: &[Cell], block: u16) {
            for &c in cells {
                self.blocks.insert(c, block);
            }
        }
        fn charge(&self, c: Cell) -> u16 {
            self.charged(c)
        }
        fn apply(&mut self, changes: &[Change]) {
            for ch in changes {
                match *ch {
                    Change::Charge { cell, strength } => {
                        self.charged.insert(cell, strength);
                    }
                    Change::Clear { cell } => {
                        self.charged.remove(&cell);
                    }
                }
            }
        }
    }

    /// One tick: solve, then apply the changes as the server does.
    fn tick(f: &mut Field, r: &Rules, t: &mut Timers, sources: &[Cell], now: u64) -> Vec<Change> {
        let changes = solve(&*f, r, sources, now, t);
        f.apply(&changes);
        changes
    }

    /// Cells (x, 0, 0) for x from `x0` to `x1`, both ends in.
    fn row(x0: i32, x1: i32) -> Vec<Cell> {
        (x0..=x1).map(|x| [x, 0, 0]).collect()
    }

    #[test]
    fn circuit_wire_loses_one_per_block() {
        let r = rules();
        let mut f = Field::default();
        f.put(&[[0, 0, 0]], LEVER);
        f.put(&row(1, 20), COPPER);
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert_eq!(f.charge([0, 0, 0]), 15);
        for x in 1..=14 {
            assert_eq!(f.charge([x, 0, 0]), (15 - x) as u16, "block {x}");
        }
        for x in 15..=20 {
            assert_eq!(f.charge([x, 0, 0]), 0, "block {x} is past the reach");
        }
    }

    #[test]
    fn circuit_loop_settles() {
        let r = rules();
        let mut f = Field::default();
        // a square ring of copper, 5 by 5, with the lever on one corner
        let ring: Vec<Cell> = (0..5)
            .flat_map(|x| (0..5).map(move |z| [x, 0, z]))
            .filter(|&[x, _, z]| x == 0 || x == 4 || z == 0 || z == 4)
            .collect();
        f.put(&ring, COPPER);
        f.put(&[[0, 0, 0]], LEVER);
        let mut t = Timers::default();
        let first = tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert!(!first.is_empty());
        for c in &ring {
            assert!(f.charge(*c) > 0, "ring cell {c:?} is charged");
        }
        // the far corner is eight steps round either way
        assert_eq!(f.charge([4, 0, 4]), 7);
        // the same sources again change nothing
        assert!(tick(&mut f, &r, &mut t, &[[0, 0, 0]], 1).is_empty());
    }

    /// A lever, a wire, a relay facing +x, and a wire past it.
    fn relay_scene() -> Field {
        let mut f = Field::default();
        f.put(&[[0, 0, 0]], LEVER);
        f.put(&[[1, 0, 0]], COPPER);
        f.put(&[[2, 0, 0]], RELAY);
        f.put(&row(3, 4), COPPER);
        f
    }

    #[test]
    fn circuit_relay_delays_two_ticks() {
        let r = rules();
        let mut f = relay_scene();
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert_eq!(f.charge([3, 0, 0]), 0, "no output on the tick the input comes");
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 1);
        assert_eq!(f.charge([3, 0, 0]), 0, "no output one tick later");
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 2);
        assert_eq!(f.charge([3, 0, 0]), CHARGE_MAX, "output two ticks later");
    }

    #[test]
    fn circuit_same_input_same_output() {
        let r = rules();
        let run = || {
            let mut f = relay_scene();
            let mut t = Timers::default();
            (0..6).map(|n| tick(&mut f, &r, &mut t, &[[0, 0, 0]], n)).collect::<Vec<_>>()
        };
        let a = run();
        assert_eq!(a, run());
        assert!(a.iter().any(|c| !c.is_empty()));
    }

    #[test]
    fn circuit_lever_off_clears_through_wet() {
        let r = rules();
        let mut f = Field::default();
        f.put(&[[0, 0, 0]], LEVER);
        f.put(&row(1, 3), STONE);
        for x in 1..=3 {
            f.wet.insert([x, 0, 0], 4);
        }
        f.put(&[[4, 0, 0]], COPPER);
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert_eq!(f.charge([4, 0, 0]), 11, "the wet cells pass charge");
        let off = tick(&mut f, &r, &mut t, &[], 1);
        let mut cleared: Vec<Cell> = off
            .iter()
            .map(|c| match c {
                Change::Clear { cell } => *cell,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        cleared.sort_unstable();
        assert_eq!(cleared, row(0, 4));
        assert!(f.charged.is_empty());
    }

    #[test]
    fn circuit_shared_cell_stays_charged() {
        let r = rules();
        // lever A at (0,0,0), lever B at (0,0,2), and a copper path from each to the cell X at (1,0,1)
        let x: Cell = [1, 0, 1];
        let mut f = Field::default();
        f.put(&[[0, 0, 0], [0, 0, 2]], LEVER);
        f.put(&[[1, 0, 0], [1, 0, 1], [1, 0, 2]], COPPER);
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0], [0, 0, 2]], 0);
        assert_eq!(f.charge(x), 13);
        let off = tick(&mut f, &r, &mut t, &[[0, 0, 2]], 1);
        assert!(!off.contains(&Change::Clear { cell: x }), "B still reaches X");
        assert_eq!(f.charge(x), 13);
        assert!(off.contains(&Change::Clear { cell: [0, 0, 0] }), "A itself is off");
        // B now reaches the path next to A three blocks out, at 15 - 3
        assert!(off.contains(&Change::Charge { cell: [1, 0, 0], strength: 12 }));
    }

    #[test]
    fn circuit_inverter_with_no_input_charges_next_tick() {
        let r = rules();
        let mut f = Field::default();
        f.put(&[[0, 0, 0]], INVERTER);
        f.put(&[[1, 0, 0]], LAMP);
        let mut t = Timers::default();
        let first = tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert!(first.is_empty(), "the lamp is dark on the tick it is listed");
        let second = tick(&mut f, &r, &mut t, &[[0, 0, 0]], 1);
        assert!(second.contains(&Change::Charge { cell: [1, 0, 0], strength: CHARGE_MAX }));
    }

    #[test]
    fn circuit_and_needs_both_inputs() {
        let r = rules();
        // a gate at the origin facing +x: its inputs are at (0,0,-1) and (0,0,1), its lamp at (1,0,0)
        let scene = || {
            let mut f = Field::default();
            f.put(&[[0, 0, 0]], AND);
            f.put(&[[0, 0, -1], [0, 0, 1]], LEVER);
            f.put(&[[1, 0, 0]], LAMP);
            f
        };
        let mut f = scene();
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 1]], 0);
        tick(&mut f, &r, &mut t, &[[0, 0, 1]], 1);
        assert_eq!(f.charge([1, 0, 0]), 0, "one input is not enough");

        let mut f = scene();
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, -1], [0, 0, 1]], 0);
        tick(&mut f, &r, &mut t, &[[0, 0, -1], [0, 0, 1]], 1);
        assert_eq!(f.charge([1, 0, 0]), CHARGE_MAX, "both inputs light it");
    }

    #[test]
    fn circuit_rules_refuse_bad_files() {
        let n = names();
        let ok = |s: &str| Rules::from_json(s, &n, &[]);
        assert!(ok(r#"{"version":2,"conducts_tag":"conducts","parts":[]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[],"extra":1}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"lever","kind":"button"}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"relay","kind":"relay","delay":3,"facing":"+x"}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"relay","kind":"relay","facing":"+x"}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"and","kind":"and"}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"gold","kind":"sink"}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"lamp","kind":"sink","delay":2}]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"Conducts!","parts":[]}"#).is_err());
        assert!(ok(r#"{"version":1,"conducts_tag":"conducts","parts":[{"name":"lamp","kind":"sink"},{"name":"lamp","kind":"sink"}]}"#).is_err());
        assert!(Rules::from_json(r#"{"version":1,"conducts_tag":"conducts","parts":[]}"#, &n, &["gold".to_string()]).is_err());
    }

    #[test]
    fn circuit_relay_delay_is_exactly_its_ticks() {
        let names4: Vec<String> = names()[..4].to_vec();
        for d in [1u8, 2, 4, 8] {
            let text = format!(
                r#"{{"version":1,"conducts_tag":"conducts","parts":[{{"name":"lever","kind":"source"}},{{"name":"relay","kind":"relay","delay":{d},"facing":"+x"}}]}}"#
            );
            let r = Rules::from_json(&text, &names4, &["copper".to_string()]).unwrap();
            let mut f = Field::default();
            f.put(&[[0, 0, 0]], LEVER);
            f.put(&[[1, 0, 0]], COPPER);
            f.put(&[[2, 0, 0]], RELAY);
            f.put(&[[3, 0, 0]], COPPER);
            let mut t = Timers::default();
            tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
            for now in 1..=u64::from(d) {
                tick(&mut f, &r, &mut t, &[], now);
                let want = if now == u64::from(d) { CHARGE_MAX } else { 0 };
                assert_eq!(f.charge([3, 0, 0]), want, "delay {d}, tick {now}");
            }
        }
    }

    #[test]
    fn circuit_inverter_loop_runs_and_keeps_running() {
        let r = rules();
        let mut f = Field::default();
        // an inverter facing +x at the origin; its output wire goes round a square back to its input
        f.put(&[[0, 0, 0]], INVERTER);
        f.put(&[[1, 0, 0], [1, 0, 1], [0, 0, 1], [-1, 0, 1], [-1, 0, 0]], COPPER);
        let mut t = Timers::default();
        // the charge it sends round turns its input on, so the output goes off: a period of two ticks
        for now in 0..10u64 {
            tick(&mut f, &r, &mut t, &[[0, 0, 0]], now);
            assert_eq!(f.charge([1, 0, 0]) > 0, now % 2 == 1, "tick {now}");
        }
        assert!(!t.is_idle(), "the inverter keeps the solver busy");
    }

    #[test]
    fn circuit_idle_once_a_relay_has_done_its_output() {
        let r = rules();
        let mut f = relay_scene();
        let mut t = Timers::default();
        assert!(t.is_idle(), "a new solver has nothing to carry");
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert!(!t.is_idle(), "the relay has an output due");
        tick(&mut f, &r, &mut t, &[], 1);
        tick(&mut f, &r, &mut t, &[], 2);
        assert_eq!(f.charge([3, 0, 0]), CHARGE_MAX);
        tick(&mut f, &r, &mut t, &[], 3);
        assert!(f.charged.is_empty());
        assert!(t.is_idle(), "no output, no kept part and no charge");
    }

    #[test]
    fn circuit_unlisted_source_blocks_the_charge() {
        let r = rules();
        let mut f = Field::default();
        // lever A is listed at the origin; lever B at x = 4 is not, so it neither takes nor passes charge
        f.put(&[[0, 0, 0]], LEVER);
        f.put(&row(1, 3), COPPER);
        f.put(&[[4, 0, 0]], LEVER);
        f.put(&row(5, 7), COPPER);
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert_eq!(f.charge([3, 0, 0]), 12);
        assert_eq!(f.charge([4, 0, 0]), 0, "B is off");
        assert!(row(5, 7).iter().all(|&c| f.charge(c) == 0), "nothing past B");
    }

    #[test]
    fn circuit_source_order_does_not_change_the_answer() {
        let r = rules();
        let scene = || {
            let mut f = Field::default();
            f.put(&[[0, 0, 0], [0, 0, 2]], LEVER);
            f.put(&[[1, 0, 0], [1, 0, 1], [1, 0, 2]], COPPER);
            f
        };
        let forward = [[0, 0, 0], [0, 0, 2]];
        let backward = [[0, 0, 2], [0, 0, 0], [0, 0, 0]];
        let a = solve(&scene(), &r, &forward, 0, &mut Timers::default());
        let b = solve(&scene(), &r, &backward, 0, &mut Timers::default());
        assert!(!a.is_empty());
        assert_eq!(a, b);
    }

    #[test]
    fn circuit_sources_past_the_cap_are_off() {
        let r = rules();
        let mut f = Field::default();
        // one lever more than a solve takes, in a row; the last in cell order is past the cap
        let n = MAX_SOURCES + 1;
        let levers: Vec<Cell> = (0..n as i32).map(|x| [x, 1, 0]).collect();
        f.put(&levers, LEVER);
        let changes = solve(&f, &r, &levers, 0, &mut Timers::default());
        let charged: Vec<Cell> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Charge { cell, .. } => Some(*cell),
                Change::Clear { .. } => None,
            })
            .collect();
        assert_eq!(charged.len(), MAX_SOURCES);
        assert!(!charged.contains(&[MAX_SOURCES as i32, 1, 0]), "the first past the cap is off");
    }

    #[test]
    fn circuit_charges_at_most_max_charged_cells_a_solve() {
        let r = rules();
        let mut f = Field::default();
        // a copper plane of 41,600 cells with a lever above every 16th cell: they reach more than the cap
        let plane: Vec<Cell> = (0..260).flat_map(|x| (0..160).map(move |z| [x, 0, z])).collect();
        f.put(&plane, COPPER);
        let levers: Vec<Cell> = (0..260).step_by(16).flat_map(|x| (0..160).step_by(16).map(move |z| [x, 1, z])).collect();
        f.put(&levers, LEVER);
        let changes = solve(&f, &r, &levers, 0, &mut Timers::default());
        assert_eq!(changes.len(), MAX_CHARGED);
    }

    #[test]
    fn circuit_shipped_data_loads() {
        // the parts are mostly shape variants (`lever_lever_u_on`), so the whole palette is read
        let names = crate::palette_names_with(include_str!("../../../data/blocks.json"), include_str!("../../../data/shapes.json")).unwrap();
        let r = Rules::from_json(include_str!("../../../data/circuits.json"), &names, &[]).unwrap();
        assert_eq!(r.conducts_tag(), "conducts");
        let id = |n: &str| u16::try_from(names.iter().position(|x| x == n).unwrap() + 1).unwrap();
        assert_eq!(r.part(id("lever_lever_u_on")).map(|p| p.kind), Some(PartKind::Source));
        assert_eq!(r.part(id("relay_relay_n_8")).map(|p| (p.delay, p.facing)), Some((8, Some(Facing::NegZ))));
    }

    #[test]
    fn circuit_pack_lever_on_its_own_block_runs_the_solver() {
        // a signed pack's block joins the palette after the base (id 8 here, after `stone`), and
        // its part is named `<pack>:<name>`; the solver reads it as it reads a base lever
        let mut names = names();
        names.push("vox-castle:lever".to_string());
        let text = r#"{"version": 1, "conducts_tag": "conducts", "parts": [{"name": "vox-castle:lever", "kind": "source"}]}"#;
        let r = Rules::from_json(text, &names, &["copper".to_string()]).unwrap();
        let pack_lever: u16 = 8;
        assert_eq!(r.part(pack_lever).map(|p| p.kind), Some(PartKind::Source));
        let mut f = Field::default();
        f.put(&[[0, 0, 0]], pack_lever);
        f.put(&row(1, 3), COPPER);
        let mut t = Timers::default();
        tick(&mut f, &r, &mut t, &[[0, 0, 0]], 0);
        assert_eq!(f.charge([1, 0, 0]), 14, "the copper next to the pack lever is charged");
        assert_eq!(f.charge([3, 0, 0]), 12, "and the charge runs on, one less a block");
        let off = tick(&mut f, &r, &mut t, &[], 1);
        assert!(off.iter().any(|c| matches!(c, Change::Clear { cell: [1, 0, 0] })), "{off:?}");
    }
}
