//! The studio intro the desktop game plays at its start, "Ink drop" (docs/design/studio-intro.md,
//! candidate 1): a single drop of liquid ink falls onto a sheet of paper, seen from above at a
//! slant. It hits (`splat`) and bursts into droplets (the ray-marched metaballs of
//! `intro::fx::liquid`); as they fly, one ink block per cell of the
//! wordmark grows out of each droplet while the liquid shrinks away, so the splash turns into
//! voxels. Time slows and the blocks hang in the air, then each flies to its own cell. The word
//! stands upright on the paper while the camera swings round to face it, and a few stray drops
//! land as small wet flat splats on the paper in front of it. Last, one more drop falls as red
//! liquid into the dot's place, flattens as it lands (`pop`) and the 2 x 2 VERMILION dot grows
//! out of it: the logo's full stop. The paper has its fibre grain (`intro::fx::paper`).
//!
//! Timeline: 0 to 0.8 s the fall; 0.8 to 1.2 s the liquid splash, turning to blocks; 1.2 to 1.6 s
//! the hang; 1.6 to 3.0 s the gathering; 3.0 to 3.3 s the last drop falls; 3.3 to 3.6 s it
//! flattens and the dot grows out of it; then the logo holds to the end.
//!
//! Everything it spawns is `intro::scoped()`, so in the game it draws on the intro's own layer over
//! the world loading beneath and is removed when it ends; its systems are in `IntroSystems`, so
//! they stop then. The lab plays it alone: `cargo run --release -p vox-client --example
//! intro_ink_drop`.

use std::f32::consts::{PI, TAU};

use bevy::prelude::*;

use super::fx::{liquid, paper};
use super::{BLOCK, Cues, Intro, IntroClock, IntroSeed, IntroSystems, Kit, STUDIO, Scoped, colours, ease, scoped};
use crate::intro;
use liquid::{LiquidMaterial, LiquidPlugin};
use paper::{PaperMaterial, PaperPlugin};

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
/// When the dot is full (2 × 2 cells) and the red liquid gone; the logo holds from here, seconds.
const GROW: f32 = 3.6;
/// When the splash's liquid is gone and only blocks are left, seconds.
const TURNED: f32 = 1.2;
/// The intro's length: the logo holds for its last 1.0 s (from `GROW`).
pub const SECONDS: f32 = 4.6;
/// Where the drop lands: its centre at rest on the paper (the paper's top is at y = 0), metres.
const SPOT: Vec3 = Vec3::new(0.0, 0.25, -1.5);
/// The drop's height above SPOT where it starts to fall, metres.
const FALL: f32 = 2.0;
/// The splash drop's radius, metres: two blocks across, a fat drop reads from the far camera.
const DROP: f32 = BLOCK;
/// The metaballs' blend, metres.
const SMOOTH: f32 = 0.12;
/// How many droplets the splash throws (the liquid shader takes 32 balls: these, the pool and the
/// falling drop's tail).
const DROPLETS: usize = 28;
/// A droplet's radius at its fullest, metres.
const DROPLET: f32 = 0.12;
/// The last drop's radius, metres.
const LAST_R: f32 = 0.2;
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

/// The intro, for `intro::run` (the lab) or `intro::play_in_game` (the game's start).
pub const INTRO: Intro = Intro { name: "ink-drop", seconds: SECONDS, background: colours::PAPER, build };

fn build(app: &mut App) {
    app.add_plugins((LiquidPlugin, PaperPlugin))
        .add_systems(Startup, setup)
        .add_systems(Update, (animate, liquids).in_set(IntroSystems));
}

/// One part of the scene, and how it moves.
#[derive(Component)]
enum Part {
    /// one block of the splash, which ends in its cell
    Splash(Splash),
    /// a stray drop, which lands as a small dot
    Dot(Dot),
    /// one of the four cells of the dot, which grows out of the red liquid
    DotCell,
}

