//! Intro candidate 3, "Squid" (docs/design/studio-intro.md): a small mechanical squid made of
//! STEEL blocks, the studio's possible mascot, with two VERMILION eyes and eight tentacles of
//! block chains that wave on seeded phases. It drops onto the paper, squeezes, squirts a jet of
//! ink (`splat`), and the jet's blocks arc out and each land on its own cell of "MACHINE INK",
//! which stands beside the squid. Last, a small squeeze shoots one VERMILION blob in a high arc
//! over the word to the place of the logo's red dot, where it lands as the full 2 x 2 dot. The
//! squid blinks once the dot has landed, then bobs.
//!
//! Timeline: 0 to 1.0 s it arrives; 1.0 to 1.3 s the squeeze; 1.3 to about 2.65 s the jet (the
//! word's cells are hidden until their block lands, so the word forms left to right); 2.7 to
//! 2.95 s a small second squeeze; 2.8 to 3.3 s the red blob's arc, landing as the dot at 3.3 s
//! (with a `pop`); a blink at 3.45 s; then the logo holds to the end at 4.5 s.
//!
//! `cargo run --release -p vox-client --example intro_squid`

use std::f32::consts::{PI, TAU};

use bevy::prelude::*;
use vox_client::intro::{self, BLOCK, Cues, IntroClock, IntroSeed, Kit, Rng, STUDIO, cells_mesh, colours, ease};

/// The squid's scale: one of its blocks is 0.375 m, so the mantle (nine levels) is about 3.4 m
/// high with its tentacles hanging below, a couple of times the 1.75 m height of the wordmark.
const SCALE: f32 = 1.5;
/// Where the squid stands, in metres across the paper.
const SQUID_X: f32 = -8.2;
/// The word's left edge: just beside the squid's right side.
const WORD_LEFT: f32 = SQUID_X + 2.4;
/// The root's height with the tentacle tips on the paper (the tips sit half a block below the last segment).
const REST_Y: f32 = (SEGMENTS as f32 + 0.5) * BLOCK * SCALE;
/// The jet leaves the bottom of the mantle.
const NOZZLE_Y: f32 = REST_Y - 0.5 * BLOCK * SCALE;
/// When the squeeze is at its fullest and the splat sounds.
const JET_AT: f32 = 1.3;
/// When the squid's last, small squeeze fires the red blob.
const BLOB_AT: f32 = 2.8;
/// When the red blob lands and becomes the logo's dot (with a `pop`).
const BLOB_LAND: f32 = 3.3;
/// The dot's footprint in blocks: 2 × 2 on the baseline, one block deep (`intro::DOT` cells).
const DOT_SCALE: Vec3 = Vec3::new(intro::DOT as f32, intro::DOT as f32, 1.0);
/// Blocks per tentacle.
const SEGMENTS: usize = 4;
/// Where each tentacle hangs, as a cell of the mantle's bottom ring (x, z).
const ANCHORS: [(i32, i32); 8] = [(-2, -2), (0, -2), (2, -2), (2, 0), (2, 2), (0, 2), (-2, 2), (-2, 0)];
/// The mantle, bottom to top: how far it reaches from its centre line at each level (a square
/// of 2 * h + 1 cells), so the body tapers to a point.
const HALF: [i32; 9] = [2, 2, 2, 2, 2, 2, 1, 1, 0];

/// The root of the squid: its position, and the squeeze that scales it.
#[derive(Component)]
struct Squid;

/// One block of a tentacle. `k` is its place in the chain (0 at the body), `anchor` the metres
/// across the body where the chain hangs, `phase` its seeded wave.
#[derive(Component)]
struct Tentacle {
    anchor: Vec2,
    k: usize,
    phase: f32,
}

/// One eye, a cell on the front of the mantle; it shuts for a moment when it blinks.
#[derive(Component)]
struct Eye;

/// One block of the ink jet: it flies from `from` to `to` over `start..end`, rising by `arc`.
#[derive(Component)]
struct Jet {
    from: Vec3,
    to: Vec3,
    arc: f32,
    start: f32,
    end: f32,
}

