//! The biome you're in, as the client sees it (`docs/design/biomes.md`, *Air, sky and weather*).
//!
//! A world's settings say where its biomes come from (`vox_core::biome::Source`): a generated
//! map for an atlas tile, or one biome for a hand-built world. Every frame this samples the
//! biomes round the camera (nine points, 16 m apart) and eases the blended result in over a
//! couple of seconds, so walking across a border fades the fog, the sky, the light and the haze
//! distance instead of switching them. The weather stays one air mass per world; a biome shifts
//! what it is where you stand (`WorldClient::air`): colder in the tundra (so it snows there while
//! it rains in the meadow beside it), drier in the desert (so the rain mostly misses it).

use bevy::prelude::*;
use vox_core::biome::{self, Lookup};
use vox_core::entity::Component;

use crate::client::WorldClient;
use crate::entities::WorldEntities;

/// The blended biome round the camera.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct BiomeHere {
    /// multiplies the haze's colour
    pub fog: Vec3,
    /// multiplies the sky's colours
    pub sky: Vec3,
    /// multiplies the sunlight
    pub light: f32,
    /// multiplies the haze distance
    pub haze: f32,
    /// °C and humidity added to the air
    pub temperature: f32,
    pub humidity: f32,
    /// the biome right under the camera (for the HUD and the plants), if the world has biomes
    pub here: Option<biome::BiomeId>,
}

impl Default for BiomeHere {
    fn default() -> Self {
        BiomeHere { fog: Vec3::ONE, sky: Vec3::ONE, light: 1.0, haze: 1.0, temperature: 0.0, humidity: 0.0, here: None }
    }
}

/// How quickly the blend follows you, per second.
const EASE: f32 = 1.2;
/// The sample points' spacing, blocks (16 m).
const STEP: i32 = 64;

/// The look of one biome as a `BiomeHere` (its own, with no blending).
fn of(b: biome::BiomeId) -> BiomeHere {
    let t = biome::table().get(b);
    BiomeHere {
        fog: Vec3::from(t.look.fog),
        sky: Vec3::from(t.look.sky),
        light: t.look.light,
        haze: t.look.haze,
        temperature: t.climate.temperature,
        humidity: t.climate.humidity,
        here: Some(b),
    }
}

/// The blend round world column `(x, z)` (blocks): nine samples, the middle one counting four
/// times, so the change starts about 16 m before a border and ends 16 m after it. A sample
/// where the world has no biome counts as plain (no tint, no shift).
pub fn blend(src: &Lookup, x: i32, z: i32, ground: impl Fn(i32, i32) -> i32) -> BiomeHere {
    let mut acc = BiomeHere { fog: Vec3::ZERO, sky: Vec3::ZERO, light: 0.0, haze: 0.0, temperature: 0.0, humidity: 0.0, here: None };
    let mut total = 0.0;
    for i in -1..=1 {
        for j in -1..=1 {
            let (sx, sz) = (x.saturating_add(i * STEP), z.saturating_add(j * STEP));
            let k = if i == 0 && j == 0 { 4.0 } else { 1.0 };
            let b = src.at(sx, sz, ground(sx, sz)).map_or_else(BiomeHere::default, of);
            acc.fog += b.fog * k;
            acc.sky += b.sky * k;
            acc.light += b.light * k;
            acc.haze += b.haze * k;
            acc.temperature += b.temperature * k;
            acc.humidity += b.humidity * k;
            total += k;
        }
    }
    BiomeHere {
        fog: acc.fog / total,
        sky: acc.sky / total,
        light: acc.light / total,
        haze: acc.haze / total,
        temperature: acc.temperature / total,
        humidity: acc.humidity / total,
        here: src.at(x, z, ground(x, z)),
    }
}

/// Every frame in a world: sample round the camera and ease towards it.
pub fn update(mut here: ResMut<BiomeHere>, mut w: ResMut<WorldClient>, time: Res<Time>) {
    if !w.active() {
        return;
    }
    let target = if w.biomes.any() {
        let p = w.body.pos;
        let (x, z) = (p[0].floor() as i32, p[2].floor() as i32);
        // the generated ground's height decides sea and beach; a hand-built world has one biome
        let src = &w.biomes;
        blend(src, x, z, |sx, sz| src.height(sx, sz).unwrap_or(vox_core::terrain::SEA + 40))
    } else {
        BiomeHere::default()
    };
    // a new world (or none) snaps; walking eases
    let k = if here.here.is_none() != target.here.is_none() { 1.0 } else { (time.delta_secs() * EASE).min(1.0) };
    let mix3 = |a: Vec3, b: Vec3| a + (b - a) * k;
    let mix1 = |a: f32, b: f32| a + (b - a) * k;
    let next = BiomeHere {
        fog: mix3(here.fog, target.fog),
        sky: mix3(here.sky, target.sky),
        light: mix1(here.light, target.light),
        haze: mix1(here.haze, target.haze),
        temperature: mix1(here.temperature, target.temperature),
        humidity: mix1(here.humidity, target.humidity),
        here: target.here,
    };
    if *here != next {
        *here = next;
    }
    w.biome_shift = [here.temperature, here.humidity];
}

/// Keeps the world's painted biomes (its `BiomePaint` entities, oldest first) in its lookup.
pub fn paint(entities: Res<WorldEntities>, mut w: ResMut<WorldClient>) {
    if !entities.is_changed() {
        return;
    }
    let paints = entities.map.values().filter_map(|(_, c)| match c {
        Component::BiomePaint(b) => Some(b),
        _ => None,
    });
    let mut l = w.biomes.clone();
    l.set_paint(paints);
    if l != w.biomes {
        w.biomes = l;
    }
}

pub struct BiomePlugin;

impl Plugin for BiomePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BiomeHere>().add_systems(Update, (paint, update).chain().before(crate::outdoors::update));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_biome_is_its_own_look() {
        let t = biome::table();
        let tundra = t.id("tundra").unwrap();
        let b = blend(&Lookup { source: Some(biome::Source::One(tundra)), paint: vec![] }, 10, -40, |_, _| 50);
        assert_eq!(b.here, Some(tundra));
        assert!((b.temperature - t.get(tundra).climate.temperature).abs() < 1e-4);
        assert!((b.haze - t.get(tundra).look.haze).abs() < 1e-4);
    }

    #[test]
    fn a_map_blends_between_its_biomes() {
        // walk a line across the map: the blend changes gradually, never more than a sample's
        // share (1/12 of the gap between two biomes) per 16 m
        let src = Lookup { source: Some(biome::Source::Map { seed: 7, origin: [0, 0] }), paint: vec![] };
        let h = |x: i32, z: i32| vox_core::terrain::height(7, x, z);
        let mut last: Option<BiomeHere> = None;
        let mut changed = false;
        for k in 0..400 {
            let b = blend(&src, k * 64, 3000, h);
            if let Some(l) = last {
                assert!((b.temperature - l.temperature).abs() < 12.0, "a jump at {}", k * 64);
                changed |= (b.temperature - l.temperature).abs() > 0.01;
            }
            last = Some(b);
        }
        assert!(changed, "the line crosses a border somewhere");
    }
}