struct Splash {
    /// which droplet it grows out of
    droplet: usize,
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

/// The liquid: the falling drop and its droplets (each at the hang of its leading block), and the
/// red drop.
#[derive(Resource)]
struct Liquids {
    ink: Handle<LiquidMaterial>,
    ink_proxy: Entity,
    red: Handle<LiquidMaterial>,
    red_proxy: Entity,
    /// where each droplet hangs, metres (it flies there from SPOT as its leading block does)
    hangs: Vec<Vec3>,
    /// the middle of the dot, and its four cells' centres, metres
    dot_centre: Vec3,
    dot_cells: Vec<Vec3>,
    /// the paper and the wet splats, whose clock is set each frame
    papers: [Handle<PaperMaterial>; 2],
}

/// The intro's own camera: in the game the world's cameras are Camera3d too.
type IntroCamera = (With<Camera3d>, With<Scoped>);

/// The intro's liquid proxy boxes (the game has none, but the filter keeps it exact).
type LiquidProxy = (With<MeshMaterial3d<LiquidMaterial>>, With<Scoped>);

/// The throw: how far along its way out a block or droplet is, 0 to 1.
fn burst(clock: &IntroClock) -> f32 {
    clock.progress(SPLAT, SPLAT + 0.4)
}

/// The final camera: what it looks at, and how wide the logo it frames is, metres. How far back
/// it stands follows the window's shape (the game's window can be any), see `final_eye`.
#[derive(Resource)]
struct Framing {
    aim: Vec3,
    width: f32,
}

/// Where the final view stands: back far enough to fit the logo across this camera's view, and
/// up enough to look `LOOK_DOWN` degrees down at it.
fn final_eye(framing: &Framing, projection: &Projection) -> Vec3 {
    let (fov, aspect) = match projection {
        Projection::Perspective(p) => (p.fov, p.aspect_ratio),
        _ => (std::f32::consts::FRAC_PI_4, 16.0 / 9.0),
    };
    let back = intro::distance_to_fit_view(framing.width, fov, aspect);
    framing.aim + Vec3::new(0.0, back * LOOK_DOWN.to_radians().tan(), back)
}

/// The centre of cell `c` of the logo (the word and its dot share one frame), in metres. The logo
/// is `logo` cells wide and is centred on x = 0 exactly (so its half-cell offset is not rounded
/// away, as `intro::cell_centre` on an integer offset would).
fn logo_at(c: IVec2, logo: IVec2) -> Vec3 {
    Vec3::new((c.x as f32 + 0.5 - logo.x as f32 * 0.5) * BLOCK, (c.y as f32 + 0.5) * BLOCK, WORD_Z)
}

#[allow(clippy::too_many_arguments)] // a Bevy system takes what it needs
fn setup(
    mut commands: Commands,
    mut kit: ResMut<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut inks: ResMut<Assets<LiquidMaterial>>,
    mut papers: ResMut<Assets<PaperMaterial>>,
    mut cues: ResMut<Cues>,
    seed: Res<IntroSeed>,
) {
    // every random choice comes from this one generator, in a fixed order, so a recording repeats
    let mut rng = intro::Rng::new(seed.0);

    // the whole logo, dot included, is centred and framed
    let logo = intro::logo_size(STUDIO);
    let aim = Vec3::new(0.0, WORD_HEIGHT, WORD_Z);
    commands.insert_resource(Framing { aim, width: logo.x as f32 * BLOCK });
    // the ambient light is the camera's own: in the game the world sets the global one
    commands.spawn((
        Camera3d::default(),
        AmbientLight { brightness: 600.0, ..default() },
        Transform::from_translation(EYE_START).looking_at(SPOT, Vec3::Y),
        scoped(),
    ));
    let light = Transform::from_xyz(3.0, 8.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y);
    commands.spawn((DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() }, light, scoped()));

    // the paper: one big flat block, its top at y = 0, with its fibre grain; the stray splats are
    // wet ink on it
    let paper_mat = papers.add(paper::paper(colours::PAPER));
    let wet = papers.add(paper::ink(colours::INK));
    commands.spawn((
        Mesh3d(kit.cube.clone()),
        MeshMaterial3d(paper_mat.clone()),
        Transform::from_xyz(0.0, -BLOCK * 0.5, 0.0).with_scale(Vec3::new(200.0, 1.0, 200.0)),
        scoped(),
    ));

    // the liquid: the splash's ink and the last drop's red, each in a box refitted every frame
    let toward_light = -light.forward().as_vec3();
    let (ink_proxy, ink) = liquid::spawn_proxy(&mut commands, &mut meshes, &mut inks, LiquidMaterial::new(toward_light));
    let red_look = LiquidMaterial::new(toward_light).coloured(colours::VERMILION);
    let (red_proxy, red) = liquid::spawn_proxy(&mut commands, &mut meshes, &mut inks, red_look);
    commands.entity(ink_proxy).insert(scoped());
    commands.entity(red_proxy).insert(scoped());

