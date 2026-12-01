//! Wetness on block tops (docs/design/block-state.md §2 and §4): how far rain wets a block's top,
//! how it dries, and the sweep that reads the world a few chunks at a time, on the same chunk
//! rotation as the snow sweep (`snow::ChunkRotation`). As the snow rules, these are integer
//! arithmetic over the tick, the cell and [`roll`], so every server makes the same changes from
//! the same weather. Nothing here touches the network or the world's blocks: the caller applies the
//! values the sweep returns (kind `Wet`).
//!
//! A wetness is in 1/16 of a block, from 0 (dry) up to the block's `soak` in `data/blocks.json`
//! (`Rules::soak_hold`). Only a top takes wetness: a block with air directly above, which includes a
//! plant's ground (its root is air). A `Wet` state on a cell that is no longer a top (a block was
//! built over it) is read as well, so it dries.

use std::collections::HashMap;

use vox_core::state::Kind;
use vox_core::world::{CHUNK, Cell, ChunkKey, World};

use crate::sim::{Env, Rules};
use crate::snow::{ChunkRotation, successes, states_at};

/// Tops of one chunk read per read: the highest first (the top layer, then in z and x order), so
/// the surface is read before the caves under it. A chunk with more open tops than this leaves the
/// rest dry. A flat 32 by 32 layer of blocks has exactly this many tops.
pub const WET_CANDIDATES_PER_CHUNK: usize = 1024;
/// A chunk that already holds more states than this takes no new wetness (its other states, fire
/// and char and snow, come first). One read adds at most `WET_CANDIDATES_PER_CHUNK`, so the chunk
/// stays under its cap (`vox_core::state::MAX_STATES_PER_CHUNK`).
pub const WET_STATES_PER_CHUNK: usize = 3072;
/// Rain (tenths of mm/h) that wets a top: 0.3 mm/h, the same line the snow rule uses for snowfall.
const WET_RAIN_TENTHS: u16 = 3;
/// Air this warm (15 C), with the humidity at most `WARM_HUMIDITY`, dries a top faster.
const WARM_DC: i16 = 150;
const WARM_HUMIDITY: u8 = 60;

// The salts of the rolls one tick makes on a cell (see `sim::roll`), and their chances out of 256.
const SALT_WET: u8 = 50;
const WET_CHANCE: u8 = 120;
const SALT_DRY: u8 = 51;
const DRY_CHANCE: u8 = 40;
const DRY_WARM_CHANCE: u8 = 110;

/// The new wetness of one top after the `ticks` ticks a read covers. `depth` is its `Wet` state (0:
/// dry), `hold` the most it can take (the block's `soak`), `exposed` whether rain reaches the top
/// (`sim::exposed_in`). `ticks` is at least 1 (see [`WetSweep::step`]).
///
/// Rain that reaches the top (`exposed`, at least 0.3 mm/h, and not snowing: `Env::snowing` is rain
/// that falls as snow, at 0.5 C or colder) wets it by a sixteenth per step, up to `hold`. Otherwise
/// the top dries by a sixteenth per step, exposed or not, faster in warm dry air (15 C or more and
/// at most 60 % humidity). Snow falling does not wet a top, and it dries like dry weather. The steps are counted in expectation over the gap, as
/// the snow rule's are (`snow::successes`).
#[allow(clippy::too_many_arguments)]
pub fn step_wet(seed: u32, tick: u64, ticks: u64, cell: Cell, depth: u8, hold: u8, env: &Env, exposed: bool) -> u8 {
    let d = depth.min(hold);
    if exposed && env.rain_tenths >= WET_RAIN_TENTHS && !env.snowing {
        if d >= hold {
            return d;
        }
        let gained = successes(seed, tick, cell, SALT_WET, ticks, WET_CHANCE);
        return u64::from(d).saturating_add(gained).min(u64::from(hold)) as u8;
    }
    let warm = env.temp_dc >= WARM_DC && env.humidity <= WARM_HUMIDITY;
    let chance = if warm { DRY_WARM_CHANCE } else { DRY_CHANCE };
    // a dried step can only take what the top holds, so this fits a byte
    u64::from(d).saturating_sub(successes(seed, tick, cell, SALT_DRY, ticks, chance)) as u8
}

/// The sweep over the world's chunks for wetness. Each tick reads the chunks the snow sweep reads
/// (the same rotation), and a read covers the ticks since the chunk's last read.
#[derive(Debug, Default)]
pub struct WetSweep {
    rot: ChunkRotation,
    refused: usize,
}

