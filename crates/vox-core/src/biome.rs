//! Biomes: which kind of place a column of a world is (`docs/design/biomes.md`).
//!
//! The biomes themselves are data, `data/biomes.json`, compiled in here ([`table`]) so the server
//! and every client read the same table: a biome's ground, how it shapes the height field, how
//! it shifts the weather, how it tints the air, what grows there.
//!
//! On generated ground (an atlas) the biome comes from the map: two slow fields, temperature
//! and moisture, warped so borders wind, choose a land biome ([`land`]); a third field's peaks
//! make ash wastes; below the sea it's the sea, along the water line the beach ([`at`]).
//! Heights are blended across borders from the land biomes at the corners of a 16 m grid
//! ([`weights`]), so a dune field runs down into a meadow instead of stepping. A hand-built
//! world names one biome for all of it (its settings' `"biome"`; painted areas come later).
//!
//! Like `terrain`: integer noise and a fixed hash, and only exactly rounded `f32` arithmetic
//! (`+ - * /`, no transcendental functions), so the same seed gives the same biomes on every
//! machine, natively and in wasm. Changing the choice or the table changes every generated
//! world, so [`VERSION`] pins it and a world's settings record the version it was made with.

use std::sync::OnceLock;

use serde::Deserialize;

use crate::terrain::{noise, SEA};

/// The biome map this build makes. A world whose settings ask for another version still gets
/// its biomes' look and plants, but its ground was made by that other version.
pub const VERSION: u32 = 1;

/// A biome's index in the [`table`].
pub type BiomeId = u8;

/// The grid heights are blended over, blocks (16 m).
pub const BLEND: i32 = 64;

#[derive(Debug, Clone, Deserialize)]
pub struct Ground {
    /// the top block, by name; with more than one, each column picks one
    pub top: Vec<String>,
    pub under: String,
    /// how deep the `under` block goes, m
    pub under_m: f32,
    pub deep: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Shape {
    /// how strongly the shared height field's ups and downs show (1: as is)
    pub scale: f32,
    /// lifted by this much, m
    pub base_m: f32,
    /// dunes on top, up to this high, m
    pub dunes_m: f32,
    /// pulled this far (0-1) towards just above the water line: swamps
    pub flatten: f32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Shift {
    /// °C added to the air where you stand
    pub temperature: f32,
    /// added to the relative humidity (0-1)
    pub humidity: f32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Look {
    /// multiplies the haze's colour
    pub fog: [f32; 3],
    /// multiplies the sky's colours
    pub sky: [f32; 3],
    /// multiplies the sunlight
    pub light: f32,
    /// multiplies how far you can see through the haze
    pub haze: f32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Biome {
    pub id: String,
    pub name: String,
    pub ground: Ground,
    pub shape: Shape,
    pub climate: Shift,
    pub look: Look,
    /// tree and shrub species (`vox-art`'s grow) and how many per 100 m²
    pub plants: Vec<(String, f32)>,
    /// small plants and how many per m²
    pub cover: Vec<(String, f32)>,
    /// walking speed on its natural ground (its `ground.top` blocks), as a factor
    pub speed: f32,
    /// gravity anywhere in it, as a factor (space is light)
    #[serde(default = "one")]
    pub gravity: f32,
    /// its ambience: a loop in `assets/sounds/ambience/<name>.wav`, or none (silence)
    #[serde(default)]
    pub sound: Option<String>,
}

fn one() -> f32 {
    1.0
}

/// How a biome changes moving through it: a walking speed factor and a gravity factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rules {
    pub speed: f32,
    pub gravity: f32,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { speed: 1.0, gravity: 1.0 }
    }
}

/// The rules for someone standing in `biome` on a block named `ground` (`None` in the air):
/// slowed only on the biome's own natural ground, so a road through the desert is walked at
/// full speed; gravity everywhere in it. Kept within 0.2-1 (speed) and 0.1-1 (gravity), so data
/// can't make anyone faster or heavier than the server's move checks allow for.
pub fn rules(biome: BiomeId, ground: Option<&str>) -> Rules {
    let b = table().get(biome);
    let natural = ground.is_some_and(|g| b.ground.top.iter().any(|t| t == g));
    Rules {
        speed: if natural { b.speed.clamp(0.2, 1.0) } else { 1.0 },
        gravity: b.gravity.clamp(0.1, 1.0),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Table {
    pub version: u32,
    pub biomes: Vec<Biome>,
}

impl Table {
    /// A biome by its id (`"tundra"`).
    pub fn id(&self, name: &str) -> Option<BiomeId> {
        self.biomes.iter().position(|b| b.id == name).and_then(|i| BiomeId::try_from(i).ok())
    }

    pub fn get(&self, id: BiomeId) -> &Biome {
        &self.biomes[usize::from(id).min(self.biomes.len() - 1)]
    }
}

/// The biomes, from `data/biomes.json` (compiled in).
pub fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let t: Table = serde_json::from_str(include_str!("../../../data/biomes.json")).expect("data/biomes.json parses");
        assert!(!t.biomes.is_empty() && t.biomes.len() <= 64, "data/biomes.json: 1 to 64 biomes");
        t
    })
}

/// The ids the map itself uses, looked up once.
struct Ids {
    meadow: BiomeId,
    forest: BiomeId,
    desert: BiomeId,
    tundra: BiomeId,
    swamp: BiomeId,
    ash: BiomeId,
    beach: BiomeId,
    sea: BiomeId,
}

fn ids() -> &'static Ids {
    static IDS: OnceLock<Ids> = OnceLock::new();
    IDS.get_or_init(|| {
        let t = table();
        let id = |n: &str| t.id(n).unwrap_or_else(|| panic!("data/biomes.json has no {n}"));
        Ids {
            meadow: id("meadow"),
            forest: id("forest"),
            desert: id("desert"),
            tundra: id("tundra"),
            swamp: id("swamp"),
            ash: id("ash_wastes"),
            beach: id("beach"),
            sea: id("sea"),
        }
    })
}

