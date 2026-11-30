//! Candidate 1, "Ink drop" (docs/design/studio-intro.md): a single drop of ink falls onto a sheet
//! of paper, seen from above at a slant. It hits (`splat`) and throws out one ink block per cell
//! of the wordmark, on seeded paths; time slows and the blocks hang in the air, then each flies to
//! its own cell. The word stands upright on the paper while the camera swings round to face it,
//! and a few stray drops land as small flat splats on the paper in front of it. Last, one more
//! drop falls into the dot's place after the K, turns VERMILION as it lands (`pop`) and grows to
//! the full 2 × 2 dot: the logo's full stop.
//!
//! Timeline: 0 to 0.8 s the fall; 0.8 to 1.2 s the splash, 1.2 to 1.6 s the hang; 1.6 to 3.0 s the
//! gathering; 3.0 to 3.3 s the last drop falls; 3.3 to 3.4 s it turns red and the dot grows; then
//! the logo holds to the end.
//!
//! `cargo run --release -p vox-client --example intro_ink_drop`

use std::f32::consts::{PI, TAU};

use bevy::prelude::*;
use vox_client::intro::{self, BLOCK, Cues, IntroClock, IntroSeed, Kit, STUDIO, colours, ease};

/// When the drop lands and the splash starts, seconds.
const SPLAT: f32 = 0.8;
/// When the blocks have hung and the gathering starts, seconds.
const GATHER: f32 = 1.6;
/// When every block is in its cell; the word stands from here, seconds.
const WORD: f32 = 3.0;
/// When the last drop starts to fall into the dot's place, seconds (the word stands by then).
const LAST: f32 = 3.0;
/// When the last drop lands and turns VERMILION, seconds.
const LAND: f32 = 3.3;
/// When the dot is full (2 × 2 cells); the logo holds from here, seconds.
const GROW: f32 = 3.4;
/// The intro's length: the logo holds for its last 1.1 s (from `GROW`).
const SECONDS: f32 = 4.5;
/// Where the drop lands: its centre at rest on the paper (the paper's top is at y = 0), metres.
const SPOT: Vec3 = Vec3::new(0.0, 0.25, -1.5);
/// The drop's height above SPOT where it starts to fall, metres.
const FALL: f32 = 2.0;
/// The splash drop is two blocks across: a fat drop reads from the far camera.
const DROP: f32 = 2.0;
/// How high above the dot's place the last drop starts to fall, metres: above the top of the frame.
const LAST_FROM: f32 = 6.5;
/// The plane the word stands in (the centre of its cells' depth), metres.
const WORD_Z: f32 = BLOCK * 0.5;
/// The camera's start: above and in front, looking down at the spot at a slant.
const EYE_START: Vec3 = Vec3::new(0.0, 6.0, 3.0);
/// The height the final view aims at (the middle of the logo), metres.
const WORD_HEIGHT: f32 = 0.9;
/// The final view looks this many degrees down at the logo, from above, so the stray splats on
/// the paper in front of the word read (level, they are edge-on and invisible).
const LOOK_DOWN: f32 = 9.0;
/// The camera's one swing, from the slant to the final view: it starts in the hang and ends
/// before the last block is home, so the move is a single eased curve, never a cut.
const SWING: (f32, f32) = (1.4, 2.9);
/// A stray drop's splat, as a thickness in blocks (it lies flat on the paper).
const DOT_THICK: f32 = 0.12;
/// How high a stray drop falls from, metres.
const DOT_FALL: f32 = 2.5;

