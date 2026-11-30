//! Snow on top of blocks (docs/design/block-state.md §2 and §4): how deep the snow on each top
//! is, how it gathers, melts and blows off, and the sweep that reads the world a few chunks at a
//! time. The rules are integer arithmetic over the tick, the cell and [`roll`], as fire's are, so
//! every server makes the same changes from the same weather. Nothing here touches the network
//! or the world's blocks: the caller applies the depths the sweep returns (kind `Snow`).
//!
//! A depth is in 1/16 of a block, from 0 (none) up to the block's `snow_hold` in
//! `data/blocks.json`. Snow gathers only on a top that rain can reach (`sim::exposed_in`).

use std::collections::{HashMap, HashSet};

use vox_art::grow::Species;
use vox_core::biome::CELL;
use vox_core::state::Kind;
use vox_core::world::{CHUNK, Cell, ChunkKey, World};

use crate::flora::Flora;
use crate::sim::{Env, Rules, roll};

/// Chunks the sweep reads in one sim tick. A world with more chunks takes `n / 4` ticks to read
/// them all (rounded up), so the cost of a tick does not grow with the world.
pub const SNOW_CHUNKS_PER_TICK: usize = 4;
/// The hold of a plant's ground block when the palette gives the leaves no hold: the leaves'
/// hold in `data/blocks.json`.
const PLANT_HOLD_FALLBACK: u8 = 10;
/// The warmest air (tenths of a degree C) that snow stays in: warmer, it melts.
const FREEZING_DC: i16 = 5;
/// Horizontal wind (dm/s) that blows the snow off: 6 m/s. A gust is compared as squares, which
/// is the same as the integer hypot being at least this.
const GUST_DMS: i64 = 60;

// The salts of the rolls one tick makes on a cell (see `sim::roll`), and their chances out of 256.
const SALT_GAIN: u8 = 40;
const GAIN_CHANCE: u8 = 90;
const SALT_MELT: u8 = 41;
const MELT_CHANCE: u8 = 120;
const SALT_GUST: u8 = 42;
const GUST_CHANCE: u8 = 40;

/// The new snow depth of one top after `ticks` ticks of weather. `depth` is its `Snow` state (0:
/// none), `hold` the most it can carry, and `exposed` whether rain can reach the top
/// (`sim::exposed_in`). `ticks` is the number of ticks the read stands for (1 for a read per
/// tick; see [`SnowSweep::step`]).
///
/// Each tick rolls once per rule, so over `ticks` ticks the steps are counted in expectation:
/// `ticks × chance / 256` of them, with the fraction decided by one roll (see [`successes`]).
/// Cold snowfall adds a sixteenth per step to an exposed top, up to `hold`. Warm air takes a
/// sixteenth off per step, exposed or not: a thaw melts a roof's snow too. A gust of at least
/// 6 m/s takes all of it off an exposed top, after any change the cold or warm air made. A
/// covered top gains nothing, and no gust reaches it.
#[allow(clippy::too_many_arguments)]
pub fn step_cell(seed: u32, tick: u64, ticks: u64, cell: Cell, depth: u8, hold: u8, env: &Env, exposed: bool) -> u8 {
    let mut d = depth;
    if env.temp_dc > FREEZING_DC {
        if d > 0 {
            d = d.saturating_sub(clamp_u8(successes(seed, tick, cell, SALT_MELT, ticks, MELT_CHANCE)));
        }
    } else if env.snowing && exposed && d < hold {
        let gained = successes(seed, tick, cell, SALT_GAIN, ticks, GAIN_CHANCE);
        d = clamp_u8(u64::from(d).saturating_add(gained)).min(hold);
    }
    if exposed && d > 0 && gusting(env) && roll(seed, tick, cell, SALT_GUST) < gust_chance(ticks) {
        d = 0;
    }
    d
}

/// How many of `ticks` rolls at `chance` (out of 256) succeed: `ticks × chance / 256` in
/// expectation. The whole part is the number of successes, and one roll at `tick` decides the
/// rest, so one tick is exactly `roll < chance`, as one roll per tick always was. The work is the
/// same for any gap, so a read after a long gap costs what one after a short gap does.
pub(crate) fn successes(seed: u32, tick: u64, cell: Cell, salt: u8, ticks: u64, chance: u8) -> u64 {
    let total = ticks.max(1).saturating_mul(u64::from(chance));
    let rest = (total % 256) as u8;
    total / 256 + u64::from(roll(seed, tick, cell, salt) < rest)
}