impl WetSweep {
    pub fn new() -> Self {
        Self::default()
    }

    /// One sim tick. Returns the new `Wet` value of each cell that changed, chunk by chunk in the
    /// order read, each chunk in cell order. `env` gives a chunk's weather, asked once per read;
    /// `exposed` says whether rain reaches a cell, asked only when rain could wet it.
    pub fn step(
        &mut self,
        world: &World,
        rules: &Rules,
        tick: u64,
        seed: u32,
        env: &mut dyn FnMut(ChunkKey) -> Env,
        exposed: &mut dyn FnMut(Cell) -> bool,
    ) -> Vec<(Cell, u16)> {
        let mut out = Vec::new();
        for (key, gap) in self.rot.reads(world, tick) {
            let (changes, refused) = chunk(world, rules, key, Visit { tick, gap, seed }, env, exposed);
            self.refused += refused;
            out.extend(changes);
        }
        out
    }

    /// The new wetness this sweep refused since the last call (a chunk past [`WET_STATES_PER_CHUNK`]),
    /// and resets the count. The world counts these with the states a full chunk refuses.
    pub fn take_refused(&mut self) -> usize {
        std::mem::take(&mut self.refused)
    }
}

/// What one read of a chunk covers: the tick it is made at, the ticks since the chunk's last read
/// (`gap`, at least 1), and the seed.
#[derive(Clone, Copy)]
struct Visit {
    tick: u64,
    gap: u64,
    seed: u32,
}