/// Swamps only where the land is this low (blocks above the sea: 6 m); wet land higher up is forest.
const SWAMP_ABOVE_SEA: i32 = 24;

// salts keep the biome fields apart from the height field's octaves (0-2) and each other
const TEMP: u32 = 20;
const WET: u32 = 21;
const FIRE: u32 = 22;
const WARP: u32 = 23;
const JAG: u32 = 24;

/// The land biome the climate gives at atlas block `(x, z)`, ignoring the sea.
pub fn land(seed: u64, x: i32, z: i32) -> BiomeId {
    let i = ids();
    // warp: borders wind instead of following the noise's lattice (up to 48 m either way)
    let wx = x.saturating_add(((noise(seed, WARP, x, z, 512) - 32768) * 192 / 32768) as i32);
    let wz = z.saturating_add(((noise(seed, WARP + 8, x, z, 512) - 32768) * 192 / 32768) as i32);
    // 0..1024 each: broad (1 km lattice) with some smaller swings (256 m)
    let field = |o: u32| ((noise(seed, o, wx, wz, 4096) * 3 + noise(seed, o + 4, wx, wz, 1024)) / 256) as i32;
    let (t, m) = (field(TEMP), field(WET));
    let fire = (noise(seed, FIRE, wx, wz, 2048) / 64) as i32;
    if fire > 890 && t > 480 {
        i.ash
    } else if t < 300 {
        i.tundra
    } else if t > 650 && m < 430 {
        i.desert
    } else if t > 560 && m > 640 && crate::terrain::base_height(seed, x, z) < SEA + SWAMP_ABOVE_SEA {
        // swamps are lowlands: flattening a hilltop towards the water line would dig a pit
        i.swamp
    } else if m > 520 {
        i.forest
    } else {
        i.meadow
    }
}

/// The land biomes at the four corners of `(x, z)`'s 16 m cell, and how much of each (out of
/// 1024, bilinear): what heights are blended from.
pub fn weights(seed: u64, x: i32, z: i32) -> [(BiomeId, i32); 4] {
    let (cx, cz) = (x.div_euclid(BLEND), z.div_euclid(BLEND));
    let (fx, fz) = (x.rem_euclid(BLEND) * 1024 / BLEND, z.rem_euclid(BLEND) * 1024 / BLEND);
    let at = |i: i32, j: i32| land(seed, (cx + i).saturating_mul(BLEND), (cz + j).saturating_mul(BLEND));
    [
        (at(0, 0), (1024 - fx) * (1024 - fz) / 1024),
        (at(1, 0), fx * (1024 - fz) / 1024),
        (at(0, 1), (1024 - fx) * fz / 1024),
        (at(1, 1), fx * fz / 1024),
    ]
}

/// A height (blocks, from the shared field) as biome `b` shapes it at `(x, z)`.
pub fn shape(seed: u64, b: BiomeId, h: i32, x: i32, z: i32) -> i32 {
    let s = table().get(b).shape;
    let mut v = SEA as f32 + (h - SEA) as f32 * s.scale + s.base_m / crate::BLOCK_M;
    if s.dunes_m > 0.0 {
        // dunes: long ridges, sharper at the crest
        let n = noise(seed, JAG, x, z, 128) as f32 / 65536.0;
        v += (1.0 - (2.0 * n - 1.0).abs()).powi(2) * s.dunes_m / crate::BLOCK_M;
    }
    if s.flatten > 0.0 {
        v += ((SEA + 1) as f32 - v) * s.flatten;
    }
    v.round() as i32
}