/// The chance (out of 256) that a gust takes the snow in `ticks` ticks, as the union bound of
/// each tick's `GUST_CHANCE`. Exact for one tick; a little high over a longer gap.
fn gust_chance(ticks: u64) -> u8 {
    clamp_u8(ticks.max(1).saturating_mul(u64::from(GUST_CHANCE)))
}

/// `n` as a byte, capped at 255.
fn clamp_u8(n: u64) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

/// Is the horizontal wind at least [`GUST_DMS`]? Squares, so no root is taken.
fn gusting(env: &Env) -> bool {
    let [x, z] = env.wind_dms.map(i64::from);
    x * x + z * z >= GUST_DMS * GUST_DMS
}

/// Is `species` one whose ground block takes snow? The trees, and a snag (a dead tree): their
/// crowns are the snow's usual place. Shrubs and ground cover take none (design §4). A local
/// list, not `sim::plant_burn`: what burns is a different question from what holds snow.
pub(crate) fn snow_plant(species: Species) -> bool {
    matches!(
        species,
        Species::Oak
            | Species::Birch
            | Species::Acacia
            | Species::SwampTree
            | Species::AutumnMaple
            | Species::Pine
            | Species::SnowPine
            | Species::Palm
            | Species::Snag
    )
}

/// The hold of a plant's ground block: the leaves' hold, since a tree's ground takes the depth of
/// its leaves (`data/blocks.json`), or `PLANT_HOLD_FALLBACK` when the palette gives the leaves none.
fn plant_hold(rules: &Rules, palette: &[String]) -> u8 {
    let leaves = palette.iter().position(|n| n == "leaves").map_or(0, |i| (i + 1) as u16);
    match rules.snow_hold(leaves) {
        0 => PLANT_HOLD_FALLBACK,
        hold => hold,
    }
}

/// The chunk rotation the weather sweeps share (snow here, wetness in `wet.rs`). Each tick reads up
/// to [`SNOW_CHUNKS_PER_TICK`] chunks in key order, from where the last tick stopped, so every chunk
/// is read in turn.
///
/// A read covers every tick since the chunk's previous read, not just this one. That keeps a
/// chunk's rates the same whatever the world's chunk count: with `n` chunks each is read about
/// once every `n / 4` ticks, and each read rolls for all of them. The weather a read sees is
/// the weather of its own tick, applied across the gap.
#[derive(Debug, Default)]
pub(crate) struct ChunkRotation {
    /// the chunks with blocks in, sorted (`World::keys`). Kept between ticks: rebuilt only when
    /// the world's chunk count changes, since sorting every chunk every tick is the cost to avoid.
    keys: Vec<ChunkKey>,
    /// the chunk count `keys` was made at
    count: usize,
    /// where the next tick starts, in `keys`
    next: usize,
    /// the tick each chunk was last read at. A chunk not here has not been read yet.
    last_read: HashMap<ChunkKey, u64>,
}

impl ChunkRotation {
    /// The chunks this tick reads, each with the ticks its read covers (`gap`, at least 1).
    pub(crate) fn reads(&mut self, world: &World, tick: u64) -> Vec<(ChunkKey, u64)> {
        if self.count != world.chunk_count() {
            self.rebuild(world);
        }
        let n = self.keys.len();
        if n == 0 {
            return Vec::new();
        }
        self.next %= n;
        let count = n.min(SNOW_CHUNKS_PER_TICK);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let key = self.keys[(self.next + i) % n];
            // the first read of a chunk covers one tick; later ones cover the ticks since the last
            let gap = self.last_read.insert(key, tick).map_or(1, |last| tick.saturating_sub(last).max(1));
            out.push((key, gap));
        }
        self.next = (self.next + count) % n;
        out
    }

    /// Takes the chunk list again and forgets the last read of any chunk no longer in it.
    fn rebuild(&mut self, world: &World) {
        self.keys = world.keys();
        self.count = world.chunk_count();
        let keys = &self.keys;
        self.last_read.retain(|k, _| keys.binary_search(k).is_ok());
    }
}