    // one splash block per cell, in the word's own order, each on its own seeded path
    let mut hangs = vec![];
    for (i, c) in intro::wordmark(STUDIO).into_iter().enumerate() {
        let cell = logo_at(c, logo);
        let theta = rng.range(0.0, TAU);
        let reach = rng.range(0.8, 3.0);
        let height = rng.range(0.6, 2.4);
        let part = Splash {
            droplet: i % DROPLETS,
            hang: SPOT + Vec3::new(theta.cos() * reach, height, theta.sin() * reach),
            cell,
            wait: rng.range(0.0, 0.4),
            lift: rng.range(0.2, 0.8),
            spin: rng.range(-2.5, 2.5),
            phase: rng.range(0.0, TAU),
        };
        // the first blocks lead the droplets: a droplet flies where its leader does
        if i < DROPLETS {
            hangs.push(part.hang);
        }
        commands.spawn((kit.block(&mut materials, colours::INK, SPOT), Part::Splash(part), scoped()));
    }

    // four stray drops, landing as flat splats on the paper in front of the word (toward the
    // camera), spread under it and never in line with its letters: x stays within 6.4 m, and the
    // dot is 7.6 m or more to the right
    for k in 0..4 {
        let at = Vec3::new(rng.range(-6.0, 6.0), 0.0, rng.range(1.5, 3.0));
        let foot = rng.range(1.0, 3.0);
        let falls = 0.9 + k as f32 * 0.12 + rng.range(0.0, 0.04);
        commands.spawn((
            Mesh3d(kit.cube.clone()),
            MeshMaterial3d(wet.clone()),
            Transform::from_translation(at).with_scale(Vec3::ZERO),
            Part::Dot(Dot { at, foot, falls }),
            scoped(),
        ));
    }

    // the logo's dot: its four cells, in the word's frame, which grow out of the red drop
    let dot_cells: Vec<Vec3> = intro::logo_dot(STUDIO).iter().map(|c| logo_at(*c, logo)).collect();
    let dot_centre = dot_cells.iter().copied().sum::<Vec3>() / dot_cells.len() as f32;
    for at in &dot_cells {
        let (mesh, material, transform) = kit.block(&mut materials, colours::VERMILION, *at);
        commands.spawn((mesh, material, transform.with_scale(Vec3::ZERO), Part::DotCell, scoped()));
    }
    commands.insert_resource(Liquids { ink, ink_proxy, red, red_proxy, hangs, dot_centre, dot_cells, papers: [paper_mat, wet] });

    cues.at(SPLAT, "sounds/splat.wav");
    cues.at_volume(LAND, "sounds/pop.wav", 0.7);
}