/// The biome of atlas column `(x, z)` whose ground is at height `h` (blocks): the sea below the
/// water, the beach along it (except a swamp's shore), else the land biome, with a ragged edge (each column looks a few
/// metres off, by a hash, so borders aren't straight lines on the 4 m grid).
pub fn at(seed: u64, x: i32, z: i32, h: i32) -> BiomeId {
    let i = ids();
    if h < SEA {
        return i.sea;
    }
    let j = crate::terrain::mix(seed ^ 0xB10E ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (z as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
    let dx = (j & 31) as i32 - 16;
    let dz = ((j >> 8) & 31) as i32 - 16;
    let l = land(seed, x.saturating_add(dx), z.saturating_add(dz));
    // a swamp's shore is mud and reeds, not a beach (and a swamp lies just above the water)
    if h <= SEA + crate::whole_blocks(0.75) && l != i.swamp {
        return i.beach;
    }
    l
}

/// Where a world's biomes come from, read from its settings: a generated map (an atlas tile's
/// `"biomes": {"seed", "origin", "version"}`), or one biome for the whole world (`"biome"`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Map { seed: u64, origin: [i32; 2] },
    One(BiomeId),
}

impl Source {
    pub fn from_settings(v: &serde_json::Value) -> Option<Source> {
        if let Some(m) = v.get("biomes") {
            let seed = m.get("seed")?.as_u64()?;
            let o = m.get("origin")?.as_array()?;
            let origin = [i32::try_from(o.first()?.as_i64()?).ok()?, i32::try_from(o.get(1)?.as_i64()?).ok()?];
            return Some(Source::Map { seed, origin });
        }
        table().id(v.get("biome")?.as_str()?).map(Source::One)
    }

    /// The biome at world column `(x, z)`, given the ground's height there (blocks).
    pub fn at(&self, x: i32, z: i32, h: i32) -> BiomeId {
        match *self {
            Source::One(b) => b,
            Source::Map { seed, origin } => at(seed, origin[0].saturating_add(x), origin[1].saturating_add(z), h),
        }
    }

    /// The generated ground's height at world column `(x, z)`, where there is a map.
    pub fn height(&self, x: i32, z: i32) -> Option<i32> {
        match *self {
            Source::One(_) => None,
            Source::Map { seed, origin } => Some(crate::terrain::height(seed, origin[0].saturating_add(x), origin[1].saturating_add(z))),
        }
    }
}

/// A world's biomes as everyone sees them: where they come from ([`Source`]), with the painted
/// biomes over it (`entity::BiomePaint`, in entity order: a later one wins where they overlap).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lookup {
    pub source: Option<Source>,
    /// each painting's corner and size (cells) and its biome, oldest first
    pub paint: Vec<([i32; 2], [u16; 2], BiomeId)>,
}

impl Lookup {
    /// The painted biomes from a world's entities, oldest first. One naming a biome this build
    /// doesn't know is left out.
    pub fn set_paint<'a>(&mut self, paints: impl IntoIterator<Item = &'a crate::entity::BiomePaint>) {
        self.paint = paints.into_iter().filter_map(|b| table().id(&b.biome).map(|id| (b.at, b.size, id))).collect();
    }

    /// Does the world have biomes anywhere (a source, or something painted)?
    pub fn any(&self) -> bool {
        self.source.is_some() || !self.paint.is_empty()
    }

    /// The painted biome covering column `(x, z)`, if any: the newest one there.
    pub fn painted(&self, x: i32, z: i32) -> Option<BiomeId> {
        let (cx, cz) = (x.div_euclid(CELL), z.div_euclid(CELL));
        self.paint
            .iter()
            .rev()
            .find(|(at, size, _)| (at[0]..at[0] + i32::from(size[0])).contains(&cx) && (at[1]..at[1] + i32::from(size[1])).contains(&cz))
            .map(|(_, _, b)| *b)
    }

    /// The biome at column `(x, z)` whose ground is at `h`: painted, else the source's.
    pub fn at(&self, x: i32, z: i32, h: i32) -> Option<BiomeId> {
        self.painted(x, z).or_else(|| self.source.map(|s| s.at(x, z, h)))
    }

    /// The generated ground's height there, where the world has a map.
    pub fn height(&self, x: i32, z: i32) -> Option<i32> {
        self.source.and_then(|s| s.height(x, z))
    }
}

