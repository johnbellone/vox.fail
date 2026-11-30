//! Shader demo, "Liquid ink" (docs/design/studio-intro.md): a drop of ink falls onto paper
//! (0 to 0.8 s), hits (`splat`) and splashes as liquid: a crown and up to 31 seeded droplets,
//! merging and parting as metaballs and slowing as they go; from 2.0 to 2.6 s each blob shrinks
//! while an INK block grows in its place, so the liquid becomes voxels; then it holds to 3.5 s.
//! The look is `assets/shaders/intro_liquid.wesl`, the material `intro_fx/liquid.rs`.
//!
//! `cargo run --release -p vox-client --example intro_fx_liquid`

use std::collections::HashSet;
use std::f32::consts::TAU;

use bevy::prelude::*;
use vox_client::intro::{self, BLOCK, Cues, IntroClock, IntroSeed, Kit, Rng, cell_centre, colours, ease};

#[path = "intro_fx/liquid.rs"]
mod liquid;
use liquid::{LiquidMaterial, LiquidPlugin};

/// When the drop lands, seconds.
const SPLAT: f32 = 0.8;
/// When the liquid starts to turn into voxels, seconds.
const TURN: f32 = 2.0;
/// How long one blob takes to turn, seconds.
const TURNING: f32 = 0.35;
/// The latest a blob starts to turn after `TURN` (they are staggered), seconds.
const STAGGER: f32 = 0.25;
const SECONDS: f32 = 3.5;
/// The metaballs' blend, metres.
const SMOOTH: f32 = 0.14;
/// The falling drop's radius and where it starts, metres.
const DROP: f32 = 0.22;
const FALL_FROM: f32 = 2.4;
/// The splash slows by drag (per second) and gravity (m/s²).
const DRAG: f32 = 2.2;
const GRAVITY: f32 = 7.0;
/// Balls in the splash besides the pool: the most the shader takes, less the pool and the two
/// trailing balls of the falling drop.
const PARTS: usize = 29;
/// How many of those make the crown (an even ring); the rest are scattered droplets.
const CROWN: usize = 12;