/// The snow sweep over the world's chunks (see [`ChunkRotation`]).
#[derive(Debug, Default)]
pub struct SnowSweep {
    rot: ChunkRotation,
}

impl SnowSweep {
    pub fn new() -> Self {
        Self::default()
    }

    /// One sim tick. Returns the new `Snow` depth of each top that changed: a chunk's plant
    /// anchors first, then its blocks in cell order, chunk by chunk in the order read. `env` gives
    /// a chunk's weather (asked once per chunk read, before anything else); `exposed` says whether
    /// rain reaches a cell (asked only where the answer can change the result).
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        world: &World,
        rules: &Rules,
        flora: &mut Flora,
        palette: &[String],
        tick: u64,
        seed: u32,
        env: &mut dyn FnMut(ChunkKey) -> Env,
        exposed: &mut dyn FnMut(Cell) -> bool,
    ) -> Vec<(Cell, u16)> {
        let skips = rules.root_skips();
        let hold = plant_hold(rules, palette);
        let mut out = Vec::new();
        for (key, gap) in self.rot.reads(world, tick) {
            let visit = Visit { tick, gap, seed, plant_hold: hold };
            out.extend(chunk(world, rules, flora, palette, &skips, key, visit, env, exposed));
        }
        out
    }
}

/// What one read of a chunk covers: the tick it is made at, the ticks since the chunk's last read
/// (`gap`, at least 1), the seed, and the hold a plant's ground block takes.
#[derive(Clone, Copy)]
struct Visit {
    tick: u64,
    gap: u64,
    seed: u32,
    plant_hold: u8,
}

/// The changes in one chunk: its snowing plants' anchors, then its blocks that hold snow on a top.
#[allow(clippy::too_many_arguments)]
fn chunk(
    world: &World,
    rules: &Rules,
    flora: &mut Flora,
    palette: &[String],
    skips: &dyn Fn(u16) -> bool,
    key: ChunkKey,
    visit: Visit,
    env: &mut dyn FnMut(ChunkKey) -> Env,
    exposed: &mut dyn FnMut(Cell) -> bool,
) -> Vec<(Cell, u16)> {
    let e = env(key);
    let snowy = states_at(world, key, Kind::Snow);
    // snow gathers only where it snows, and only a chunk with snow on it can lose any: a chunk
    // with neither has nothing to change, and a dry world reads no blocks at all
    if !e.snowing && snowy.is_empty() {
        return Vec::new();
    }
    let o = key.origin();
    let mut out = Vec::new();

    // a plant's anchor is its ground block. Only the trees and a snag take snow this way
    // (`snow_plant`); the anchor is then not read as a block, so it is not changed twice in one tick
    let mut anchors: Vec<Cell> = Vec::new();
    for cx in o[0].div_euclid(CELL)..=(o[0] + CHUNK - 1).div_euclid(CELL) {
        for cz in o[2].div_euclid(CELL)..=(o[2] + CHUNK - 1).div_euclid(CELL) {
            let anchor = flora
                .at_cell([cx, cz], world, palette, skips)
                .filter(|p| ChunkKey::of(p.anchor) == key && snow_plant(p.species))
                .map(|p| p.anchor);
            anchors.extend(anchor);
        }
    }
    for &a in &anchors {
        // an air anchor (the ground was dug out under a plant) holds no snow
        if world.get(a) != 0 {
            out.extend(next_depth(world, visit, a, visit.plant_hold, &e, exposed));
        }
    }

    // a block's top takes snow when it holds some and has air directly above. A top already
    // holding snow is read as well, covered or not, so it can melt; and a `Snow` state on a block
    // that holds none is stale, and is read (at hold 0) so it is cleared
    let Some(ch) = world.chunk(key) else { return out };
    for y in 0..CHUNK {
        for z in 0..CHUNK {
            for x in 0..CHUNK {
                let cell = [o[0] + x, o[1] + y, o[2] + z];
                let hold = rules.snow_hold(ch.get(cell));
                let top = hold > 0 && world.get([cell[0], cell[1] + 1, cell[2]]) == 0;
                let snowed = !snowy.is_empty() && snowy.contains(&cell);
                if !(top || snowed) || anchors.contains(&cell) {
                    continue;
                }
                out.extend(next_depth(world, visit, cell, hold, &e, exposed));
            }
        }
    }
    out
}

