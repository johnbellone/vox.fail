//! Proof pictures for grown vegetation (`vox_art::grow`, `docs/design/biomes.md`): the species
//! one by one, a forest, the same oak at world-block size and at plant size, and four biomes,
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
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ground {
    Meadow,
    Desert,
    Tundra,
    Ash,
    Swamp,
}

impl Ground {
    fn top(self) -> [u8; 3] {
        match self {
            Ground::Meadow => [96, 146, 60],
            Ground::Desert => [222, 198, 146],
            Ground::Tundra => [236, 240, 246],
            Ground::Ash => [90, 86, 84],
            Ground::Swamp => [78, 86, 50],
        }
    }
    fn side(self) -> [u8; 3] {
        match self {
            Ground::Meadow => [116, 88, 60],
            Ground::Desert => [206, 180, 128],
            Ground::Tundra => [150, 146, 140],
            Ground::Ash => [70, 66, 66],
            Ground::Swamp => [68, 58, 42],
        }
    }
}

// ---------------------------------------------------------------------------------------------
// meshing: one quad per visible face, a colour per voxel with a little variation
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Builder {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    idx: Vec<u32>,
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

impl Builder {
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

    /// A plant at `at` (its root), voxels of `size` (plant size, or a world block for the
    /// comparison).
    fn plant(&mut self, plant: &Plant, at: Vec3, size: f32) {
        let set: HashSet<[i32; 3]> = plant.voxels.keys().copied().collect();
        // the root's voxel straddles (0, 0, 0): centre it
        let origin = at - Vec3::new(size * 0.5, 0.0, size * 0.5);
        for (p, m) in &plant.voxels {
            let c = lin(mat_rgb(*m), jitter(*p));
            for d in DIRS {
                if !set.contains(&[p[0] + d[0], p[1] + d[1], p[2] + d[2]]) {
                    self.face(origin, size, *p, d, c);
                }
            }
        }
    }

    fn mesh(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nrm)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
            .with_inserted_indices(Indices::U32(self.idx))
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

/// Gentle ground height in blocks at (x, z) metres: two octaves of value noise.
fn height(seed: u64, x: f32, z: f32, amp: f32) -> i32 {
    let v = |sx: f32, sz: f32, step: f32, salt: u64| -> f32 {
        let (gx, gz) = ((sx / step).floor(), (sz / step).floor());
        let (fx, fz) = (sx / step - gx, sz / step - gz);
        let h = |i: f32, j: f32| Rng::new(seed ^ salt ^ ((i as i64 as u64) << 32 ^ j as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)).unit();
        let (u, w) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
        let a = h(gx, gz) + (h(gx + 1.0, gz) - h(gx, gz)) * u;
        let b = h(gx, gz + 1.0) + (h(gx + 1.0, gz + 1.0) - h(gx, gz + 1.0)) * u;
        a + (b - a) * w
    };
    ((v(x, z, 24.0, 1) * 0.75 + v(x, z, 7.0, 2) * 0.25) * amp / BLOCK) as i32
}

struct Patch {
    at: Vec3,
    size: f32,
    ground: Ground,
    seed: u64,
    amp: f32,
}

impl Patch {
    fn y(&self, x: f32, z: f32) -> f32 {
        (height(self.seed, x, z, self.amp) + 1) as f32 * BLOCK
    }
    fn build(&self, b: &mut Builder) {
        let n = (self.size / BLOCK) as i32;
        let hs: Vec<i32> = (0..n * n).map(|i| height(self.seed, (i % n) as f32 * BLOCK, (i / n) as f32 * BLOCK, self.amp)).collect();
        let h = |x: i32, z: i32| if x < 0 || z < 0 || x >= n || z >= n { -4 } else { hs[(z * n + x) as usize] };
        for x in 0..n {
            for z in 0..n {
                let top = h(x, z);
                let c = lin(self.ground.top(), jitter([x, top, z]));
                b.face(self.at, BLOCK, [x, top, z], [0, 1, 0], c);
                // sides down to each neighbour's height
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
// the scenes
// ---------------------------------------------------------------------------------------------

struct Shot {
    name: &'static str,
    eye: Vec3,
    look: Vec3,
    sun: Vec3,
}

const SHOTS: [Shot; 9] = [
    Shot { name: "01-trees", eye: Vec3::new(29.5, 6.0, 41.0), look: Vec3::new(29.5, 4.5, 0.0), sun: Vec3::new(-0.5, -0.7, -0.4) },
    Shot { name: "02-small-plants", eye: Vec3::new(74.5, 2.4, 9.5), look: Vec3::new(74.5, 1.0, 0.5), sun: Vec3::new(-0.5, -0.7, -0.5) },
    Shot { name: "03-forest", eye: Vec3::new(-2.0, 16.0, 270.0), look: Vec3::new(30.0, 2.0, 230.0), sun: Vec3::new(-0.4, -0.6, -0.6) },
    Shot { name: "04-forest-floor", eye: Vec3::new(20.0, 1.7, 236.0), look: Vec3::new(30.0, 3.0, 220.0), sun: Vec3::new(-0.4, -0.6, -0.6) },
    Shot { name: "05-block-vs-plant-size", eye: Vec3::new(-100.0, 4.5, 14.0), look: Vec3::new(-100.0, 4.0, 0.0), sun: Vec3::new(-0.5, -0.7, -0.4) },
    Shot { name: "06-tundra", eye: Vec3::new(285.0, 7.0, 45.0), look: Vec3::new(300.0, 3.0, 15.0), sun: Vec3::new(-0.7, -0.35, -0.5) },
    Shot { name: "07-desert", eye: Vec3::new(285.0, 4.0, 245.0), look: Vec3::new(300.0, 1.5, 215.0), sun: Vec3::new(-0.3, -0.85, -0.3) },
    Shot { name: "08-ash-wastes", eye: Vec3::new(485.0, 5.0, 45.0), look: Vec3::new(500.0, 2.0, 15.0), sun: Vec3::new(-0.6, -0.4, -0.6) },
    Shot { name: "09-swamp", eye: Vec3::new(485.0, 4.0, 245.0), look: Vec3::new(500.0, 2.5, 215.0), sun: Vec3::new(-0.5, -0.55, -0.6) },
];

#[derive(Component)]
struct Sun;

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut mats: ResMut<Assets<StandardMaterial>>) {
    let mat = mats.add(StandardMaterial { base_color: Color::WHITE, perceptual_roughness: 0.92, reflectance: 0.2, ..default() });
    let mut spawn = |b: Builder, meshes: &mut Assets<Mesh>, commands: &mut Commands| {
        if !b.idx.is_empty() {
            commands.spawn((Mesh3d(meshes.add(b.mesh())), MeshMaterial3d(mat.clone())));
        }
    };

    // 1, 2: the species, one each, on a meadow strip; the small ones further along
    let strip = Patch { at: Vec3::new(-5.0, 0.0, -8.0), size: 100.0, ground: Ground::Meadow, seed: 1, amp: 0.0 };
    let mut b = Builder::default();
    strip.build(&mut b);
    spawn(b, &mut meshes, &mut commands);
    let trees = [Species::Oak, Species::Birch, Species::AutumnMaple, Species::Acacia, Species::SwampTree, Species::Pine, Species::SnowPine];
    for (i, s) in trees.iter().enumerate() {
        let mut b = Builder::default();
        b.plant(&s.grow(7 + i as u64), Vec3::new(4.0 + i as f32 * 8.5, BLOCK, 0.0), VOXEL_M);
        spawn(b, &mut meshes, &mut commands);
    }
    let mut b = Builder::default();
    for (i, s) in [Species::Cactus, Species::Snag, Species::Shrub].iter().enumerate() {
        b.plant(&s.grow(3 + i as u64), Vec3::new(71.0 + i as f32 * 2.6, BLOCK, -0.5), VOXEL_M);
    }
    for k in 0..40u64 {
        let mut r = Rng::new(k * 31 + 5);
        let s = if k % 4 == 0 { Species::Flower } else { Species::GrassTuft };
        let (x, z) = (72.0 + r.unit() * 6.0, 1.0 + r.unit() * 3.0);
        b.plant(&s.grow(k), Vec3::new(x, BLOCK, z), VOXEL_M);
    }
    spawn(b, &mut meshes, &mut commands);

    // 3, 4: a mixed forest, 64 m square, with shrubs, grass and flowers under it
    let forest = Patch { at: Vec3::new(0.0, 0.0, 200.0), size: 64.0, ground: Ground::Meadow, seed: 3, amp: 1.2 };
    let mut b = Builder::default();
    forest.build(&mut b);
    spawn(b, &mut meshes, &mut commands);
    populate(&forest, &[(Species::Oak, 4.0, 0.22, 11), (Species::Birch, 4.0, 0.16, 12), (Species::Pine, 4.0, 0.08, 13), (Species::Shrub, 2.0, 0.12, 14)], &[(Species::GrassTuft, 0.9, 0.2), (Species::Flower, 2.0, 0.08)], &mut meshes, &mut commands, &mut spawn);

    // 5: one oak at plant size and the same oak at world-block size
    let mut b = Builder::default();
    Patch { at: Vec3::new(-120.0, 0.0, -10.0), size: 40.0, ground: Ground::Meadow, seed: 5, amp: 0.0 }.build(&mut b);
    let oak = Species::Oak.grow(21);
    b.plant(&as_blocks(&oak), Vec3::new(-105.0, BLOCK, 0.0), BLOCK);
    b.plant(&oak, Vec3::new(-95.0, BLOCK, 0.0), VOXEL_M);
    spawn(b, &mut meshes, &mut commands);

    // 6-9: biomes
    let biomes = [
        (Patch { at: Vec3::new(280.0, 0.0, -10.0), size: 48.0, ground: Ground::Tundra, seed: 6, amp: 1.0 }, vec![(Species::SnowPine, 4.0, 0.3, 21)], vec![]),
        (Patch { at: Vec3::new(280.0, 0.0, 190.0), size: 48.0, ground: Ground::Desert, seed: 7, amp: 1.5 }, vec![(Species::Cactus, 4.0, 0.22, 22), (Species::Shrub, 4.0, 0.08, 23)], vec![(Species::GrassTuft, 1.6, 0.18)]),
        (Patch { at: Vec3::new(480.0, 0.0, -10.0), size: 48.0, ground: Ground::Ash, seed: 8, amp: 1.0 }, vec![(Species::Snag, 4.0, 0.25, 24)], vec![]),
        (Patch { at: Vec3::new(480.0, 0.0, 190.0), size: 48.0, ground: Ground::Swamp, seed: 9, amp: 0.6 }, vec![(Species::SwampTree, 4.0, 0.3, 25), (Species::Shrub, 3.0, 0.1, 26)], vec![(Species::GrassTuft, 1.0, 0.2)]),
    ];
    for (p, trees, cover) in biomes {
        let mut b = Builder::default();
        p.build(&mut b);
        spawn(b, &mut meshes, &mut commands);
        populate(&p, &trees, &cover, &mut meshes, &mut commands, &mut spawn);
        if p.ground == Ground::Swamp {
            // standing water in the low ground
            commands.spawn((
                Mesh3d(meshes.add(Plane3d::default().mesh().size(p.size, p.size))),
                MeshMaterial3d(mats.add(StandardMaterial {
                    base_color: Color::srgba(0.18, 0.26, 0.2, 0.78),
                    alpha_mode: AlphaMode::Blend,
                    perceptual_roughness: 0.08,
                    ..default()
                })),
                Transform::from_translation(p.at + Vec3::new(p.size * 0.5, 0.62, p.size * 0.5)),
            ));
        }
    }

    let first = &SHOTS[0];
    commands.spawn((
        Camera3d::default(),
        Hdr,
        Tonemapping::TonyMcMapface,
        Transform::from_translation(first.eye).looking_at(first.look, Vec3::Y),
        DistanceFog {
            color: Color::srgb(0.66, 0.78, 0.92),
            directional_light_color: Color::srgba(1.0, 0.92, 0.75, 0.4),
            directional_light_exponent: 24.0,
            falloff: FogFalloff::from_visibility(600.0),
        },
    ));
    commands.spawn((
        Sun,
        DirectionalLight { illuminance: 14000.0, shadow_maps_enabled: true, color: Color::srgb(1.0, 0.96, 0.88), ..default() },
        Transform::default().looking_to(first.sun, Vec3::Y),
        CascadeShadowConfigBuilder { num_cascades: 4, minimum_distance: 0.1, first_cascade_far_bound: 8.0, maximum_distance: 90.0, overlap_proportion: 0.25 }.build(),
    ));
}

/// Trees by placement (species, cell m, density, seed) and cover on a jittered grid, on `p`'s
/// ground. Grouped into a few meshes.
fn populate(
    p: &Patch,
    trees: &[(Species, f32, f32, u64)],
    cover: &[(Species, f32, f32)],
    meshes: &mut Assets<Mesh>,
    commands: &mut Commands,
    spawn: &mut dyn FnMut(Builder, &mut Assets<Mesh>, &mut Commands),
) {
    let mut taken: Vec<(f32, f32, f32)> = Vec::new();
    for (s, cell, density, seed) in trees {
        let mut b = Builder::default();
        for (x, z, ps) in place(*seed, p.size - 2.0, *cell, *density, *s) {
            let (x, z) = (x + 1.0, z + 1.0);
            // a little room round every other plant too
            if taken.iter().any(|(tx, tz, r)| (tx - x) * (tx - x) + (tz - z) * (tz - z) < (r.max(s.spacing_m()) * 0.6).powi(2)) {
                continue;
            }
            taken.push((x, z, s.spacing_m()));
            b.plant(&s.grow(ps), p.at + Vec3::new(x, p.y(x, z), z), VOXEL_M);
        }
        spawn(b, meshes, commands);
    }
    for (s, cell, density) in cover {
        let mut b = Builder::default();
        let n = (p.size / cell) as i32;
        for i in 0..n {
            for j in 0..n {
                let mut r = Rng::new((i as u64) << 20 ^ j as u64 ^ (*s as u64) << 40 ^ 0xC0FE);
                if r.unit() >= *density {
                    continue;
                }
                let (x, z) = ((i as f32 + r.unit()) * cell, (j as f32 + r.unit()) * cell);
                if taken.iter().any(|(tx, tz, _)| (tx - x) * (tx - x) + (tz - z) * (tz - z) < 0.6) {
                    continue;
                }
                b.plant(&s.grow(r.next_u64()), p.at + Vec3::new(x, p.y(x, z), z), VOXEL_M);
            }
        }
        spawn(b, meshes, commands);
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

fn shoot(
    mut shots: ResMut<Shots>,
    mut cams: Query<&mut Transform, (With<Camera3d>, Without<Sun>)>,
    mut suns: Query<&mut Transform, (With<Sun>, Without<Camera3d>)>,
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
        for mut t in &mut cams {
            *t = Transform::from_translation(shot.eye).looking_at(shot.look, Vec3::Y);
        }
        for mut t in &mut suns {
            *t = Transform::default().looking_to(shot.sun, Vec3::Y);
        }
    }
    shots.frames += 1;
    if shots.frames == SETTLE {
        let path = shots.out.join(format!("{}.png", shot.name));
        let _ = std::fs::remove_file(&path);
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path.clone()));
        shots.waiting = Some(path);
    }
}