fn animate(
    clock: Res<IntroClock>,
    framing: Res<Framing>,
    liquids: Res<Liquids>,
    mut parts: Query<(&Part, &mut Transform), Without<Camera3d>>,
    mut camera: Query<(&mut Transform, &Projection), IntroCamera>,
) {
    let t = clock.t;
    for (part, mut tr) in &mut parts {
        match part {
            Part::Splash(s) => {
                if t < SPLAT {
                    tr.scale = Vec3::ZERO;
                } else {
                    // the throw: fast out of the splash, slowing as it reaches its hang (time slows)
                    let burst = burst(&clock);
                    // then the gathering, each block starting at its own moment, arriving at WORD
                    let gather = ease::in_out_cubic(clock.progress(GATHER + s.wait, WORD));
                    // a slight bob while it hangs, which fades as it sets off for its cell
                    let bob = (t * 5.0 + s.phase).sin() * 0.03 * burst * (1.0 - gather);
                    // it starts where its droplet is and parts from it as the blocks spread out
                    let from = SPOT.lerp(liquids.hangs[s.droplet], ease::out_cubic(burst));
                    let out = from.lerp(SPOT.lerp(s.hang, ease::out_cubic(burst)), ease::smooth(burst));
                    tr.translation = out.lerp(s.cell, gather) + Vec3::Y * (s.lift * (PI * gather).sin() + bob);
                    // it turns in the air and comes to rest upright in its cell
                    tr.rotation = Quat::from_rotation_y(s.spin * burst * (1.0 - gather));
                    // it grows out of the liquid as the droplet shrinks
                    // late and slow at first, so the shrinking droplet is still seen around it (a block
                    // the droplet's size would hide the drain): liquid becoming blocks, not blocks
                    // popping out of balls
                    tr.scale = Vec3::splat(ease::in_out_cubic(clock.progress(SPLAT + 0.15, TURNED)));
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
            Part::DotCell => {
                // the cells grow out of the red liquid as it spreads and shrinks away
                tr.scale = Vec3::splat(ease::out_back(clock.progress(LAND + 0.1, GROW)));
            }
        }
    }

    // the camera holds on the splash, then one eased swing from above to the final view
    let e = ease::in_out_cubic(clock.progress(SWING.0, SWING.1));
    let aim = SPOT.lerp(framing.aim, e);
    for (mut cam, projection) in &mut camera {
        let eye = EYE_START.lerp(final_eye(&framing, projection), e);
        *cam = Transform::from_translation(eye).looking_at(aim, Vec3::Y);
    }
}

/// The liquids' look each frame: the falling drop and splash in ink, the last drop in red, and
/// the paper's and the wet splats' clock.
fn liquids(
    clock: Res<IntroClock>,
    scene: Res<Liquids>,
    mut materials: ResMut<Assets<LiquidMaterial>>,
    mut papers: ResMut<Assets<PaperMaterial>>,
    mut proxies: Query<(&mut Transform, &mut Visibility), LiquidProxy>,
) {
    let t = clock.t;
    for h in &scene.papers {
        if let Some(mut m) = papers.get_mut(h) {
            paper::set_time(&mut m, t);
        }
    }

    let mut ink: Vec<Vec4> = vec![];
    if t < SPLAT {
        // one drop, stretched by two smaller balls trailing above it as it speeds up
        let f = t / SPLAT;
        let y = SPOT.y + FALL * (1.0 - ease::in_cubic(f));
        let s = 0.3 * f * f;
        ink.push(SPOT.with_y(y).extend(DROP));
        ink.push(SPOT.with_y(y + s * 0.8).extend(DROP * 0.8));
        ink.push(SPOT.with_y(y + s * 1.6).extend(DROP * 0.55));
    } else if t < TURNED {
        let ts = t - SPLAT;
        // the pool: the drop sinking into the paper, a dome that spreads and drains away
        let gone = ease::smooth(clock.progress(SPLAT + 0.15, TURNED));
        ink.push(Vec4::new(SPOT.x, -0.12, SPOT.z, (DROP + 0.2 * ease::out_cubic(ts / 0.3)) * (1.0 - gone)));
        // the droplets fly where their leading blocks do, growing at once and draining as the
        // blocks grow in their place
        let grow = ease::smooth(ts / 0.08);
        let drain = ease::smooth(clock.progress(SPLAT + 0.05, TURNED));
        let out = ease::out_cubic(burst(&clock));
        for hang in &scene.hangs {
            ink.push(SPOT.lerp(*hang, out).extend(DROPLET * grow * (1.0 - drain)));
        }
    }
    let mut red: Vec<Vec4> = vec![];
    if (LAST..GROW).contains(&t) {
        let c = scene.dot_centre;
        if t < LAND {
            let f = clock.progress(LAST, LAND);
            let y = c.y + LAST_FROM * (1.0 - ease::in_cubic(f));
            let stretch = 0.25 * f * f;
            red.push(c.with_y(y).extend(LAST_R));
            red.push(c.with_y(y + stretch * 0.8).extend(LAST_R * 0.8));
        } else {
            // it lands: the ball sinks and widens into the four cells' places, then drains as
            // the blocks grow
            let squash = ease::out_cubic(clock.progress(LAND, LAND + 0.12));
            let drain = ease::smooth(clock.progress(LAND + 0.1, GROW));
            let r = LAST_R * (1.0 - drain);
            red.push(c.with_y(c.y - 0.04 * squash).extend(LAST_R * (1.0 + 0.1 * squash) * (1.0 - drain)));
            for cell in &scene.dot_cells {
                let at = c.lerp(*cell, squash);
                red.push(at.with_y(at.y - 0.06 * squash).extend(r * (0.5 + 0.45 * squash)));
            }
        }
    }
    for (handle, proxy, balls) in [(&scene.ink, scene.ink_proxy, &ink), (&scene.red, scene.red_proxy, &red)] {
        let aabb = materials.get_mut(handle).and_then(|mut m| m.set_balls(balls, SMOOTH, t));
        if let Ok((mut tr, mut vis)) = proxies.get_mut(proxy) {
            liquid::fit_proxy(&mut tr, &mut vis, aabb);
        }
    }
}