fn main() {
    intro::run(intro::Intro { name: "ink-drop", seconds: SECONDS, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_systems(Startup, setup).add_systems(Update, animate);
}

/// One part of the scene, and how it moves.
#[derive(Component)]
enum Part {
    /// the splash's drop, until it lands
    Drop,
    /// one block of the splash, which ends in its cell
    Splash(Splash),
    /// a stray drop, which lands as a small dot
    Dot(Dot),
    /// the last drop: it falls into the dot's first cell, turns VERMILION (`red`) as it lands
    LastDrop { at: Vec3, red: Handle<StandardMaterial> },
    /// one of the other three cells of the dot, which grows out at its place
    DotCell,
}

struct Splash {
    /// where it hangs after the splash, metres
    hang: Vec3,
    /// its cell in the word, metres
    cell: Vec3,
    /// seconds after GATHER before it starts to fly to its cell (so they do not all arrive as one)
    wait: f32,
    /// how high its path to the cell arcs, metres
    lift: f32,
    /// how far it turns on the way out, radians; it turns back to upright in the word
    spin: f32,
    /// where its hanging bob starts in its cycle
    phase: f32,
}

struct Dot {
    /// where it lands on the paper, metres (x and z; y is 0)
    at: Vec3,
    /// its footprint when it lands, in blocks across (1 to 3)
    foot: f32,
    /// when it starts to fall, seconds
    falls: f32,
}

/// The final camera: where it ends and what it looks at, metres.
#[derive(Resource)]
struct Framing {
    eye: Vec3,
    aim: Vec3,
}

/// The centre of cell `c` of the logo (the word and its dot share one frame), in metres. The logo
/// is `logo` cells wide and is centred on x = 0 exactly (so its half-cell offset is not rounded
/// away, as `intro::cell_centre` on an integer offset would).
fn logo_at(c: IVec2, logo: IVec2) -> Vec3 {
    Vec3::new((c.x as f32 + 0.5 - logo.x as f32 * 0.5) * BLOCK, (c.y as f32 + 0.5) * BLOCK, WORD_Z)
}

fn setup(
    mut commands: Commands,
    mut kit: ResMut<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut cues: ResMut<Cues>,
    seed: Res<IntroSeed>,
) {
    // every random choice comes from this one generator, in a fixed order, so a recording repeats
    let mut rng = intro::Rng::new(seed.0);

    // the whole logo, dot included, is centred and framed
    let logo = intro::logo_size(STUDIO);
    let back = intro::distance_to_fit(logo.x as f32 * BLOCK);
    let aim = Vec3::new(0.0, WORD_HEIGHT, WORD_Z);
    let eye = aim + Vec3::new(0.0, back * LOOK_DOWN.to_radians().tan(), back);
    commands.insert_resource(Framing { eye, aim });
    commands.spawn((Camera3d::default(), Transform::from_translation(EYE_START).looking_at(SPOT, Vec3::Y)));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(3.0, 8.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the paper: one big flat block, its top at y = 0
    commands.spawn((
        Mesh3d(kit.cube.clone()),
        MeshMaterial3d(kit.material(&mut materials, colours::PAPER)),
        Transform::from_xyz(0.0, -BLOCK * 0.5, 0.0).with_scale(Vec3::new(200.0, 1.0, 200.0)),
    ));

    commands.spawn((kit.block(&mut materials, colours::INK, SPOT + Vec3::Y * FALL), Part::Drop));

    // one splash block per cell, in the word's own order, each on its own seeded path
    for c in intro::wordmark(STUDIO) {
        let cell = logo_at(c, logo);
        let theta = rng.range(0.0, TAU);
        let reach = rng.range(0.8, 3.0);
        let height = rng.range(0.6, 2.4);
        let part = Splash {
            hang: SPOT + Vec3::new(theta.cos() * reach, height, theta.sin() * reach),
            cell,
            wait: rng.range(0.0, 0.4),
            lift: rng.range(0.2, 0.8),
            spin: rng.range(-2.5, 2.5),
            phase: rng.range(0.0, TAU),
        };
        commands.spawn((kit.block(&mut materials, colours::INK, SPOT), Part::Splash(part)));
    }

    // four stray drops, landing as flat splats on the paper in front of the word (toward the
    // camera), spread under it and never in line with its letters: x stays within 6.4 m, and the
    // dot is 7.6 m or more to the right
    for k in 0..4 {
        let at = Vec3::new(rng.range(-6.0, 6.0), 0.0, rng.range(1.5, 3.0));
        let foot = rng.range(1.0, 3.0);
        let falls = 0.9 + k as f32 * 0.12 + rng.range(0.0, 0.04);
        commands.spawn((kit.block(&mut materials, colours::INK, at), Part::Dot(Dot { at, foot, falls })));
    }

    // the logo's dot: its cells, in the word's frame. The first (lowest, leftmost) is where the
    // last drop lands and turns red; the other three grow out of it.
    let dot = intro::logo_dot(STUDIO);
    let first = *dot.iter().min_by_key(|c| (c.x, c.y)).expect("the dot has cells");
    let red = kit.material(&mut materials, colours::VERMILION);
    let at = logo_at(first, logo);
    commands.spawn((kit.block(&mut materials, colours::INK, at), Part::LastDrop { at, red }));
    for c in dot.iter().filter(|c| **c != first) {
        commands.spawn((kit.block(&mut materials, colours::VERMILION, logo_at(*c, logo)), Part::DotCell));
    }

    cues.at(SPLAT, "sounds/splat.wav");
    cues.at_volume(LAND, "sounds/pop.wav", 0.7);
}

fn animate(
    clock: Res<IntroClock>,
    framing: Res<Framing>,
    mut parts: Query<(&Part, &mut Transform, &mut MeshMaterial3d<StandardMaterial>), Without<Camera3d>>,
    mut camera: Query<&mut Transform, With<Camera3d>>,
) {
    let t = clock.t;
    for (part, mut tr, mut mat) in &mut parts {
        match part {
            Part::Drop => {
                if t >= SPLAT {
                    tr.scale = Vec3::ZERO;
                } else {
                    let f = clock.progress(0.0, SPLAT);
                    tr.translation = SPOT + Vec3::Y * FALL * (1.0 - ease::in_cubic(f));
                    tr.scale = Vec3::splat(DROP);
                }
            }
            Part::Splash(s) => {
                if t < SPLAT {
                    tr.scale = Vec3::ZERO;
                } else {
                    // the throw: fast out of the splash, slowing as it reaches its hang (time slows)
                    let burst = clock.progress(SPLAT, SPLAT + 0.4);
                    // then the gathering, each block starting at its own moment, arriving at WORD
                    let gather = ease::in_out_cubic(clock.progress(GATHER + s.wait, WORD));
                    // a slight bob while it hangs, which fades as it sets off for its cell
                    let bob = (t * 5.0 + s.phase).sin() * 0.03 * burst * (1.0 - gather);
                    let out = SPOT.lerp(s.hang, ease::out_cubic(burst));
                    tr.translation = out.lerp(s.cell, gather) + Vec3::Y * (s.lift * (PI * gather).sin() + bob);
                    // it turns in the air and comes to rest upright in its cell
                    tr.rotation = Quat::from_rotation_y(s.spin * burst * (1.0 - gather));
                    tr.scale = Vec3::ONE;
                }
            }
            Part::Dot(d) => {
                if t < d.falls {
                    tr.scale = Vec3::ZERO;
                } else {
                    // it falls as a small drop, then spreads flat to its footprint where it lands
                    let fall = clock.progress(d.falls, d.falls + 0.25);
                    let land = clock.progress(d.falls + 0.25, d.falls + 0.35);
                    let side = BLOCK * (0.6 + (d.foot - 0.6) * land);
                    let thick = BLOCK * (0.6 + (DOT_THICK - 0.6) * land);
                    let y = thick * 0.5 + DOT_FALL * (1.0 - ease::in_cubic(fall));
                    tr.translation = Vec3::new(d.at.x, y, d.at.z);
                    tr.scale = Vec3::new(side, thick, side) / BLOCK;
                }
            }
            Part::LastDrop { at, red } => {
                if t < LAST {
                    tr.scale = Vec3::ZERO;
                } else {
                    // one block, falling from above the frame straight down into the dot's place;
                    // it is ink until it lands, then VERMILION
                    let f = clock.progress(LAST, LAND);
                    tr.translation = *at + Vec3::Y * LAST_FROM * (1.0 - ease::in_cubic(f));
                    tr.scale = Vec3::ONE;
                    if t >= LAND {
                        mat.0 = red.clone();
                    }
                }
            }
            Part::DotCell => {
                // the other three cells pop out of the air where the drop lands, to full size
                tr.scale = Vec3::splat(ease::out_back(clock.progress(LAND, GROW)));
            }
        }
    }

    // the camera holds on the splash, then one eased swing from above to the final view
    let e = ease::in_out_cubic(clock.progress(SWING.0, SWING.1));
    let eye = EYE_START.lerp(framing.eye, e);
    let aim = SPOT.lerp(framing.aim, e);
    for mut cam in &mut camera {
        *cam = Transform::from_translation(eye).looking_at(aim, Vec3::Y);
    }
}
