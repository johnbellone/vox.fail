//! Proof pictures for grown vegetation and biomes (`vox_art::grow`, `docs/design/biomes.md`):
//! the species one by one, a forest, the same oak at world-block size and at plant size, and
//! the biomes (tundra, desert, ash wastes, swamp, island beach, sea from above and below, space),
//! drawn by Bevy with the sun, shadows and haze, then saved and the app closed.
//!
//!     cargo run --release -p vox-world --example vegetation_proof -- <out dir>
//!
//! A prototype's proof, not the game: the ground is plain coloured blocks (0.25 m) and the
//! plants plain coloured voxels (6.25 cm), meshed face by face.

use std::{collections::HashSet, path::PathBuf};

use bevy::{
    asset::RenderAssetUsages,
    camera::Hdr,
    core_pipeline::tonemapping::Tonemapping,
    light::CascadeShadowConfigBuilder,
    mesh::{Indices, PrimitiveTopology},
    pbr::{DistanceFog, FogFalloff},
    prelude::*,
    render::view::screenshot::{save_to_disk, Screenshot},
};
use vox_art::{
    grow::{place, Mat, Plant, Species, VOXEL_M},
    rng::Rng,
};

const BLOCK: f32 = 0.25;

fn main() {
    let out: PathBuf = std::env::args().nth(1).unwrap_or_else(|| "vegetation-proof".into()).into();
    let _ = std::fs::create_dir_all(&out);
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "vegetation proof".into(),
                resolution: (1600, 1000).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(Color::srgb(0.62, 0.76, 0.92)))
        .insert_resource(GlobalAmbientLight { color: Color::srgb(0.75, 0.85, 1.0), brightness: 420.0, ..default() })
        .insert_resource(Shots { out, at: 0, frames: 0, waiting: None })
        .add_systems(Startup, setup)
        .add_systems(Update, shoot)
        .run();
}

// ---------------------------------------------------------------------------------------------
// colours
// ---------------------------------------------------------------------------------------------