/// The red blob: it flies from the nozzle to the dot's centre over `BLOB_AT..BLOB_LAND`, rising
/// by `arc`, and at the landing it swells into the dot's 2 × 2 footprint.
#[derive(Component)]
struct Blob {
    from: Vec3,
    to: Vec3,
    arc: f32,
}

/// A cell of the word: hidden until its jet block lands at `done`, then it is the word.
#[derive(Component)]
struct WordCell {
    done: f32,
}

fn main() {
    intro::run(intro::Intro { name: "squid", seconds: 4.5, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_systems(Startup, setup).add_systems(Update, (squid_pose, tentacles, eyes, jets, word_cells, blob));
}

/// `t` from `from` to `to` as 0 to 1, clamped (the harness clock's `progress`, for a plain time).
fn prog(t: f32, from: f32, to: f32) -> f32 {
    ((t - from) / (to - from)).clamp(0.0, 1.0)
}

/// How far the mantle is squeezed in: 0 to 1 over the squeeze, then it relaxes after the jet.
fn squeeze(t: f32) -> f32 {
    ease::smooth(prog(t, 1.0, 1.3)) * (1.0 - ease::smooth(prog(t, 1.3, 1.8)))
}

/// The small squeeze that fires the red blob: half the strength of the first, 2.7 to 2.95 s.
fn dot_squeeze(t: f32) -> f32 {
    0.5 * ease::smooth(prog(t, 2.7, 2.8)) * (1.0 - ease::smooth(prog(t, 2.8, 2.95)))
}

/// The root's height: it drifts down into place over the first second, then bobs gently once
/// the word is in.
fn root_y(t: f32) -> f32 {
    // out_back would overshoot below the paper and sink the tentacles into it, so the landing
    // is a soft ease-out instead
    let drop = 4.0 * (1.0 - ease::out_cubic(prog(t, 0.0, 1.0)));
    let bob = (t * 2.4).sin() * 0.05 * ease::smooth(prog(t, 1.6, 2.6));
    REST_Y + drop + bob
}

/// The eyes' height while they blink: shut for about 0.15 s (five frames at 30 fps), just after
/// the red dot lands.
fn eyes_open(t: f32) -> f32 {
    if (3.45..3.6).contains(&t) { 0.15 } else { 1.0 }
}

fn setup(
    mut commands: Commands,
    mut kit: ResMut<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cues: ResMut<Cues>,
    seed: Res<IntroSeed>,
) {
    let mut rng = Rng::new(seed.0);
    let word = intro::wordmark(STUDIO);
    let word_w = intro::wordmark_size(STUDIO).x as f32;

    // the squid (with its fins and tentacles), the word and its red dot are one group, centred
    // with about 7% of the frame empty on each side: distance_to_fit leaves 15% in all, so fit
    // to the group's width over 0.84 of the frame. The group is the whole logo (65 cells wide,
    // dot included), not the wordmark alone.
    let logo_w = intro::logo_size(STUDIO).x as f32;
    let left = SQUID_X - 1.5;
    let right = WORD_LEFT + logo_w * BLOCK;
    // the squid's fins and tentacles reach a little further left than `left` says, so the
    // camera is nudged left to centre the group
    let cx = (left + right) * 0.5 - 0.25;
    let back = intro::distance_to_fit((right - left) / (0.84 * 1.15));
    commands.spawn((Camera3d::default(), Transform::from_xyz(cx, 2.6, back).looking_at(Vec3::new(cx, 2.2, 0.0), Vec3::Y)));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(3.0, 8.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the mantle: one mesh of STEEL cells, centred on the squid's axis. cells_mesh puts cell c
    // at (c + 0.5) blocks, so the mesh is moved back half a block to put c at c blocks.
    let mut cells = vec![];
    for (y, &h) in HALF.iter().enumerate() {
        for x in -h..=h {
            for z in -h..=h {
                cells.push((IVec3::new(x, y as i32, z), colours::STEEL));
            }
        }
    }
    // two short fins near the top, one each side, flat in the middle line
    for side in [-1, 1] {
        for c in [IVec3::new(2, 5, 0), IVec3::new(3, 5, 0), IVec3::new(3, 6, 0), IVec3::new(2, 6, 0)] {
            cells.push((IVec3::new(c.x * side, c.y, c.z), colours::STEEL));
        }
    }
    let mantle = meshes.add(cells_mesh(&cells));
    let mantle_mat = kit.material(&mut materials, Color::WHITE);

    // the paper is lit a little from within, so it reads as the same paper as the background
    // (a plain lit plane falls to grey at a grazing angle and shows a seam at the horizon)
    let paper = materials.add(StandardMaterial {
        base_color: colours::PAPER,
        emissive: colours::PAPER.to_linear() * 0.45,
        perceptual_roughness: 0.85,
        ..default()
    });
    commands.spawn((
        Mesh3d(kit.cube.clone()),
        MeshMaterial3d(paper),
        Transform::from_xyz(0.0, -BLOCK * 0.5, 0.0).with_scale(Vec3::new(200.0, 1.0, 200.0)),
    ));

    let mut squid = commands.spawn((
        Squid,
        Transform::from_xyz(SQUID_X, REST_Y, 0.0).with_scale(Vec3::splat(SCALE)),
        Visibility::default(),
    ));
    squid.with_children(|p| {
        p.spawn((Mesh3d(mantle), MeshMaterial3d(mantle_mat), Transform::from_translation(Vec3::splat(-0.5 * BLOCK))));

        // two eyes on the front, one cell out from the mantle's face
        for side in [-1.0, 1.0] {
            let (m, mat, t) = kit.block(&mut materials, colours::VERMILION, Vec3::new(side * BLOCK, 3.0 * BLOCK, 3.0 * BLOCK));
            p.spawn((m, mat, t, Eye));
        }

        // eight tentacles, each a chain of SEGMENTS blocks; each has its own seeded wave
        for (x, z) in ANCHORS {
            let phase = rng.range(0.0, TAU);
            for k in 0..SEGMENTS {
                let anchor = Vec2::new(x as f32 * BLOCK, z as f32 * BLOCK);
                let (m, mat, t) = kit.block(&mut materials, colours::STEEL, Vec3::ZERO);
                p.spawn((m, mat, t, Tentacle { anchor, k, phase }));
            }
        }
    });

    // the jet: one ink block for each cell of the word. Each starts at the nozzle a moment
    // after the splat (later for cells further right, so the word forms left to right), flies
    // in an arc, and lands on its cell. The cell itself appears as the block lands.
    for c in &word {
        let x_frac = c.x as f32 / word_w;
        let start = JET_AT + 0.3 * x_frac + 0.12 * rng.unit();
        let end = start + 0.8 + 0.12 * rng.unit();
        let from = Vec3::new(SQUID_X + rng.range(-0.12, 0.12), NOZZLE_Y + rng.range(-0.05, 0.05), rng.range(-0.12, 0.12));
        let to = intro::cell_centre(IVec3::new(c.x, c.y, 0)) + Vec3::X * WORD_LEFT;
        let arc = rng.range(1.0, 2.5);

        let (m, mat, mut t) = kit.block(&mut materials, colours::INK, from);
        t.scale = Vec3::ZERO;
        commands.spawn((m, mat, t, Jet { from, to, arc, start, end }));

        let (m, mat, mut t) = kit.block(&mut materials, colours::INK, to);
        t.scale = Vec3::ZERO;
        commands.spawn((m, mat, t, WordCell { done: end }));
    }

    // the red blob: one VERMILION block from the nozzle, in a high arc to the centre of the
    // dot's 2 x 2 cells (the dot's cells are `intro::logo_dot`, in the wordmark's frame)
    let dot = intro::logo_dot(STUDIO);
    let dot_centre = dot.iter().map(|d| intro::cell_centre(IVec3::new(d.x, d.y, 0))).sum::<Vec3>() / dot.len() as f32 + Vec3::X * WORD_LEFT;
    let (m, mat, mut t) = kit.block(&mut materials, colours::VERMILION, Vec3::new(SQUID_X, NOZZLE_Y, 0.0));
    t.scale = Vec3::ZERO;
    commands.spawn((m, mat, t, Blob { from: Vec3::new(SQUID_X, NOZZLE_Y, 0.0), to: dot_centre, arc: 2.5 }));

    cues.at(JET_AT, "sounds/splat.wav");
    cues.at_volume(BLOB_LAND, "sounds/pop.wav", 0.7);
}

/// The squid's root: drifts down, squeezes, bobs.
fn squid_pose(clock: Res<IntroClock>, mut squids: Query<&mut Transform, With<Squid>>) {
    let t = clock.t;
    let q = squeeze(t) + dot_squeeze(t);
    for mut tr in &mut squids {
        tr.translation = Vec3::new(SQUID_X, root_y(t), 0.0);
        // the mantle squeezes in across and up; its base stays on the squid's axis
        tr.scale = Vec3::new(1.0 + 0.12 * q, 1.0 - 0.22 * q, 1.0 + 0.12 * q) * SCALE;
    }
}

/// Each tentacle block sways in its own seeded wave; deeper blocks sway further. The chains
/// also fan outwards from the body, the way a squid's arms spread, so it reads as a squid.
fn tentacles(clock: Res<IntroClock>, mut blocks: Query<(&Tentacle, &mut Transform)>) {
    let t = clock.t;
    for (tn, mut tr) in &mut blocks {
        let k = tn.k as f32;
        let ph = tn.phase + k * 0.9;
        let sway = Vec3::new((t * 1.7 + ph).sin(), 0.0, (t * 1.3 + ph).cos() * 0.7) * (k + 1.0) * 0.25 * BLOCK;
        let fan = Vec3::new(tn.anchor.x, 0.0, tn.anchor.y).normalize_or_zero() * (k + 1.0) * 0.35 * BLOCK;
        tr.translation = Vec3::new(tn.anchor.x, -(k + 1.0) * BLOCK, tn.anchor.y) + sway + fan;
    }
}

/// The eyes shut for a moment (see `eyes_open`), once the word is done.
fn eyes(clock: Res<IntroClock>, mut eyes: Query<&mut Transform, With<Eye>>) {
    let open = eyes_open(clock.t);
    for mut tr in &mut eyes {
        tr.scale = Vec3::new(1.0, open, 1.0);
    }
}

/// The jet's blocks: each one is shown while it flies, from the nozzle to its cell.
fn jets(clock: Res<IntroClock>, mut jets: Query<(&Jet, &mut Transform)>) {
    let t = clock.t;
    for (j, mut tr) in &mut jets {
        if t < j.start || t >= j.end {
            tr.scale = Vec3::ZERO;
            continue;
        }
        let p = prog(t, j.start, j.end);
        tr.translation = j.from.lerp(j.to, ease::smooth(p)) + Vec3::Y * j.arc * (p * PI).sin();
        tr.scale = Vec3::ONE;
    }
}

/// The red blob: it flies from the nozzle in its arc, then swells over its last 0.1 s into the
/// dot's 2 × 2 footprint at the landing, and stays there as the logo's full stop.
fn blob(clock: Res<IntroClock>, mut blobs: Query<(&Blob, &mut Transform)>) {
    let t = clock.t;
    for (b, mut tr) in &mut blobs {
        if t < BLOB_AT {
            tr.scale = Vec3::ZERO;
            continue;
        }
        let p = prog(t, BLOB_AT, BLOB_LAND);
        tr.translation = b.from.lerp(b.to, ease::smooth(p)) + Vec3::Y * b.arc * (p * PI).sin();
        let swell = ease::smooth(prog(t, BLOB_LAND - 0.1, BLOB_LAND));
        tr.scale = Vec3::ONE.lerp(DOT_SCALE, swell);
    }
}

/// The word's cells: each appears as its jet block lands.
fn word_cells(clock: Res<IntroClock>, mut cells: Query<(&WordCell, &mut Transform)>) {
    let t = clock.t;
    for (c, mut tr) in &mut cells {
        tr.scale = if t >= c.done { Vec3::ONE } else { Vec3::ZERO };
    }
}