/// The cells of chunk `key` that hold a `kind` state. A state is kept by its index in the chunk,
/// which `vox_core::world` lays out as x fastest, then z, then y; each index is turned back here.
pub(crate) fn states_at(world: &World, key: ChunkKey, kind: Kind) -> HashSet<Cell> {
    let Some(states) = world.states(key) else { return HashSet::new() };
    let o = key.origin();
    let side = CHUNK as usize;
    states
        .iter()
        .filter(|(_, k, _)| *k == kind)
        .map(|(idx, _, _)| {
            let i = usize::from(idx);
            [o[0] + (i % side) as i32, o[1] + (i / (side * side)) as i32, o[2] + ((i / side) % side) as i32]
        })
        .collect()
}

/// The new `Snow` value of the top at `cell`, when it differs from the stored one, after the ticks
/// `visit` covers. A stored value past the hold (a state from a bad blob) is read as the hold. A
/// burning cell holds no snow: `kindle` clears it, and this stops the sweep giving it back.
fn next_depth(world: &World, visit: Visit, cell: Cell, hold: u8, e: &Env, exposed: &mut dyn FnMut(Cell) -> bool) -> Option<(Cell, u16)> {
    let stored = world.state(cell, Kind::Snow);
    if world.state(cell, Kind::Burning) != 0 {
        return (stored != 0).then_some((cell, 0));
    }
    let depth = stored.min(u16::from(hold)) as u8;
    // the exposure is only asked where it can matter: snow falling or snow on the top
    let open = (e.snowing || depth > 0) && exposed(cell);
    let new = step_cell(visit.seed, visit.tick, visit.gap, cell, depth, hold, e, open);
    (u16::from(new) != stored).then_some((cell, u16::from(new)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim;
    use std::collections::HashMap;
    use vox_core::palette_names;
    use vox_core::world::Bounds;

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));
    const SEED: u32 = 7;

    fn palette() -> Vec<String> {
        palette_names(BLOCKS).unwrap()
    }

    fn id(name: &str) -> u16 {
        (palette().iter().position(|n| n == name).unwrap() + 1) as u16
    }

    fn rules() -> Rules {
        Rules::from_palette(&palette(), Some(BLOCKS))
    }

    /// Cold snowfall on an open top.
    fn snowing() -> Env {
        Env { temp_dc: -50, humidity: 90, wind_dms: [0, 0], rain_tenths: 30, snowing: true }
    }

    /// Calm, cold, no snow falling.
    fn calm() -> Env {
        Env { temp_dc: -50, humidity: 50, wind_dms: [0, 0], rain_tenths: 0, snowing: false }
    }

    /// Warm air, no rain.
    fn warm() -> Env {
        Env { temp_dc: 100, humidity: 30, wind_dms: [0, 0], rain_tenths: 0, snowing: false }
    }

    const CELL_AT: Cell = [5, 9, 5];

    #[test]
    fn cold_snowfall_builds_up_to_the_hold_and_no_further() {
        let mut d = 0u8;
        for tick in 0..400 {
            let next = step_cell(SEED, tick, 1, CELL_AT, d, 10, &snowing(), true);
            assert!(next == d || next == d + 1, "a tick added more than a sixteenth: {d} to {next}");
            assert!(next <= 10, "snow went past the hold: {next}");
            d = next;
        }
        assert_eq!(d, 10, "snow did not reach the hold");
    }

    #[test]
    fn warm_air_melts_snow_a_sixteenth_at_a_time() {
        let mut d = 16u8;
        for tick in 0..400 {
            let next = step_cell(SEED, tick, 1, CELL_AT, d, 16, &warm(), true);
            assert!(next == d || next + 1 == d, "a tick melted more than a sixteenth: {d} to {next}");
            d = next;
        }
        assert_eq!(d, 0, "the snow did not melt");
    }

    #[test]
    fn a_gust_of_six_metres_a_second_takes_all_the_snow_off() {
        // 40 and 40 dm/s is 5.7 m/s, under the gust
        let breeze = Env { wind_dms: [40, 40], ..calm() };
        let still = (0..300).fold(12u8, |d, t| step_cell(SEED, t, 1, CELL_AT, d, 16, &breeze, true));
        assert_eq!(still, 12, "a breeze under 6 m/s took the snow");
        let gale = Env { wind_dms: [60, 0], ..calm() };
        let mut d = 12u8;
        let mut fell = None;
        for t in 0..300 {
            let next = step_cell(SEED, t, 1, CELL_AT, d, 16, &gale, true);
            assert!(next == d || next == 0, "a gust took some of the snow, not all: {d} to {next}");
            if next == 0 && d > 0 {
                fell = Some(t);
                break;
            }
            d = next;
        }
        assert!(fell.is_some(), "a gust of 6 m/s never took the snow off");
    }

    #[test]
    fn a_covered_top_gains_no_snow_and_no_gust_reaches_it() {
        let gale = Env { wind_dms: [60, 0], ..calm() };
        for t in 0..300 {
            assert_eq!(step_cell(SEED, t, 1, CELL_AT, 7, 16, &gale, false), 7, "a gust reached a covered top");
            assert_eq!(step_cell(SEED, t, 1, CELL_AT, 7, 16, &calm(), false), 7, "calm air changed a covered top");
            assert_eq!(step_cell(SEED, t, 1, CELL_AT, 7, 16, &snowing(), false), 7, "snow gathered on a covered top");
        }
    }

    #[test]
    fn a_thaw_melts_covered_snow_too() {
        let mut d = 16u8;
        for tick in 0..400 {
            let next = step_cell(SEED, tick, 1, CELL_AT, d, 16, &warm(), false);
            assert!(next == d || next + 1 == d, "a tick melted more than a sixteenth: {d} to {next}");
            d = next;
        }
        assert_eq!(d, 0, "a roof kept its snow through a thaw");
    }

    #[test]
    fn a_top_with_no_hold_takes_no_snow() {
        for t in 0..300 {
            assert_eq!(step_cell(SEED, t, 1, CELL_AT, 0, 0, &snowing(), true), 0);
        }
    }

    #[test]
    fn a_read_over_a_gap_gains_the_gap_in_expectation() {
        // 1000 tops, each read over 8 ticks: 8 × 90 / 256 = 2.8 sixteenths on average
        let total: u64 = (0..1000)
            .map(|i| {
                let cell = [i, 9, 0];
                u64::from(step_cell(SEED, 50, 8, cell, 0, 16, &snowing(), true))
            })
            .sum();
        assert!((2700..=2925).contains(&total), "a gap of 8 ticks gained {total} over 1000 tops, not about 2812");
    }

    /// One sweep of one tick over `world` in `env`, with a fresh sweep (so it reads each chunk once).
    fn one_tick(world: &World, tick: u64, env: Env) -> Vec<(Cell, u16)> {
        let rules = rules();
        let pal = palette();
        let mut flora = Flora::new();
        let mut sweep = SnowSweep::new();
        let mut cache = HashMap::new();
        let mut exposed = |c: Cell| sim::exposed_in(world, c, &mut cache);
        let mut e = |_: ChunkKey| env;
        sweep.step(world, &rules, &mut flora, &pal, tick, SEED, &mut e, &mut exposed)
    }

    /// Chunks with one block each, in ten chunks along x: the keys are `[0..10, 0, 0]`.
    fn ten_chunks() -> (World, Vec<ChunkKey>) {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        let keys: Vec<ChunkKey> = (0..10).map(|i| ChunkKey([i, 0, 0])).collect();
        for k in &keys {
            world.set(k.origin(), id("leaves"));
        }
        (world, keys)
    }

    #[test]
    fn the_sweep_reads_four_chunks_a_tick_in_turn_and_wraps() {
        let (world, keys) = ten_chunks();
        let rules = rules();
        let mut flora = Flora::new();
        let mut sweep = SnowSweep::new();
        let pal = palette();
        let mut asked_per_tick: Vec<Vec<ChunkKey>> = Vec::new();
        for tick in 1..=3 {
            let mut asked = Vec::new();
            let mut cache = HashMap::new();
            let mut exposed = |c: Cell| sim::exposed_in(&world, c, &mut cache);
            let mut env = |k: ChunkKey| {
                asked.push(k);
                snowing()
            };
            sweep.step(&world, &rules, &mut flora, &pal, tick, SEED, &mut env, &mut exposed);
            asked_per_tick.push(asked);
        }
        // ten chunks: four, four, then the last two and the first two again
        assert_eq!(asked_per_tick[0], keys[0..4]);
        assert_eq!(asked_per_tick[1], keys[4..8]);
        assert_eq!(asked_per_tick[2], [keys[8], keys[9], keys[0], keys[1]]);
        let mut all: Vec<ChunkKey> = asked_per_tick.concat();
        all.sort();
        all.dedup();
        assert_eq!(all, keys, "three ticks did not reach every chunk");
    }

    /// Ticks until the leaves of a world reach their hold under cold snowfall, averaged over the
    /// leaves. The world has `chunks` chunks along x with 32 leaves in each, open to the sky.
    fn mean_fill_ticks(chunks: i32) -> f64 {
        let (rules, pal) = (rules(), palette());
        let leaves = id("leaves");
        let mut world = World::new(Bounds::default(), pal.len() as u16);
        let mut cells: Vec<Cell> = Vec::new();
        for c in 0..chunks {
            let o = ChunkKey([c, 0, 0]).origin();
            for x in 0..CHUNK {
                let cell = [o[0] + x, o[1], o[2]];
                world.set(cell, leaves);
                cells.push(cell);
            }
        }
        let mut filled: Vec<Option<u64>> = vec![None; cells.len()];
        let mut sweep = SnowSweep::new();
        let mut flora = Flora::new();
        for tick in 1..=3000u64 {
            let mut cache = HashMap::new();
            let changes = {
                let mut exposed = |c: Cell| sim::exposed_in(&world, c, &mut cache);
                let mut env = |_: ChunkKey| snowing();
                sweep.step(&world, &rules, &mut flora, &pal, tick, SEED, &mut env, &mut exposed)
            };
            for (c, d) in changes {
                world.set_state(c, Kind::Snow, d).unwrap();
            }
            for (i, c) in cells.iter().enumerate() {
                if filled[i].is_none() && world.state(*c, Kind::Snow) == 10 {
                    filled[i] = Some(tick);
                }
            }
            if filled.iter().all(Option::is_some) {
                break;
            }
        }
        assert!(filled.iter().all(Option::is_some), "not every leaf reached its hold");
        filled.iter().map(|t| t.unwrap() as f64).sum::<f64>() / cells.len() as f64
    }

    #[test]
    fn gain_time_does_not_depend_on_how_many_chunks_there_are() {
        let one = mean_fill_ticks(1);
        let forty = mean_fill_ticks(40);
        eprintln!("mean ticks to a full hold: 1 chunk {one:.1}, 40 chunks {forty:.1}");
        assert!(forty < 2.0 * one && one < 2.0 * forty, "1 chunk takes {one:.1} ticks, 40 chunks {forty:.1}");
    }

    #[test]
    fn a_stale_snow_state_on_a_block_that_holds_none_is_cleared() {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        world.set(CELL_AT, id("stone"));
        world.set_state(CELL_AT, Kind::Snow, 5).unwrap();
        assert_eq!(one_tick(&world, 1, snowing()), vec![(CELL_AT, 0)], "the stale snow was kept");
    }

    #[test]
    fn a_burning_top_holds_no_snow_however_much_falls() {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        world.set(CELL_AT, id("leaves"));
        world.set_state(CELL_AT, Kind::Snow, 6).unwrap();
        world.set_state(CELL_AT, Kind::Burning, 500).unwrap();
        for tick in 1..200 {
            for (c, d) in one_tick(&world, tick, snowing()) {
                world.set_state(c, Kind::Snow, d).unwrap();
            }
            assert_eq!(world.state(CELL_AT, Kind::Snow), 0, "a burning top gained snow at tick {tick}");
        }
    }

    #[test]
    fn the_snow_states_of_a_chunk_are_read_back_as_their_cells() {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        let cells = [[0, 0, 0], [31, 31, 31], [1, 2, 3], [-1, -1, -1]];
        for c in cells {
            world.set(c, id("leaves"));
            world.set_state(c, Kind::Snow, 4).unwrap();
        }
        world.set(CELL_AT, id("leaves"));
        world.set_state(CELL_AT, Kind::Char, 9).unwrap();
        let mut got: Vec<Cell> = states_at(&world, ChunkKey::of([0, 0, 0]), Kind::Snow).into_iter().collect();
        got.sort();
        let mut want: Vec<Cell> = cells.iter().copied().filter(|c| ChunkKey::of(*c) == ChunkKey::of([0, 0, 0])).collect();
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn the_plant_hold_is_the_leaves_hold_or_ten() {
        assert_eq!(plant_hold(&rules(), &palette()), 10, "the leaves' hold in blocks.json");
        assert_eq!(plant_hold(&Rules::from_palette(&palette(), None), &palette()), 10, "no file: the fallback");
        let json = r#"{"blocks": [{"name": "leaves", "snow_hold": 6}]}"#;
        assert_eq!(plant_hold(&Rules::from_palette(&["leaves".to_string()], Some(json)), &["leaves".to_string()]), 6);
    }

    /// A forest of leaves over 40 × 40 cells on a stone floor, as fire's tests build theirs.
    fn leafy_world() -> World {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        let (stone, leaves) = (id("stone"), id("leaves"));
        for z in 0..40 {
            for x in 0..40 {
                world.set([x, 3, z], stone);
            }
        }
        let mut s: u32 = 0x2545_F491;
        for y in 4..24 {
            for z in 0..40 {
                for x in 0..40 {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    if s % 10 < 6 {
                        world.set([x, y, z], leaves);
                    }
                }
            }
        }
        world
    }

    /// Weather that changes with the tick: cold and warm spells, snow and rain, gusts.
    fn weather(tick: u64) -> Env {
        let temp_dc = -60 + ((tick * 13) % 150) as i16;
        // two spells of 40 ticks with rain or snow, then one of 40 dry ones, in turn
        let precipitating = (tick / 40) % 3 != 2;
        Env {
            temp_dc,
            humidity: 80,
            wind_dms: [((tick * 11) % 141) as i16 - 70, ((tick * 5) % 61) as i16 - 30],
            rain_tenths: if precipitating { 30 } else { 0 },
            snowing: precipitating && temp_dc <= 5,
        }
    }

    /// Every chunk's snow states, in key order, as bytes (the encoded blobs, with their keys).
    fn encode_snow(world: &World) -> Vec<u8> {
        let mut out = Vec::new();
        for k in world.state_chunks() {
            out.extend_from_slice(&k.0.map(|v| v.to_le_bytes()).concat());
            let blob = world.states(k).map(|s| s.encode()).unwrap_or_default();
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(&blob);
        }
        out
    }

    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// Runs the sweep for `ticks` ticks over the leafy world and writes its changes back. Returns
    /// the encoded snow states and how many depths changed.
    fn run_snow(ticks: u64) -> (Vec<u8>, usize) {
        let mut world = leafy_world();
        let rules = rules();
        let mut flora = Flora::new();
        let mut sweep = SnowSweep::new();
        let pal = palette();
        let mut changed = 0;
        for tick in 1..=ticks {
            let mut cache = HashMap::new();
            let changes = {
                let mut exposed = |c: Cell| sim::exposed_in(&world, c, &mut cache);
                let mut env = |_: ChunkKey| weather(tick);
                sweep.step(&world, &rules, &mut flora, &pal, tick, SEED, &mut env, &mut exposed)
            };
            changed += changes.len();
            for (c, d) in changes {
                world.set_state(c, Kind::Snow, d).expect("a chunk at its state cap");
            }
        }
        (encode_snow(&world), changed)
    }

    /// The FNV-1a of the snow states of the leafy world after 600 ticks (see `run_snow`). It pins
    /// the rules, their salts, the sweep's order and the weather above. Recompute it only when one
    /// of those changes on purpose.
    const GOLDEN_SNOW_600: u64 = 0xb242_03ce_1433_b118;

    #[test]
    fn a_600_tick_snowfall_is_deterministic() {
        let (a, changed_a) = run_snow(600);
        let (b, changed_b) = run_snow(600);
        assert_eq!(a, b, "two runs from scratch differ");
        assert_eq!(changed_a, changed_b);
        assert!(changed_a > 100, "the snow did little: {changed_a} changes");
        let h = fnv1a(&a);
        eprintln!("600-tick snowfall: {} bytes, {changed_a} changes, fnv1a {h:#018x}", a.len());
        assert_eq!(h, GOLDEN_SNOW_600);
    }
}