fn mat_rgb(m: Mat) -> [u8; 3] {
    match m {
        Mat::Bark => [88, 62, 44],
        Mat::BirchBark => [226, 222, 208],
        Mat::BirchMark => [44, 40, 38],
        Mat::Leaf => [74, 124, 48],
        Mat::LeafLight => [112, 158, 60],
        Mat::LeafDark => [48, 88, 38],
        Mat::LeafOlive => [104, 120, 50],
        Mat::LeafAutumn => [204, 92, 32],
        Mat::Needle => [42, 90, 60],
        Mat::NeedleDark => [28, 64, 44],
        Mat::Snow => [238, 242, 248],
        Mat::Cactus => [82, 134, 72],
        Mat::CactusRib => [58, 106, 56],
        Mat::Blossom => [236, 96, 128],
        Mat::DeadWood => [108, 96, 84],
        Mat::Char => [38, 34, 32],
        Mat::Grass => [92, 152, 58],
        Mat::GrassDry => [184, 168, 98],
        Mat::Petal => [246, 206, 66],
        Mat::SwampLeaf => [86, 108, 52],
        Mat::Moss => [124, 136, 70],
        Mat::Fern => [60, 120, 52],
        Mat::PalmBark => [150, 118, 82],
        Mat::PalmRing => [112, 86, 60],
        Mat::Frond => [70, 150, 62],
        Mat::FrondDark => [46, 112, 50],
        Mat::Coconut => [96, 70, 40],
        Mat::Kelp => [128, 136, 56],
        Mat::KelpBladder => [150, 140, 60],
        Mat::Seagrass => [58, 128, 82],
        Mat::CoralPink => [236, 110, 140],
        Mat::CoralOrange => [244, 140, 60],
        Mat::CoralPurple => [150, 90, 190],
        Mat::Crystal => [120, 90, 210],
        Mat::CrystalLight => [200, 170, 255],
        Mat::Glow => [120, 255, 220],
        Mat::GlowStem => [60, 70, 96],
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ground {
    Meadow,
    Desert,
    Tundra,
    Ash,
    Swamp,
    Beach,
    Seabed,
    Regolith,
}

impl Ground {
    fn top(self) -> [u8; 3] {
        match self {
            Ground::Meadow => [96, 146, 60],
            Ground::Desert => [222, 198, 146],
            Ground::Tundra => [236, 240, 246],
            Ground::Ash => [90, 86, 84],
            Ground::Swamp => [78, 86, 50],
            Ground::Beach => [236, 220, 176],
            Ground::Seabed => [176, 164, 128],
            Ground::Regolith => [128, 124, 132],
        }
    }
    fn side(self) -> [u8; 3] {
        match self {
            Ground::Meadow => [116, 88, 60],
            Ground::Desert => [206, 180, 128],
            Ground::Tundra => [150, 146, 140],
            Ground::Ash => [70, 66, 66],
            Ground::Swamp => [68, 58, 42],
            Ground::Beach => [210, 190, 146],
            Ground::Seabed => [140, 128, 100],
            Ground::Regolith => [92, 90, 98],
        }
    }
}

// ---------------------------------------------------------------------------------------------
// meshing: one quad per visible face, a colour per voxel with a little variation
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Part {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    idx: Vec<u32>,
}

/// What a scene is made of: ordinary voxels, and the ones that glow.
#[derive(Default)]
struct Builder {
    solid: Part,
    glow: Part,
}

const DIRS: [[i32; 3]; 6] = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];

fn face_corners(d: [i32; 3]) -> [[f32; 3]; 4] {
    match d {
        [1, 0, 0] => [[1., 0., 0.], [1., 1., 0.], [1., 1., 1.], [1., 0., 1.]],
        [-1, 0, 0] => [[0., 0., 0.], [0., 0., 1.], [0., 1., 1.], [0., 1., 0.]],
        [0, 1, 0] => [[0., 1., 0.], [0., 1., 1.], [1., 1., 1.], [1., 1., 0.]],
        [0, -1, 0] => [[0., 0., 0.], [1., 0., 0.], [1., 0., 1.], [0., 0., 1.]],
        [0, 0, 1] => [[0., 0., 1.], [1., 0., 1.], [1., 1., 1.], [0., 1., 1.]],
        _ => [[0., 0., 0.], [0., 1., 0.], [1., 1., 0.], [1., 0., 0.]],
    }
}

fn jitter(p: [i32; 3]) -> f32 {
    let mut r = Rng::new((p[0] as i64 as u64).wrapping_mul(73_856_093) ^ (p[1] as i64 as u64).wrapping_mul(19_349_663) ^ (p[2] as i64 as u64).wrapping_mul(83_492_791));
    0.92 + 0.16 * r.unit()
}

fn lin(c: [u8; 3], k: f32) -> [f32; 4] {
    let l = Color::srgb_u8(c[0], c[1], c[2]).to_linear();
    [l.red * k, l.green * k, l.blue * k, 1.0]
}

impl Part {
    fn face(&mut self, origin: Vec3, size: f32, p: [i32; 3], d: [i32; 3], c: [f32; 4]) {
        let base = self.pos.len() as u32;
        for k in face_corners(d) {
            self.pos.push([
                origin.x + (p[0] as f32 + k[0]) * size,
                origin.y + (p[1] as f32 + k[1]) * size,
                origin.z + (p[2] as f32 + k[2]) * size,
            ]);
            self.nrm.push([d[0] as f32, d[1] as f32, d[2] as f32]);
            self.col.push(c);
        }
        self.idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn mesh(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nrm)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
            .with_inserted_indices(Indices::U32(self.idx))
    }
}

impl Builder {
    fn face(&mut self, origin: Vec3, size: f32, p: [i32; 3], d: [i32; 3], c: [f32; 4]) {
        self.solid.face(origin, size, p, d, c);
    }

    /// A plant at `at` (its root), voxels of `size` (plant size, or a world block for the
    /// comparison).
    fn plant(&mut self, plant: &Plant, at: Vec3, size: f32) {
        let set: HashSet<[i32; 3]> = plant.voxels.keys().copied().collect();
        // the root's voxel straddles (0, 0, 0): centre it
        let origin = at - Vec3::new(size * 0.5, 0.0, size * 0.5);
        for (p, m) in &plant.voxels {
            let c = lin(mat_rgb(*m), jitter(*p));
            let part = if m.glows() { &mut self.glow } else { &mut self.solid };
            for d in DIRS {
                if !set.contains(&[p[0] + d[0], p[1] + d[1], p[2] + d[2]]) {
                    part.face(origin, size, *p, d, c);
                }
            }
        }
    }
}

#[derive(Resource, Clone)]
struct Mats {
    solid: Handle<StandardMaterial>,
    glow: Handle<StandardMaterial>,
}

fn spawn(b: Builder, mats: &Mats, meshes: &mut Assets<Mesh>, commands: &mut Commands) {
    if !b.solid.idx.is_empty() {
        commands.spawn((Mesh3d(meshes.add(b.solid.mesh())), MeshMaterial3d(mats.solid.clone())));
    }
    if !b.glow.idx.is_empty() {
        commands.spawn((Mesh3d(meshes.add(b.glow.mesh())), MeshMaterial3d(mats.glow.clone())));
    }
}

/// The same plant at world-block size: a block is filled where any of its plant voxels is,
/// taking the most common material.
fn as_blocks(plant: &Plant) -> Plant {
    let k = (BLOCK / VOXEL_M).round() as i32;
    let mut counts: std::collections::BTreeMap<[i32; 3], Vec<Mat>> = Default::default();
    for (p, m) in &plant.voxels {
        counts.entry([p[0].div_euclid(k), p[1].div_euclid(k), p[2].div_euclid(k)]).or_default().push(*m);
    }
    let mut out = Plant::default();
    for (b, ms) in counts {
        let mut best = ms[0];
        let mut n = 0;
        for m in &ms {
            let c = ms.iter().filter(|x| *x == m).count();
            if c > n {
                n = c;
                best = *m;
            }
        }
        out.voxels.insert(b, best);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// ground
// ---------------------------------------------------------------------------------------------

/// Smooth value noise in 0..1 at (x, z) metres with a lattice `step` metres apart.
fn vnoise(seed: u64, x: f32, z: f32, step: f32) -> f32 {
    let (gx, gz) = ((x / step).floor(), (z / step).floor());
    let (fx, fz) = (x / step - gx, z / step - gz);
    let h = |i: f32, j: f32| Rng::new(seed ^ ((i as i64 as u64) << 32 ^ j as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)).unit();
    let (u, w) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
    let a = h(gx, gz) + (h(gx + 1.0, gz) - h(gx, gz)) * u;
    let b = h(gx, gz + 1.0) + (h(gx + 1.0, gz + 1.0) - h(gx, gz + 1.0)) * u;
    a + (b - a) * w
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// gentle rolling ground of this height, m
    Rolling(f32),
    /// an island: a dome this high at its middle, sinking below the sea at its edge
    Island(f32),
    /// cratered: rolling ground with a few bowls
    Craters(f32),
}

struct Patch {
    at: Vec3,
    size: f32,
    ground: Ground,
    seed: u64,
    shape: Shape,
}

impl Patch {
    /// Ground height at (x, z) inside the patch, in blocks.
    fn h(&self, x: f32, z: f32) -> i32 {
        let roll = vnoise(self.seed ^ 1, x, z, 24.0) * 0.75 + vnoise(self.seed ^ 2, x, z, 7.0) * 0.25;
        let m = match self.shape {
            Shape::Rolling(amp) => roll * amp,
            Shape::Island(top) => {
                let c = self.size * 0.5;
                let d = ((x - c) * (x - c) + (z - c) * (z - c)).sqrt() / (self.size * 0.36);
                top * (1.0 - d * d) + roll * 0.8 - 0.4
            }
            Shape::Craters(amp) => {
                let mut v = roll * amp;
                for (cx, cz, r) in [(14.0, 18.0, 6.0), (32.0, 30.0, 4.0), (30.0, 10.0, 3.0)] {
                    let d = ((x - cx) * (x - cx) + (z - cz) * (z - cz)).sqrt() / r;
                    if d < 1.0 {
                        v -= 1.4 * (1.0 - d * d);
                    } else if d < 1.4 {
                        v += 0.5 * (1.4 - d);
                    }
                }
                v
            }
        };
        (m / BLOCK).floor() as i32
    }
    /// Where a plant rooted at (x, z) stands, m (world).
    fn y(&self, x: f32, z: f32) -> f32 {
        self.at.y + (self.h(x, z) + 1) as f32 * BLOCK
    }
    fn build(&self, b: &mut Builder) {
        let n = (self.size / BLOCK) as i32;
        let hs: Vec<i32> = (0..n * n).map(|i| self.h((i % n) as f32 * BLOCK, (i / n) as f32 * BLOCK)).collect();
        let h = |x: i32, z: i32| if x < 0 || z < 0 || x >= n || z >= n { i32::MIN / 2 } else { hs[(z * n + x) as usize] };
        for x in 0..n {
            for z in 0..n {
                let top = h(x, z);
                b.face(self.at, BLOCK, [x, top, z], [0, 1, 0], lin(self.ground.top(), jitter([x, top, z])));
                for d in [[1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1]] {
                    let nb = h(x + d[0], z + d[2]);
                    for y in (nb + 1).max(top - 6)..=top {
                        let col = if y == top { self.ground.top() } else { self.ground.side() };
                        b.face(self.at, BLOCK, [x, y, z], d, lin(col, jitter([x, y, z])));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// the shots
// ---------------------------------------------------------------------------------------------

/// The air a picture is taken in.
#[derive(Clone, Copy)]
struct Air {
    sky: [f32; 3],
    fog: [f32; 3],
    /// how far you can see, m
    vis: f32,
    ambient: f32,
    sun: f32,
    stars: bool,
}

const DAY: Air = Air { sky: [0.62, 0.76, 0.92], fog: [0.66, 0.78, 0.92], vis: 600.0, ambient: 420.0, sun: 14000.0, stars: false };
const SNOW: Air = Air { sky: [0.78, 0.84, 0.9], fog: [0.84, 0.88, 0.93], vis: 220.0, ambient: 520.0, sun: 9000.0, stars: false };
const DUST: Air = Air { sky: [0.86, 0.8, 0.7], fog: [0.88, 0.8, 0.66], vis: 380.0, ambient: 460.0, sun: 16000.0, stars: false };
const SMOKE: Air = Air { sky: [0.42, 0.38, 0.36], fog: [0.46, 0.4, 0.37], vis: 140.0, ambient: 300.0, sun: 6000.0, stars: false };
const MIRE: Air = Air { sky: [0.58, 0.64, 0.58], fog: [0.6, 0.66, 0.58], vis: 120.0, ambient: 360.0, sun: 7000.0, stars: false };
const TROPIC: Air = Air { sky: [0.46, 0.7, 0.96], fog: [0.6, 0.8, 0.96], vis: 900.0, ambient: 480.0, sun: 17000.0, stars: false };
const UNDERWATER: Air = Air { sky: [0.1, 0.42, 0.48], fog: [0.1, 0.42, 0.48], vis: 45.0, ambient: 1400.0, sun: 9000.0, stars: false };
const SPACE: Air = Air { sky: [0.0, 0.0, 0.01], fog: [0.0, 0.0, 0.0], vis: 100_000.0, ambient: 60.0, sun: 22000.0, stars: true };

struct Shot {
    name: &'static str,
    eye: Vec3,
    look: Vec3,
    sun: Vec3,
    air: Air,
}

const SHOTS: [Shot; 13] = [
    Shot { name: "01-trees", eye: Vec3::new(29.5, 6.0, 41.0), look: Vec3::new(29.5, 4.5, 0.0), sun: Vec3::new(-0.5, -0.7, -0.4), air: DAY },
    Shot { name: "02-small-plants", eye: Vec3::new(76.0, 2.4, 9.5), look: Vec3::new(76.0, 1.0, 0.5), sun: Vec3::new(-0.5, -0.7, -0.5), air: DAY },
    Shot { name: "03-forest", eye: Vec3::new(-2.0, 16.0, 270.0), look: Vec3::new(30.0, 2.0, 230.0), sun: Vec3::new(-0.4, -0.6, -0.6), air: DAY },
    Shot { name: "04-forest-floor", eye: Vec3::new(20.0, 1.7, 236.0), look: Vec3::new(30.0, 3.0, 220.0), sun: Vec3::new(-0.4, -0.6, -0.6), air: DAY },
    Shot { name: "05-block-vs-plant-size", eye: Vec3::new(-100.0, 4.5, 14.0), look: Vec3::new(-100.0, 4.0, 0.0), sun: Vec3::new(-0.5, -0.7, -0.4), air: DAY },
    Shot { name: "06-tundra", eye: Vec3::new(285.0, 7.0, 45.0), look: Vec3::new(300.0, 3.0, 15.0), sun: Vec3::new(-0.7, -0.35, -0.5), air: SNOW },
    Shot { name: "07-desert", eye: Vec3::new(285.0, 4.0, 245.0), look: Vec3::new(300.0, 1.5, 215.0), sun: Vec3::new(-0.3, -0.85, -0.3), air: DUST },
    Shot { name: "08-ash-wastes", eye: Vec3::new(485.0, 5.0, 45.0), look: Vec3::new(500.0, 2.0, 15.0), sun: Vec3::new(-0.6, -0.4, -0.6), air: SMOKE },
    Shot { name: "09-swamp", eye: Vec3::new(485.0, 4.0, 245.0), look: Vec3::new(500.0, 2.5, 215.0), sun: Vec3::new(-0.5, -0.55, -0.6), air: MIRE },
    Shot { name: "10-island-beach", eye: Vec3::new(700.0, 3.5, 48.0), look: Vec3::new(720.0, 2.5, 20.0), sun: Vec3::new(-0.4, -0.75, -0.3), air: TROPIC },
    Shot { name: "11-sea", eye: Vec3::new(700.0, 4.0, 252.0), look: Vec3::new(718.0, -2.0, 225.0), sun: Vec3::new(-0.3, -0.8, -0.4), air: TROPIC },
    Shot { name: "12-under-the-sea", eye: Vec3::new(708.0, -4.2, 236.0), look: Vec3::new(718.0, -4.8, 226.0), sun: Vec3::new(-0.3, -0.8, -0.4), air: UNDERWATER },
    Shot { name: "13-space", eye: Vec3::new(905.0, 3.0, 46.0), look: Vec3::new(920.0, 1.5, 18.0), sun: Vec3::new(-0.8, -0.3, -0.5), air: SPACE },
];

#[derive(Component)]
struct Sun;
#[derive(Component)]
struct Star;

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let mats = Mats {
        solid: materials.add(StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.92, reflectance: 0.2, ..default() }),
        // the vertex colour times an even glow: lit from inside, still shaded a little
        glow: materials.add(StandardMaterial { base_color: Color::WHITE, emissive: LinearRgba::rgb(2.2, 2.2, 2.2), perceptual_roughness: 0.6, ..default() }),
    };
    let meshes = &mut *meshes;
    let commands = &mut commands;

    // 1, 2: the species, one each, on a meadow strip; the small ones further along
    let strip = Patch { at: Vec3::new(-5.0, 0.0, -8.0), size: 100.0, ground: Ground::Meadow, seed: 1, shape: Shape::Rolling(0.0) };
    let mut b = Builder::default();
    strip.build(&mut b);
    spawn(b, &mats, meshes, commands);
    let trees = [Species::Oak, Species::Birch, Species::AutumnMaple, Species::Acacia, Species::SwampTree, Species::Pine, Species::SnowPine];
    for (i, s) in trees.iter().enumerate() {
        let mut b = Builder::default();
        b.plant(&s.grow(7 + i as u64), Vec3::new(4.0 + i as f32 * 8.5, BLOCK, 0.0), VOXEL_M);
        spawn(b, &mats, meshes, commands);
    }
    let mut b = Builder::default();
    for (i, s) in [Species::Cactus, Species::Shrub, Species::Fern, Species::Coral, Species::GlowBulb].iter().enumerate() {
        b.plant(&s.grow(3 + i as u64), Vec3::new(70.5 + i as f32 * 1.6, BLOCK, -0.5), VOXEL_M);
    }
    for k in 0..48u64 {
        let mut r = Rng::new(k * 31 + 5);
        let s = [Species::Flower, Species::GrassTuft, Species::BeachGrass, Species::GrassTuft][k as usize % 4];
        let (x, z) = (71.0 + r.unit() * 9.0, 1.2 + r.unit() * 3.0);
        b.plant(&s.grow(k), Vec3::new(x, BLOCK, z), VOXEL_M);
    }
    spawn(b, &mats, meshes, commands);

    // 3, 4: a mixed forest: groves and clearings, young trees and ferns under the old ones
    let forest = Patch { at: Vec3::new(0.0, 0.0, 200.0), size: 64.0, ground: Ground::Meadow, seed: 3, shape: Shape::Rolling(1.2) };
    let mut b = Builder::default();
    forest.build(&mut b);
    spawn(b, &mats, meshes, commands);
    let taken = populate(
        &forest,
        &[(Species::Oak, 4.0, 0.3, 11), (Species::Birch, 4.0, 0.22, 12), (Species::Pine, 4.0, 0.1, 13)],
        true,
        &mats,
        meshes,
        commands,
    );
    young_and_ferns(&forest, &taken, &mats, meshes, commands);
    cover(&forest, &taken, &[(Species::GrassTuft, 0.9, 0.18), (Species::Flower, 2.0, 0.08)], &mats, meshes, commands);

    // 5: one oak at plant size and the same oak at world-block size
    let mut b = Builder::default();
    Patch { at: Vec3::new(-120.0, 0.0, -10.0), size: 40.0, ground: Ground::Meadow, seed: 5, shape: Shape::Rolling(0.0) }.build(&mut b);
    let oak = Species::Oak.grow(21);
    b.plant(&as_blocks(&oak), Vec3::new(-105.0, BLOCK, 0.0), BLOCK);
    b.plant(&oak, Vec3::new(-95.0, BLOCK, 0.0), VOXEL_M);
    spawn(b, &mats, meshes, commands);

    // 6-9: land biomes
    let lands = [
        (Patch { at: Vec3::new(280.0, 0.0, -10.0), size: 48.0, ground: Ground::Tundra, seed: 6, shape: Shape::Rolling(1.0) }, vec![(Species::SnowPine, 4.0, 0.3, 21)], vec![]),
        (Patch { at: Vec3::new(280.0, 0.0, 190.0), size: 48.0, ground: Ground::Desert, seed: 7, shape: Shape::Rolling(1.5) }, vec![(Species::Cactus, 4.0, 0.22, 22), (Species::Shrub, 4.0, 0.08, 23)], vec![(Species::GrassTuft, 1.6, 0.18)]),
        (Patch { at: Vec3::new(480.0, 0.0, -10.0), size: 48.0, ground: Ground::Ash, seed: 8, shape: Shape::Rolling(1.0) }, vec![(Species::Snag, 4.0, 0.25, 24)], vec![]),
        (Patch { at: Vec3::new(480.0, 0.0, 190.0), size: 48.0, ground: Ground::Swamp, seed: 9, shape: Shape::Rolling(0.6) }, vec![(Species::SwampTree, 4.0, 0.3, 25), (Species::Shrub, 3.0, 0.1, 26)], vec![(Species::GrassTuft, 1.0, 0.2), (Species::Fern, 2.0, 0.15)]),
    ];
    for (p, trees, small) in lands {
        let mut b = Builder::default();
        p.build(&mut b);
        spawn(b, &mats, meshes, commands);
        let taken = populate(&p, &trees, false, &mats, meshes, commands);
        cover(&p, &taken, &small, &mats, meshes, commands);
        if p.ground == Ground::Swamp {
            water(commands, meshes, &mut materials, p.at + Vec3::new(p.size * 0.5, 0.62, p.size * 0.5), p.size, Color::srgba(0.18, 0.26, 0.2, 0.78));
        }
    }

    // 10: an island: a beach of palms and beach grass in a turquoise sea
    let island = Patch { at: Vec3::new(690.0, -1.5, -20.0), size: 64.0, ground: Ground::Beach, seed: 10, shape: Shape::Island(4.0) };
    let mut b = Builder::default();
    island.build(&mut b);
    spawn(b, &mats, meshes, commands);
    let dry = |x: f32, z: f32| island.y(x, z) > 0.4;
    let mut b = Builder::default();
    let mut palms: Vec<(f32, f32, f32)> = Vec::new();
    for (x, z, ps) in place(31, island.size, 4.0, 0.5, Species::Palm) {
        if dry(x, z) {
            b.plant(&Species::Palm.grow(ps), island.at + Vec3::new(x, island.y(x, z) - island.at.y, z), VOXEL_M);
            palms.push((x, z, 2.0));
        }
    }
    let mut r = Rng::new(77);
    for _ in 0..900 {
        let (x, z) = (r.unit() * island.size, r.unit() * island.size);
        if dry(x, z) && r.unit() < 0.5 {
            b.plant(&Species::BeachGrass.grow(r.next_u64()), island.at + Vec3::new(x, island.y(x, z) - island.at.y, z), VOXEL_M);
        }
    }
    spawn(b, &mats, meshes, commands);
    water(commands, meshes, &mut materials, Vec3::new(722.0, 0.1, 12.0), 180.0, Color::srgba(0.16, 0.62, 0.66, 0.6));

    // 11, 12: the sea: a kelp forest, coral and seagrass on the seabed, a basalt stack
    let seabed = Patch { at: Vec3::new(690.0, -7.0, 190.0), size: 64.0, ground: Ground::Seabed, seed: 11, shape: Shape::Rolling(2.0) };
    let mut b = Builder::default();
    seabed.build(&mut b);
    // the stack: a rough column of basalt out of the water
    let mut r = Rng::new(5);
    for y in 0..(12.0 / BLOCK) as i32 {
        let rad = 9.0 - y as f32 * 0.08;
        for x in -10..=10 {
            for z in -10..=10 {
                let d = ((x * x + z * z) as f32).sqrt();
                if d <= rad + r.unit() * 1.2 && d > rad - 1.2 {
                    let c = lin([70, 66, 72], jitter([x, y, z]));
                    for dd in DIRS {
                        b.face(Vec3::new(730.0, -7.0, 212.0), BLOCK, [x, y, z], dd, c);
                    }
                }
            }
        }
    }
    spawn(b, &mats, meshes, commands);
    let taken = populate(&seabed, &[(Species::Kelp, 2.0, 0.55, 41), (Species::Coral, 2.0, 0.3, 42)], false, &mats, meshes, commands);
    cover(&seabed, &taken, &[(Species::Seagrass, 0.8, 0.35)], &mats, meshes, commands);
    water(commands, meshes, &mut materials, Vec3::new(722.0, 0.0, 222.0), 180.0, Color::srgba(0.08, 0.42, 0.5, 0.55));

    // 13: space: cratered grey ground, crystal spires and glow bulbs, stars
    let moon = Patch { at: Vec3::new(895.0, 0.0, -10.0), size: 48.0, ground: Ground::Regolith, seed: 12, shape: Shape::Craters(1.2) };
    let mut b = Builder::default();
    moon.build(&mut b);
    spawn(b, &mats, meshes, commands);
    let taken = populate(&moon, &[(Species::CrystalSpire, 5.0, 0.35, 51)], false, &mats, meshes, commands);
    cover(&moon, &taken, &[(Species::GlowBulb, 2.5, 0.22)], &mats, meshes, commands);
    let star = materials.add(StandardMaterial { base_color: Color::srgb(4.0, 4.0, 4.5), unlit: true, ..default() });
    let dot = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let mut r = Rng::new(99);
    for _ in 0..1500 {
        let v = Vec3::new(r.unit() * 2.0 - 1.0, r.unit(), r.unit() * 2.0 - 1.0);
        if v.length_squared() > 1.0 || v.y < 0.05 {
            continue;
        }
        let at = Vec3::new(920.0, 0.0, 15.0) + v.normalize() * 700.0;
        commands.spawn((Star, Mesh3d(dot.clone()), MeshMaterial3d(star.clone()), Transform::from_translation(at).with_scale(Vec3::splat(1.6 + r.unit() * 2.4)), Visibility::Hidden));
    }

    let first = &SHOTS[0];
    commands.spawn((
        Camera3d::default(),
        Hdr,
        Tonemapping::TonyMcMapface,
        Transform::from_translation(first.eye).looking_at(first.look, Vec3::Y),
        fog(first.air),
    ));
    commands.spawn((
        Sun,
        DirectionalLight { illuminance: first.air.sun, shadow_maps_enabled: true, color: Color::srgb(1.0, 0.96, 0.88), ..default() },
        Transform::default().looking_to(first.sun, Vec3::Y),
        CascadeShadowConfigBuilder { num_cascades: 4, minimum_distance: 0.1, first_cascade_far_bound: 8.0, maximum_distance: 90.0, overlap_proportion: 0.25 }.build(),
    ));
}

fn fog(air: Air) -> DistanceFog {
    DistanceFog {
        color: Color::srgb(air.fog[0], air.fog[1], air.fog[2]),
        directional_light_color: Color::srgba(1.0, 0.92, 0.75, if air.stars { 0.0 } else { 0.35 }),
        directional_light_exponent: 24.0,
        falloff: FogFalloff::from_visibility(air.vis),
    }
}

/// A sheet of water, seen from above and below.
fn water(commands: &mut Commands, meshes: &mut Assets<Mesh>, materials: &mut Assets<StandardMaterial>, at: Vec3, size: f32, colour: Color) {
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(size, size))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: colour,
            alpha_mode: AlphaMode::Blend,
            perceptual_roughness: 0.06,
            double_sided: true,
            cull_mode: None,
            ..default()
        })),
        Transform::from_translation(at),
    ));
}

/// Trees by placement (species, cell m, density, seed) on `p`'s ground. A `grove` patch
/// thickens and thins its trees with slow noise: groves with clearings between them. Returns
/// where the trees stand (x, z, spacing) so the plants under them keep clear.
fn populate(p: &Patch, trees: &[(Species, f32, f32, u64)], grove: bool, mats: &Mats, meshes: &mut Assets<Mesh>, commands: &mut Commands) -> Vec<(f32, f32, f32)> {
    let mut taken: Vec<(f32, f32, f32)> = Vec::new();
    for (s, cell, density, seed) in trees {
        let mut b = Builder::default();
        for (x, z, ps) in place(*seed, p.size - 2.0, *cell, (*density * if grove { 1.8 } else { 1.0 }).min(1.0), *s) {
            let (x, z) = (x + 1.0, z + 1.0);
            if grove {
                // groves and clearings: keep a tree with a chance that follows slow noise
                let g = vnoise(p.seed ^ 0x6A0E, x, z, 18.0);
                let mut r = Rng::new(ps ^ 3);
                if r.unit() > (g * 1.6 - 0.35).clamp(0.0, 1.0) {
                    continue;
                }
            }
            if taken.iter().any(|(tx, tz, r)| (tx - x) * (tx - x) + (tz - z) * (tz - z) < (r.max(s.spacing_m()) * 0.6).powi(2)) {
                continue;
            }
            taken.push((x, z, s.spacing_m()));
            b.plant(&s.grow(ps), p.at + Vec3::new(x, p.y(x, z) - p.at.y, z), VOXEL_M);
        }
        spawn(b, mats, meshes, commands);
    }
    taken
}

/// Young trees where the canopy leaves light (the edges of groves), ferns in the shade of the
/// old ones.
fn young_and_ferns(p: &Patch, taken: &[(f32, f32, f32)], mats: &Mats, meshes: &mut Assets<Mesh>, commands: &mut Commands) {
    let mut b = Builder::default();
    let mut r = Rng::new(p.seed ^ 0x5A9);
    let near = |x: f32, z: f32| taken.iter().map(|(tx, tz, _)| ((tx - x) * (tx - x) + (tz - z) * (tz - z)).sqrt()).fold(f32::MAX, f32::min);
    for _ in 0..70 {
        let (x, z) = (1.0 + r.unit() * (p.size - 2.0), 1.0 + r.unit() * (p.size - 2.0));
        let d = near(x, z);
        if (3.5..8.0).contains(&d) {
            let s = [Species::Oak, Species::Birch, Species::Pine][r.below(3) as usize];
            b.plant(&s.grow_sized(r.next_u64(), 0.3 + 0.3 * r.unit()), p.at + Vec3::new(x, p.y(x, z) - p.at.y, z), VOXEL_M);
        }
    }
    for _ in 0..500 {
        let (x, z) = (r.unit() * p.size, r.unit() * p.size);
        let d = near(x, z);
        if (1.0..5.0).contains(&d) && r.unit() < 0.6 {
            b.plant(&Species::Fern.grow(r.next_u64()), p.at + Vec3::new(x, p.y(x, z) - p.at.y, z), VOXEL_M);
        }
    }
    spawn(b, mats, meshes, commands);
}

/// Small plants on a jittered grid (species, cell m, density), clear of the trees' feet.
fn cover(p: &Patch, taken: &[(f32, f32, f32)], small: &[(Species, f32, f32)], mats: &Mats, meshes: &mut Assets<Mesh>, commands: &mut Commands) {
    for (s, cell, density) in small {
        let mut b = Builder::default();
        let n = (p.size / cell) as i32;
        for i in 0..n {
            for j in 0..n {
                let mut r = Rng::new((i as u64) << 20 ^ j as u64 ^ (*s as u64) << 40 ^ p.seed << 50 ^ 0xC0FE);
                if r.unit() >= *density {
                    continue;
                }
                let (x, z) = ((i as f32 + r.unit()) * cell, (j as f32 + r.unit()) * cell);
                if taken.iter().any(|(tx, tz, _)| (tx - x) * (tx - x) + (tz - z) * (tz - z) < 0.6) {
                    continue;
                }
                b.plant(&s.grow(r.next_u64()), p.at + Vec3::new(x, p.y(x, z) - p.at.y, z), VOXEL_M);
            }
        }
        spawn(b, mats, meshes, commands);
    }
}

// ---------------------------------------------------------------------------------------------
// taking the pictures
// ---------------------------------------------------------------------------------------------

#[derive(Resource)]
struct Shots {
    out: PathBuf,
    at: usize,
    frames: u32,
    waiting: Option<PathBuf>,
}

/// Frames to let a view settle (shadows, exposure) before its picture.
const SETTLE: u32 = 25;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn shoot(
    mut shots: ResMut<Shots>,
    mut cams: Query<(&mut Transform, &mut DistanceFog), (With<Camera3d>, Without<Sun>)>,
    mut suns: Query<(&mut Transform, &mut DirectionalLight), (With<Sun>, Without<Camera3d>)>,
    mut stars: Query<&mut Visibility, With<Star>>,
    mut clear: ResMut<ClearColor>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut commands: Commands,
    mut exit: MessageWriter<AppExit>,
) {
    if let Some(path) = shots.waiting.clone() {
        if path.exists() {
            shots.waiting = None;
            shots.at += 1;
            shots.frames = 0;
        } else {
            return;
        }
    }
    let Some(shot) = SHOTS.get(shots.at) else {
        exit.write(AppExit::Success);
        return;
    };
    if shots.frames == 0 {
        let air = shot.air;
        for (mut t, mut f) in &mut cams {
            *t = Transform::from_translation(shot.eye).looking_at(shot.look, Vec3::Y);
            *f = fog(air);
        }
        for (mut t, mut l) in &mut suns {
            *t = Transform::default().looking_to(shot.sun, Vec3::Y);
            l.illuminance = air.sun;
        }
        for mut v in &mut stars {
            *v = if air.stars { Visibility::Visible } else { Visibility::Hidden };
        }
        clear.0 = Color::srgb(air.sky[0], air.sky[1], air.sky[2]);
        ambient.brightness = air.ambient;
        ambient.color = if air.stars { Color::srgb(0.6, 0.6, 0.8) } else { Color::srgb(air.sky[0], air.sky[1], air.sky[2]).mix(&Color::WHITE, 0.5) };
    }
    shots.frames += 1;
    if shots.frames == SETTLE {
        let path = shots.out.join(format!("{}.png", shot.name));
        let _ = std::fs::remove_file(&path);
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path.clone()));
        shots.waiting = Some(path);
    }
}