fn main() {
    intro::run(intro::Intro { name: "fx-liquid", seconds: SECONDS, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_plugins(LiquidPlugin).add_systems(Startup, setup).add_systems(Update, animate);
}

/// One ball thrown by the splash.
struct Part {
    dir: Vec2,
    /// where it starts, from the middle, metres
    start: f32,
    speed: f32,
    up: f32,
    radius: f32,
    /// its turn into a voxel starts this long after `TURN`
    stagger: f32,
    cell: IVec3,
}

#[derive(Resource)]
struct Scene {
    parts: Vec<Part>,
    liquid: Handle<LiquidMaterial>,
    proxy: Entity,
}

/// An ink block that grows where a blob was.
#[derive(Component)]
struct Voxel {
    /// when it turns, after `TURN`, seconds
    stagger: f32,
}

fn setup(
    mut commands: Commands,
    mut kit: ResMut<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut liquids: ResMut<Assets<LiquidMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cues: ResMut<Cues>,
    seed: Res<IntroSeed>,
) {
    commands.spawn((Camera3d::default(), Transform::from_xyz(1.2, 1.9, 2.7).looking_at(Vec3::new(0.0, 0.3, 0.0), Vec3::Y)));
    let light = Transform::from_xyz(-3.0, 6.0, 3.5).looking_at(Vec3::ZERO, Vec3::Y);
    commands.spawn((DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() }, light));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the paper: its top is at y = 0
    commands.spawn((
        Mesh3d(kit.cube.clone()),
        MeshMaterial3d(kit.material(&mut materials, colours::PAPER)),
        Transform::from_xyz(0.0, -BLOCK * 0.5, 0.0).with_scale(Vec3::new(200.0, 1.0, 200.0)),
    ));

    let (proxy, handle) = liquid::spawn_proxy(&mut commands, &mut meshes, &mut liquids, LiquidMaterial::new(-light.forward().as_vec3()));

    // the splash: a ring, then scattered droplets
    let mut rng = Rng::new(seed.0);
    let mut parts = vec![];
    let mut taken: HashSet<IVec3> = (-1..=1).flat_map(|x| (-1..=1).map(move |z| IVec3::new(x, 0, z))).collect();
    let phase = rng.range(0.0, TAU);
    for i in 0..PARTS {
        let crown = i < CROWN;
        let a = if crown { phase + TAU * i as f32 / CROWN as f32 + rng.range(-0.12, 0.12) } else { rng.range(0.0, TAU) };
        let (speed, up, radius, start) = if crown {
            (rng.range(1.3, 1.6), rng.range(2.3, 2.9), rng.range(0.065, 0.085), 0.18)
        } else {
            (rng.range(0.8, 2.4), rng.range(1.2, 3.4), rng.range(0.035, 0.075), rng.range(0.05, 0.2))
        };
        let mut part = Part { dir: Vec2::from_angle(a), start, speed, up, radius, stagger: rng.range(0.0, STAGGER), cell: IVec3::ZERO };
        // the cell it lands in; the next one over if that one is taken
        let land = position(&part, 1.2);
        let mut cell = IVec3::new((land.x / BLOCK).floor() as i32, 0, (land.z / BLOCK).floor() as i32);
        while !taken.insert(cell) {
            cell.x += 1;
        }
        part.cell = cell;
        parts.push(part);
    }
    // the voxels: one per blob and nine for the pool
    for p in &parts {
        let (mesh, material, transform) = kit.block(&mut materials, colours::INK, cell_centre(p.cell));
        commands.spawn((mesh, material, transform.with_scale(Vec3::ZERO), Voxel { stagger: p.stagger }));
    }
    for x in -1..=1 {
        for z in -1..=1 {
            let c = IVec3::new(x, 0, z);
            let stagger = STAGGER * 0.3 * (x.abs() + z.abs()) as f32;
            let (mesh, material, transform) = kit.block(&mut materials, colours::INK, cell_centre(c));
            commands.spawn((mesh, material, transform.with_scale(Vec3::ZERO), Voxel { stagger }));
        }
    }
    commands.insert_resource(Scene { parts, liquid: handle, proxy });
    cues.at(SPLAT, "sounds/splat.wav");
}

/// Where a part is `ts` seconds after the hit, metres: thrown out and up, slowed by drag,
/// pulled down, and lying on the paper (half sunk in it) once it lands.
fn position(p: &Part, ts: f32) -> Vec3 {
    let e = 1.0 - (-DRAG * ts).exp();
    let h = p.start + p.speed * e / DRAG;
    let y = 0.1 + (p.up + GRAVITY / DRAG) * e / DRAG - GRAVITY / DRAG * ts;
    Vec3::new(p.dir.x * h, y.max(-0.3 * p.radius), p.dir.y * h)
}

fn animate(clock: Res<IntroClock>, scene: Res<Scene>, mut liquids: ResMut<Assets<LiquidMaterial>>, mut proxies: Query<(&mut Transform, &mut Visibility), With<MeshMaterial3d<LiquidMaterial>>>, mut voxels: Query<(&Voxel, &mut Transform), Without<MeshMaterial3d<LiquidMaterial>>>) {
    let t = clock.t;
    let mut balls: Vec<Vec4> = vec![];
    // the voxels' growth, by their turn
    let turn = |stagger: f32| ease::smooth(clock.progress(TURN + stagger, TURN + stagger + TURNING));

    if t < SPLAT {
        // one drop, stretched by two smaller balls trailing above it as it speeds up
        let u = t / SPLAT;
        let y = DROP + (FALL_FROM - DROP) * (1.0 - u * u);
        let s = 0.22 * u * u;
        balls.push(Vec4::new(0.0, y, 0.0, DROP));
        balls.push(Vec4::new(0.0, y + s * 0.8, 0.0, DROP * 0.82));
        balls.push(Vec4::new(0.0, y + s * 1.6, 0.0, DROP * 0.6));
    } else {
        let ts = t - SPLAT;
        // the pool: a ball sinking into the paper, so it shows as a flat dome that spreads
        let pool = turn(0.0);
        let r = (DROP + (0.44 - DROP) * ease::out_cubic(ts / 0.5)) * (1.0 - pool);
        let y = DROP + (-0.16 - DROP) * ease::smooth(ts / 0.25);
        balls.push(Vec4::new(0.0, y, 0.0, r));
        // the falling drop's tail sinks into the pool
        let tail = 1.0 - ease::smooth(ts / 0.12);
        balls.push(Vec4::new(0.0, y + 0.1 * tail, 0.0, DROP * 0.8 * tail));
        for p in &scene.parts {
            let grow = ease::smooth(ts / 0.1);
            let gone = turn(p.stagger);
            let mut c = position(p, ts);
            // as it turns, it settles into the middle of its cell
            c = c.lerp(cell_centre(p.cell), gone);
            balls.push(c.extend(p.radius * grow * (1.0 - gone)));
        }
    }

    if let Some(mut m) = liquids.get_mut(&scene.liquid) {
        let aabb = m.set_balls(&balls, SMOOTH, t);
        if let Ok((mut tr, mut vis)) = proxies.get_mut(scene.proxy) {
            liquid::fit_proxy(&mut tr, &mut vis, aabb);
        }
    }

    for (v, mut tr) in &mut voxels {
        tr.scale = Vec3::splat(ease::out_cubic(turn(v.stagger)));
    }
}