/// The changes in one chunk, and how many new wetnesses it refused. Its tops (the highest
/// [`WET_CANDIDATES_PER_CHUNK`] in scan order) and its cells that hold a `Wet` state, each in cell
/// order.
fn chunk(
    world: &World,
    rules: &Rules,
    key: ChunkKey,
    visit: Visit,
    env: &mut dyn FnMut(ChunkKey) -> Env,
    exposed: &mut dyn FnMut(Cell) -> bool,
) -> (Vec<(Cell, u16)>, usize) {
    let e = env(key);
    let wet = states_at(world, key, Kind::Wet);
    // rain only wets, and only a chunk holding wet cells has anything to dry: a dry chunk with
    // none is not read at all, so a dry world costs nothing here
    if e.rain_tenths < WET_RAIN_TENTHS && wet.is_empty() {
        return (Vec::new(), 0);
    }
    let Some(ch) = world.chunk(key) else { return (Vec::new(), 0) };
    let o = key.origin();
    // read at the start of the read: a chunk past the limit takes no new wetness this read
    let held = world.states(key).map_or(0, |s| s.len());

    // cell to its hold (the block's soak, in sixteenths). The scan starts at the top layer, so a
    // chunk with more tops than the cap keeps the surface's and drops the ones under it.
    let mut cells: HashMap<Cell, u8> = HashMap::new();
    for y in (0..CHUNK).rev() {
        for z in 0..CHUNK {
            for x in 0..CHUNK {
                let cell = [o[0] + x, o[1] + y, o[2] + z];
                let hold = rules.soak_hold(ch.get(cell));
                if hold > 0 && cells.len() < WET_CANDIDATES_PER_CHUNK && world.get([cell[0], cell[1] + 1, cell[2]]) == 0 {
                    cells.insert(cell, hold);
                }
            }
        }
    }
    // a wet cell that is no longer a top (a block was built over it, or it has no soak) still dries
    for cell in wet {
        cells.entry(cell).or_insert_with(|| rules.soak_hold(ch.get(cell)));
    }
    let mut cells: Vec<(Cell, u8)> = cells.into_iter().collect();
    // cell order, so the changes come out the same on every server
    cells.sort_unstable();

    let mut out = Vec::new();
    let mut refused = 0;
    for (cell, hold) in cells {
        let stored = world.state(cell, Kind::Wet);
        // snow on the block keeps the rain off it: the wetness goes with the snow falling on
        if world.state(cell, Kind::Snow) > 0 {
            if stored != 0 {
                out.push((cell, 0));
            }
            continue;
        }
        let depth = stored.min(u16::from(hold)) as u8;
        // the exposure is only asked where rain could wet the top
        let open = e.rain_tenths >= WET_RAIN_TENTHS && exposed(cell);
        let new = step_wet(visit.seed, visit.tick, visit.gap, cell, depth, hold, &e, open);
        if u16::from(new) == stored {
            continue;
        }
        // a new wetness (a cell with none yet) waits while the chunk is past its limit; a wetness
        // that is already there can still change
        if stored == 0 && held > WET_STATES_PER_CHUNK {
            refused += 1;
            continue;
        }
        out.push((cell, u16::from(new)));
    }
    (out, refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim;
    use std::cell::{Cell as Counter, RefCell};
    use vox_core::palette_names;
    use vox_core::world::Bounds;

    const BLOCKS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json"));
    const SEED: u32 = 7;
    const CELL_AT: Cell = [5, 9, 5];

    fn palette() -> Vec<String> {
        palette_names(BLOCKS).unwrap()
    }

    fn id(name: &str) -> u16 {
        (palette().iter().position(|n| n == name).unwrap() + 1) as u16
    }

    fn rules() -> Rules {
        Rules::from_palette(&palette(), Some(BLOCKS))
    }

    /// Rain at 1 mm/h over air at 10 C.
    fn rain() -> Env {
        Env { temp_dc: 100, humidity: 90, wind_dms: [0, 0], rain_tenths: 10, snowing: false }
    }

    /// Dry, mild air at 10 C and 50 %.
    fn dry() -> Env {
        Env { temp_dc: 100, humidity: 50, wind_dms: [0, 0], rain_tenths: 0, snowing: false }
    }

    /// Warm dry air at 20 C and 40 %.
    fn warm_dry() -> Env {
        Env { temp_dc: 200, humidity: 40, wind_dms: [0, 0], rain_tenths: 0, snowing: false }
    }

    /// Snow falling at -5 C: rain's amount, but not rain.
    fn snowfall() -> Env {
        Env { temp_dc: -50, humidity: 90, wind_dms: [0, 0], rain_tenths: 30, snowing: true }
    }

    /// A sand top: its soak is 0.8, so 13 sixteenths.
    fn sand_hold() -> u8 {
        rules().soak_hold(id("sand"))
    }

    #[test]
    fn sand_soaks_to_thirteen_sixteenths_and_a_block_with_no_soak_takes_none() {
        assert_eq!(sand_hold(), 13, "0.8 of a block in sixteenths");
        assert_eq!(rules().soak_hold(id("snow")), 14, "0.9 rounds to 14");
        assert_eq!(rules().soak_hold(id("leaves")), 0, "no soak in blocks.json");
        assert_eq!(rules().soak_hold(0), 0, "air");
        let json = r#"{"blocks": [{"name": "a", "soak": 1.5}, {"name": "b", "soak": 0.5}, {"name": "c", "soak": "wet"}]}"#;
        let names: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let r = Rules::from_palette(&names, Some(json));
        assert_eq!(r.soak_hold(1), 0, "a soak past 1 is no soak");
        assert_eq!(r.soak_hold(2), 8, "a half is eight sixteenths");
        assert_eq!(r.soak_hold(3), 0, "a soak that is not a number is no soak");
    }

    #[test]
    fn rain_wets_an_open_top_a_sixteenth_at_a_time_up_to_its_soak() {
        let hold = sand_hold();
        let mut d = 0u8;
        for tick in 0..400 {
            let next = step_wet(SEED, tick, 1, CELL_AT, d, hold, &rain(), true);
            assert!(next == d || next == d + 1, "a tick wet more than a sixteenth: {d} to {next}");
            assert!(next <= hold, "wetness went past the soak: {next}");
            d = next;
        }
        assert_eq!(d, hold, "the top did not wet to its soak");
    }

    #[test]
    fn a_covered_top_gains_no_wetness_in_rain() {
        for tick in 0..300 {
            assert_eq!(step_wet(SEED, tick, 1, CELL_AT, 0, 13, &rain(), false), 0, "rain reached a covered top");
        }
    }

    #[test]
    fn snowfall_does_not_wet_a_top() {
        for tick in 0..300 {
            assert_eq!(step_wet(SEED, tick, 1, CELL_AT, 0, 13, &snowfall(), true), 0, "snow wetted a top");
        }
    }

    #[test]
    fn a_top_with_no_soak_takes_no_wetness() {
        for tick in 0..300 {
            assert_eq!(step_wet(SEED, tick, 1, CELL_AT, 0, 0, &rain(), true), 0);
        }
    }

    /// The ticks a top at `depth` takes to dry out in `env`, over one dry run of 2000 ticks.
    fn ticks_to_dry(depth: u8, env: &Env) -> u64 {
        let mut d = depth;
        for tick in 0..2000u64 {
            let next = step_wet(SEED, tick, 1, CELL_AT, d, 16, env, false);
            assert!(next == d || next + 1 == d, "drying took more than a sixteenth: {d} to {next}");
            d = next;
            if d == 0 {
                return tick + 1;
            }
        }
        panic!("the top never dried");
    }

    #[test]
    fn a_wet_top_dries_a_sixteenth_at_a_time_and_warm_dry_air_dries_it_faster() {
        let mild = ticks_to_dry(16, &dry());
        let warm = ticks_to_dry(16, &warm_dry());
        // about 16 × 256 / 40 = 102 ticks mild, 16 × 256 / 110 = 37 warm
        assert!((60..=150).contains(&mild), "mild drying took {mild} ticks");
        assert!(warm * 2 < mild, "warm dry air took {warm} ticks, mild {mild}: not faster");
        // humid warm air is not dry: it dries like mild air
        let humid = Env { humidity: 80, ..warm_dry() };
        let slow = ticks_to_dry(16, &humid);
        assert!(slow * 2 > warm, "humid warm air dried in {slow} ticks, as fast as dry air");
    }

    #[test]
    fn rain_stops_drying_and_snow_dries_like_dry_weather() {
        // rain wets a top that is drying: it does not dry under it
        let mut d = 8u8;
        for tick in 0..200 {
            let next = step_wet(SEED, tick, 1, CELL_AT, d, 13, &rain(), true);
            assert!(next >= d, "a top dried in rain");
            d = next;
        }
        // snow dries a wet top like dry weather does
        let fell = (0..2000u64).fold(16u8, |d, t| step_wet(SEED, t, 1, CELL_AT, d, 16, &snowfall(), true));
        assert_eq!(fell, 0, "snow kept a wet top wet");
    }

    #[test]
    fn a_read_over_a_gap_gains_the_gap_in_expectation() {
        // 1000 tops, each read over 8 ticks: 8 × 120 / 256 = 3.75 sixteenths on average
        let total: u64 = (0..1000)
            .map(|i| {
                let cell = [i, 9, 0];
                u64::from(step_wet(SEED, 50, 8, cell, 0, 16, &rain(), true))
            })
            .sum();
        assert!((3500..=4000).contains(&total), "a gap of 8 ticks wetted {total} over 1000 tops, not about 3750");
    }

    /// One sweep of one tick over `world` in `env`, with a fresh sweep (so it reads each chunk once).
    fn one_tick(world: &World, tick: u64, env: Env) -> Vec<(Cell, u16)> {
        let mut sweep = WetSweep::new();
        let mut cache = HashMap::new();
        let mut exposed = |c: Cell| sim::exposed_in(world, c, &mut cache);
        let mut e = |_: ChunkKey| env;
        sweep.step(world, &rules(), tick, SEED, &mut e, &mut exposed)
    }

    /// A sand floor at y = 3, and a stone block at [5, 4, 5] on the sand at [5, 3, 5]: the sand under
    /// it is covered, so it is not a top.
    fn sand_floor() -> World {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        for z in 0..8 {
            for x in 0..8 {
                world.set([x, 3, z], id("sand"));
            }
        }
        world.set([5, 4, 5], id("stone"));
        world
    }

    #[test]
    fn only_open_tops_take_wetness() {
        let mut world = sand_floor();
        for tick in 1..=200 {
            for (c, d) in one_tick(&world, tick, rain()) {
                world.set_state(c, Kind::Wet, d).unwrap();
            }
        }
        assert_eq!(world.state([1, 3, 1], Kind::Wet), sand_hold() as u16, "an open top did not wet");
        assert_eq!(world.state([5, 3, 5], Kind::Wet), 0, "a sand top under a block was wetted");
        // the stone is an open top too (air above it), with a soak of 0.1: two sixteenths
        assert_eq!(world.state([5, 4, 5], Kind::Wet), rules().soak_hold(id("stone")) as u16, "the stone top did not wet to its soak");
    }

    #[test]
    fn snow_on_a_top_clears_its_wetness_and_a_burning_top_is_read_as_any_other() {
        let mut world = sand_floor();
        world.set_state([1, 3, 1], Kind::Wet, 9).unwrap();
        world.set_state([1, 3, 1], Kind::Snow, 2).unwrap();
        assert!(one_tick(&world, 1, dry()).contains(&([1, 3, 1], 0)), "snow kept the wetness");
        // a burning top is not cleared: rain can wet it, and a wet enough one goes out (sim.rs)
        world.set_state([2, 3, 2], Kind::Burning, 500).unwrap();
        world.set_state([2, 3, 2], Kind::Wet, 3).unwrap();
        for tick in 1..=60 {
            for (c, d) in one_tick(&world, tick, rain()) {
                world.set_state(c, Kind::Wet, d).unwrap();
            }
        }
        assert!(world.state([2, 3, 2], Kind::Wet) > 3, "rain did not wet a burning top");
        assert_eq!(world.state([2, 3, 2], Kind::Burning), 500, "the wetting took the fire");
    }

    #[test]
    fn a_stale_wet_state_on_a_covered_block_dries() {
        let mut world = sand_floor();
        world.set_state([5, 3, 5], Kind::Wet, 6).unwrap();
        let mut changed = Vec::new();
        for tick in 1..=600 {
            for (c, d) in one_tick(&world, tick, dry()) {
                world.set_state(c, Kind::Wet, d).unwrap();
                changed.push(c);
            }
        }
        assert_eq!(world.state([5, 3, 5], Kind::Wet), 0, "a covered wet top kept its wetness");
        assert!(changed.contains(&[5, 3, 5]));
    }

    #[test]
    fn a_chunk_reads_at_most_its_candidate_cap_of_tops() {
        // a checkerboard of sand in one chunk: every block with air above it is a top, 16384 of them
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        let sand = id("sand");
        for y in 0..CHUNK {
            for z in 0..CHUNK {
                for x in 0..CHUNK {
                    if (x + y + z) % 2 == 0 {
                        world.set([x, y, z], sand);
                    }
                }
            }
        }
        let asked = RefCell::new(Vec::new());
        let mut exposed = |c: Cell| {
            asked.borrow_mut().push(c);
            true
        };
        let mut env = |_: ChunkKey| rain();
        let mut sweep = WetSweep::new();
        sweep.step(&world, &rules(), 1, SEED, &mut env, &mut exposed);
        let asked = asked.into_inner();
        assert!(!asked.is_empty(), "the chunk's tops were not read");
        assert!(asked.len() <= WET_CANDIDATES_PER_CHUNK, "{} tops read in one chunk, over the cap of {WET_CANDIDATES_PER_CHUNK}", asked.len());
        // the cap is spent from the top: the two top layers (512 tops each) are the 1024 read, and
        // none of the 14 layers under them
        assert_eq!(asked.len(), WET_CANDIDATES_PER_CHUNK, "the cap was not reached");
        assert!(asked.iter().all(|c| c[1] >= CHUNK - 2), "a top under the surface was read before it");
    }

    /// Chunk 0 of `world` gets `n` `Char` states on air above the sand (none on a top).
    fn with_states(world: &mut World, n: usize) {
        let mut left = n;
        'fill: for y in 16..CHUNK {
            for z in 0..CHUNK {
                for x in 0..CHUNK {
                    if left == 0 {
                        break 'fill;
                    }
                    world.set_state([x, y, z], Kind::Char, 1).unwrap();
                    left -= 1;
                }
            }
        }
        assert_eq!(left, 0, "the chunk has room for {n} states");
    }

    #[test]
    fn a_chunk_past_its_wet_state_limit_takes_no_new_wetness() {
        // at the limit, a chunk still takes wetness; one state past it, it does not, and the
        // refusals are counted
        let mut at_limit = sand_floor();
        with_states(&mut at_limit, WET_STATES_PER_CHUNK);
        let mut sweep = WetSweep::new();
        let mut cache = HashMap::new();
        let mut exposed = |c: Cell| sim::exposed_in(&at_limit, c, &mut cache);
        let mut env = |_: ChunkKey| rain();
        let changes = sweep.step(&at_limit, &rules(), 1, SEED, &mut env, &mut exposed);
        assert!(!changes.is_empty(), "a chunk at the limit took no wetness");
        assert_eq!(sweep.take_refused(), 0);

        let mut over = sand_floor();
        with_states(&mut over, WET_STATES_PER_CHUNK + 1);
        let mut sweep = WetSweep::new();
        let mut cache = HashMap::new();
        let mut exposed = |c: Cell| sim::exposed_in(&over, c, &mut cache);
        let mut env = |_: ChunkKey| rain();
        let changes = sweep.step(&over, &rules(), 1, SEED, &mut env, &mut exposed);
        assert!(changes.is_empty(), "a chunk past its limit took new wetness: {changes:?}");
        assert!(sweep.take_refused() > 0, "the refused wetness was not counted");
    }

    #[test]
    fn a_dry_chunk_with_nothing_wet_is_not_read() {
        let world = sand_floor();
        let calls = Counter::new(0usize);
        let mut exposed = |_: Cell| {
            calls.set(calls.get() + 1);
            true
        };
        let mut env = |_: ChunkKey| dry();
        WetSweep::new().step(&world, &rules(), 1, SEED, &mut env, &mut exposed);
        assert_eq!(calls.get(), 0, "a dry world asked about exposure");
    }

    /// A floor of sand and dirt tops with a few stone blocks over them, in four chunks.
    fn wet_world() -> World {
        let mut world = World::new(Bounds::default(), palette().len() as u16);
        let (sand, dirt, stone) = (id("sand"), id("dirt"), id("stone"));
        for z in 0..40 {
            for x in 0..40 {
                world.set([x, 3, z], if (x / 8 + z / 8) % 2 == 0 { sand } else { dirt });
            }
        }
        let mut s: u32 = 0x2545_F491;
        for y in 4..8 {
            for z in 0..40 {
                for x in 0..40 {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    if s.is_multiple_of(9) {
                        world.set([x, y, z], stone);
                    }
                }
            }
        }
        world
    }

    /// Weather that changes with the tick: rain and snow spells, dry ones, mild and warm air.
    fn weather(tick: u64) -> Env {
        let temp_dc = -20 + ((tick * 17) % 260) as i16;
        let precipitating = (tick / 50) % 3 != 2;
        Env {
            temp_dc,
            humidity: (40 + (tick * 7) % 60) as u8,
            wind_dms: [((tick * 11) % 141) as i16 - 70, 0],
            rain_tenths: if precipitating { 30 } else { 0 },
            snowing: precipitating && temp_dc <= 5,
        }
    }

    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// Every chunk's wet states, in key order, as bytes (the keys and the encoded blobs).
    fn encode_wet(world: &World) -> Vec<u8> {
        let mut out = Vec::new();
        for k in world.state_chunks() {
            out.extend_from_slice(&k.0.map(|v| v.to_le_bytes()).concat());
            let blob = world.states(k).map(|s| s.encode()).unwrap_or_default();
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(&blob);
        }
        out
    }

    /// Runs the wet sweep for `ticks` ticks over `wet_world` and writes its changes back. Returns
    /// the encoded wet states and how many values changed.
    fn run_wet(ticks: u64) -> (Vec<u8>, usize) {
        let mut world = wet_world();
        let rules = rules();
        let mut sweep = WetSweep::new();
        let mut changed = 0;
        for tick in 1..=ticks {
            let mut cache = HashMap::new();
            let changes = {
                let mut exposed = |c: Cell| sim::exposed_in(&world, c, &mut cache);
                let mut env = |_: ChunkKey| weather(tick);
                sweep.step(&world, &rules, tick, SEED, &mut env, &mut exposed)
            };
            changed += changes.len();
            for (c, d) in changes {
                world.set_state(c, Kind::Wet, d).expect("a chunk at its state cap");
            }
        }
        (encode_wet(&world), changed)
    }

    /// The FNV-1a of the wet states of `wet_world` after 600 ticks (see `run_wet`). It pins the
    /// rules, their salts, the sweep's order and the weather above. Recompute it only when one of
    /// those changes on purpose.
    const GOLDEN_WET_600: u64 = 0x0dd6_48ea_9942_27a7;

    #[test]
    fn a_600_tick_wetting_is_deterministic() {
        let (a, changed_a) = run_wet(600);
        let (b, changed_b) = run_wet(600);
        assert_eq!(a, b, "two runs from scratch differ");
        assert_eq!(changed_a, changed_b);
        assert!(changed_a > 100, "the weather did little: {changed_a} changes");
        let h = fnv1a(&a);
        eprintln!("600-tick wetting: {} bytes, {changed_a} changes, fnv1a {h:#018x}", a.len());
        assert_eq!(h, GOLDEN_WET_600);
    }
}