/// A plant rooted in a 4 m cell: which species (`vox-art`'s name), where in the cell (blocks
/// from its corner), and a seed to grow it from. Deterministic, so every client grows the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Rooted {
    pub species: String,
    pub at: [i32; 2],
    pub seed: u64,
}

/// The plant cell size, blocks (4 m).
pub const CELL: i32 = 16;

/// The tree or shrub (if any) rooted in world cell `(cx, cz)` of `biome`, for a world whose
/// plants are seeded by `seed`. Densities are per 100 m²; a 4 m cell is 16 m², so a density of
/// 2 roots a tree in about a third of the cells.
pub fn plant(seed: u64, biome: BiomeId, cx: i32, cz: i32) -> Option<Rooted> {
    let b = table().get(biome);
    let h = crate::terrain::mix(seed ^ 0x9_1A47 ^ (cx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (cz as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
    // a number in 0..1 from the hash, and a second one for the species
    let u = (h >> 40) as f32 / (1u64 << 24) as f32;
    let total: f32 = b.plants.iter().map(|(_, d)| d * 0.16).sum();
    if total <= 0.0 || u >= total.min(0.9) {
        return None;
    }
    let mut pick = u / total.min(0.9) * total;
    let species = b.plants.iter().find(|(_, d)| {
        pick -= d * 0.16;
        pick < 0.0
    })?;
    let at = [2 + ((h >> 8) & 0xF) as i32 % (CELL - 4), 2 + ((h >> 16) & 0xF) as i32 % (CELL - 4)];
    Some(Rooted { species: species.0.clone(), at, seed: crate::terrain::mix(h ^ 0x5EED) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_what_the_map_needs() {
        let t = table();
        assert_eq!(t.version, VERSION);
        for n in ["meadow", "forest", "desert", "tundra", "swamp", "ash_wastes", "beach", "sea", "space"] {
            assert!(t.id(n).is_some(), "{n}");
        }
        let _ = ids();
        // every block a biome names is a real block
        let blocks = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json")).unwrap();
        for b in &t.biomes {
            for name in b.ground.top.iter().chain([&b.ground.under, &b.ground.deep]) {
                assert!(blocks.contains(&format!("\"{name}\"")), "{}: no block {name}", b.id);
            }
        }
    }

    #[test]
    fn the_same_seed_the_same_biomes_and_every_land_biome_turns_up() {
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..4000 {
            let (x, z) = (i * 397 % 60_000, i * 811 % 60_000);
            let b = land(7, x, z);
            assert_eq!(b, land(7, x, z));
            seen.insert(b);
        }
        let i = ids();
        for b in [i.meadow, i.forest, i.desert, i.tundra, i.swamp, i.ash] {
            assert!(seen.contains(&b), "{} never turns up", table().get(b).id);
        }
        // and they change with the seed
        assert!((0..400).any(|k| land(7, k * 997, k * 311) != land(8, k * 997, k * 311)));
    }

    const GOLDEN: [&str; 12] =
        ["tundra", "meadow", "meadow", "tundra", "ash_wastes", "forest", "desert", "meadow", "forest", "meadow", "ash_wastes", "meadow"];

    #[test]
    fn golden() {
        // pins the map: these change only if the biome function or table changes (bump VERSION)
        let got: Vec<&str> = (0..12).map(|k| table().get(land(7, k * 5003 - 20_000, k * 3001 - 9_000)).id.as_str()).collect();
        assert_eq!(got, GOLDEN);
    }

    #[test]
    fn biomes_are_tens_to_hundreds_of_metres_across() {
        // walk a line and measure the runs of one land biome
        let mut runs = Vec::new();
        let mut run = 0;
        let mut last = land(7, 0, 5000);
        for x in (0..200_000).step_by(16) {
            let b = land(7, x, 5000);
            if b == last {
                run += 16;
            } else {
                runs.push(run);
                run = 16;
                last = b;
            }
        }
        let mean = runs.iter().sum::<i32>() as f32 / runs.len().max(1) as f32 * crate::BLOCK_M;
        assert!((60.0..1500.0).contains(&mean), "mean run {mean} m over {} runs", runs.len());
    }

    #[test]
    fn weights_add_up_and_follow_the_corners() {
        for (x, z) in [(0, 0), (31, 17), (-200, 99), (63, 63), (64, 0)] {
            let w = weights(3, x, z);
            let total: i32 = w.iter().map(|(_, k)| k).sum();
            assert!((1020..=1024).contains(&total), "{x},{z}: {total}");
        }
        // on a grid point it's all that corner's biome
        let w = weights(3, 128, 256);
        assert_eq!(w[0], (land(3, 128, 256), 1024));
    }

    #[test]
    fn sea_and_beach_follow_the_height() {
        let i = ids();
        assert_eq!(at(1, 0, 0, SEA - 3), i.sea);
        assert_eq!(at(1, 0, 0, SEA + 1), i.beach);
        assert_ne!(at(1, 0, 0, SEA + 40), i.beach);
    }

    #[test]
    fn rules_slow_you_on_natural_ground_only() {
        let t = table();
        let desert = t.id("desert").unwrap();
        assert!(rules(desert, Some("sand")).speed < 1.0);
        assert_eq!(rules(desert, Some("cobblestone")).speed, 1.0);
        assert_eq!(rules(desert, None).speed, 1.0);
        let space = t.id("space").unwrap();
        assert!(rules(space, None).gravity < 0.5);
        assert_eq!(rules(t.id("meadow").unwrap(), Some("grass")), Rules::default());
        for b in 0..t.biomes.len() as BiomeId {
            let r = rules(b, Some(&t.get(b).ground.top[0]));
            assert!((0.2..=1.0).contains(&r.speed) && (0.1..=1.0).contains(&r.gravity));
        }
    }

    #[test]
    fn paint_overrides_and_the_newest_wins() {
        use crate::entity::{BiomePaint, Component};
        let t = table();
        let mut l = Lookup { source: Some(Source::One(t.id("meadow").unwrap())), paint: vec![] };
        let desert = BiomePaint { at: [0, 0], size: [4, 4], biome: "desert".into() };
        let snow = BiomePaint { at: [2, 2], size: [4, 4], biome: "tundra".into() };
        l.set_paint([&desert, &snow]);
        assert_eq!(l.at(5, 5, 40), t.id("desert"));
        // cell (2, 2) is blocks 32..48: under both, the tundra (newer) wins
        assert_eq!(l.at(40, 40, 40), t.id("tundra"));
        assert_eq!(l.at(-1, 5, 40), t.id("meadow"));
        assert!(Lookup::default().at(0, 0, 0).is_none());
        // the entity's own checks
        assert!(Component::BiomePaint(desert.clone()).validate().is_ok());
        assert!(Component::BiomePaint(BiomePaint { biome: "lava sea".into(), ..desert.clone() }).validate().is_err());
        assert!(Component::BiomePaint(BiomePaint { size: [0, 3], ..desert.clone() }).validate().is_err());
        assert!(Component::BiomePaint(BiomePaint { size: [65, 3], ..desert.clone() }).validate().is_err());
        assert!(Component::BiomePaint(BiomePaint { at: [i32::MAX, 0], ..desert.clone() }).validate().is_err());
        assert!(desert.covers(63, 0) && !desert.covers(64, 0) && !desert.covers(-1, 0));
        // rescaled to blocks half the size, the same ground is twice as many cells
        let r = crate::rescale::component(&Component::BiomePaint(snow), 2);
        assert_eq!(r, Component::BiomePaint(BiomePaint { at: [4, 4], size: [8, 8], biome: "tundra".into() }));
    }

    #[test]
    fn sources_from_settings() {
        let t = table();
        let map = serde_json::json!({ "biomes": { "seed": 9, "origin": [1024, -2048], "version": VERSION } });
        assert_eq!(Source::from_settings(&map), Some(Source::Map { seed: 9, origin: [1024, -2048] }));
        let one = serde_json::json!({ "biome": "space" });
        assert_eq!(Source::from_settings(&one), Some(Source::One(t.id("space").unwrap())));
        assert_eq!(Source::from_settings(&serde_json::json!({ "biome": "nowhere" })), None);
        assert_eq!(Source::from_settings(&serde_json::json!({})), None);
    }

    #[test]
    fn plants_are_steady_and_follow_the_density() {
        let t = table();
        let forest = t.id("forest").unwrap();
        let meadow = t.id("meadow").unwrap();
        let count = |b| (0..2000).filter(|k| plant(5, b, k % 50, k / 50).is_some()).count();
        assert_eq!(plant(5, forest, 3, 4), plant(5, forest, 3, 4));
        assert!(count(forest) > count(meadow) * 3, "{} forest vs {} meadow", count(forest), count(meadow));
        for k in 0..200 {
            if let Some(p) = plant(5, forest, k, 7) {
                assert!((0..CELL).contains(&p.at[0]) && (0..CELL).contains(&p.at[1]));
            }
        }
    }
}
