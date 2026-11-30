//! Candidate 7, "Big bang" (docs/design/studio-intro.md): the owner's idea. Black; then one point
//! of light flares (`firework`) and the universe bursts out of it in glowing voxels, white-hot
//! (PAPER, emissive) at first and cooling through VERMILION to STEEL as they fly. The expansion
//! slows and the matter clumps into a few small spiral galaxies in the dark, whose cores stay
//! white-hot and whose arms cool to grey-blue at the rims. Then the galaxies are drawn in and
//! their blocks stream, one by one, into the logo's wordmark over a faint field of leftover stars.
//!
//! The singularity: a dim VERMILION ember is left at the flash point from 0.8 s, glowing through
//! the expansion and the galaxies. From 3.8 s it travels (a slight arc) to the logo's red dot,
//! growing into the 2 × 2 dot as it lands at 4.2 s, with a `knock`. The whole logo (word and
//! dot) is centred on x = 0 and holds still to 5.0 s.
//!
//! Timeline: 0 to 0.4 s black; 0.4 s the flash; 0.8 s the ember appears; 0.4 to 1.6 s the
//! expansion; 1.6 to 2.2 s the galaxies form (their arms show), 2.2 to 2.8 s they turn; 2.8 to
//! 3.8 s the word's blocks fly in (staggered left to right) while the rest fade to stars; 3.8 to
//! 4.2 s the ember becomes the dot; 4.2 to 5.0 s the logo holds, the camera still.
//!
//! The light-on-dark inversion needs HDR and bloom for the glow (as `vox-client`'s own camera
//! does). Every block's pose is a pure function of the clock, and every random choice comes from
//! one seeded generator at Startup, so a recording repeats.
//!
//! Behind it all, a nebula (`intro_fx/nebula.rs`): dim cool gas on a big sphere, black between its
//! clouds, lit by the flash as it bursts and brightening through the expansion, then settling to a
//! dark backdrop so the glowing logo reads against near-black. It is tuned (not clamped) to stay
//! dimmer than the galaxies' cores.
//!
//! `cargo run --release -p vox-client --example intro_big_bang`

use std::f32::consts::{PI, TAU};

use bevy::{camera::Hdr, post_process::bloom::Bloom, prelude::*};
use vox_client::intro::{self, BLOCK, Cues, IntroClock, IntroSeed, Kit, STUDIO, colours, ease};

#[path = "intro_fx/nebula.rs"]
mod nebula;
use nebula::{NebulaMaterial, NebulaPlugin};

/// A block's material handle component.
type Paint = MeshMaterial3d<StandardMaterial>;

/// The flash: a point of light at the origin, seconds.
const FLASH: f32 = 0.4;
/// The expansion ends and the galaxies start to form, seconds.
const BURST: f32 = 1.6;
/// The galaxies are formed; the word's blocks start to leave them, seconds.
const GALAXIES: f32 = 2.8;
/// Every word block has landed and every leftover star has settled by this, seconds.
const WORD_END: f32 = 3.8;
/// The intro's length: the logo holds for its last 0.8 s, after the ember lands.
const SECONDS: f32 = 5.0;
/// Blocks in the whole burst: the word's cells and the leftover stars.
const BLOCKS: usize = 1200;
/// Small spiral galaxies the matter clumps into.
const GALAXY_COUNT: usize = 4;
/// Where the galaxy centres sit in the XY plane (they face the camera), metres: spread across the
/// word's width and staggered in height so they do not line up. Each is jittered a little.
const GALAXY_CENTRES: [Vec2; GALAXY_COUNT] = [Vec2::new(-6.0, 1.6), Vec2::new(-2.0, -1.8), Vec2::new(2.0, 1.4), Vec2::new(6.0, -1.6)];
/// When the blocks have joined their spiral arms, seconds: the arms are readable from here, and
/// they keep turning until GALAXIES.
const GALAXY_FORM: f32 = 2.2;
/// A galaxy's outer radius, metres (about 3.4 m across).
const GALAXY_RADIUS: f32 = 1.7;
/// How long one word block takes to fly from its galaxy to its cell, seconds.
const WORD_FLIGHT: f32 = 0.4;
/// The word's blocks start over this many seconds, left to right, so the word writes itself. The
/// last one lands by about 3.8 s (GALAXIES + this + its jitter + WORD_FLIGHT).
const WORD_STAGGER: f32 = 0.55;
/// How high a word block's flight arcs, metres.
const WORD_LIFT: f32 = 0.5;
/// How long the camera takes to push in, seconds; it is still after this.
const PUSH: f32 = 4.2;
/// How large the flash's point is at its brightest, in blocks.
const FLASH_SIZE: f32 = 3.0;
/// The ember appears where the flash was, as the flash fades, seconds.
const EMBER_ON: f32 = 0.8;
/// The ember leaves the flash point for the dot's place, seconds, and lands at EMBER_LAND.
const EMBER_FLY: f32 = 3.8;
const EMBER_LAND: f32 = 4.2;
/// The ember's size while it waits (in blocks), and the dot's: 2 blocks across.
const EMBER_SCALE: f32 = 0.5;
const DOT_SCALE: f32 = intro::DOT as f32;
/// How high the ember's flight arcs, metres.
const EMBER_ARC: f32 = 0.4;
/// The ember's glow: dim while it waits at the flash point, as the word's glow once it flies.
const EMBER_DIM: f32 = 1.0;
/// How much a leftover star shrinks to, relative to a block: small and dim, so the word stands
/// clearly in front of the field.
const STAR_SCALE: f32 = 0.25;
/// Where the leftover stars rest: a box behind the word (the word is at z = 0), metres.
const STAR_MIN: Vec3 = Vec3::new(-20.0, -9.0, -26.0);
const STAR_MAX: Vec3 = Vec3::new(20.0, 9.0, -6.0);
/// The camera's start: 24 m back and a little above, looking at the origin, so the burst fills
/// the frame rather than sitting small in the middle of it.
const FAR_EYE: Vec3 = Vec3::new(0.0, 3.0, 24.0);
/// The word's middle, metres: where the camera ends up looking.
const WORD_HEIGHT: f32 = 0.9;
const WORD_Z: f32 = BLOCK * 0.5;
/// The spin of a galaxy's arms, radians a second (inner blocks turn faster than outer ones).
const SPIN: f32 = 1.5;
/// The glow ramps: this many steps each, one shared material per step. The expansion ramp runs
/// white-hot, VERMILION, STEEL; the galaxy ramp runs white-hot to grey-blue only.
const STEPS: usize = 8;
/// Palette slots: the expansion ramp (0), the galaxy ramp, then the word, the flash and the
/// ember's dim and glowing materials.
const GALAXY_BASE: usize = STEPS;
const WORD_SLOT: usize = 2 * STEPS;
const FLASH_SLOT: usize = WORD_SLOT + 1;
const EMBER_DIM_SLOT: usize = WORD_SLOT + 2;
const EMBER_GLOW_SLOT: usize = WORD_SLOT + 3;
/// Emissive strength of the word (soft, so bloom does not merge its letters), of the flash, and
/// of the ember once it flies (about the word's).
const WORD_GLOW: f32 = 1.8;
const FLASH_GLOW: f32 = 16.0;
const EMBER_GLOW: f32 = WORD_GLOW;
/// The nebula's colours: a cool steel-blue gas with warm vermilion patches (the second tint is
/// 0.35 times VERMILION, so the warm patches stay faint and the gas reads mostly cool), and its
/// density (a wispy cloud, not a haze).
const GAS_COOL: Color = Color::srgb(0.36, 0.42, 0.52);
const GAS_WARM: Color = Color::srgb(0.307, 0.094, 0.061);
const GAS_DENSITY: f32 = 1.4;
/// The nebula's brightness: 0 until the flash, rising to PEAK by BURST, held through the galaxies,
/// then falling to SETTLED by SETTLE_END, so the logo and the red dot read against near-black.
const GAS_PEAK: f32 = 0.25;
const GAS_SETTLED: f32 = 0.10;
const SETTLE_END: f32 = 4.0;
/// The flash's light on the gas: it starts at FLASH_GAIN times the spike and decays by exp(-4 s).
/// Judged from the frames: the demo's spike of 6 washed out a third of the frame.
const FLASH_GAIN: f32 = 1.5;
const FLASH_DECAY: f32 = 4.0;

fn main() {
    intro::run(intro::Intro { name: "big-bang", seconds: SECONDS, background: Color::srgb(0.0, 0.0, 0.0), build });
}

fn build(app: &mut App) {
    app.add_plugins(NebulaPlugin)
        .add_systems(Startup, (setup, spawn_backdrop))
        .add_systems(Update, (move_blocks, move_flash, move_ember, move_camera, animate_backdrop));
}

/// The nebula's handle, kept so the clock can light and dim it each frame.
#[derive(Resource)]
struct Backdrop(Handle<NebulaMaterial>);

/// Spawns the gas sphere behind the burst (its radius holds the camera, which starts 24 m back).
fn spawn_backdrop(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut nebulas: ResMut<Assets<NebulaMaterial>>) {
    let mut gas = NebulaMaterial::new(GAS_COOL, GAS_WARM, 0.37);
    gas.params.z = GAS_DENSITY;
    let handle = nebula::spawn_nebula(&mut commands, &mut meshes, &mut nebulas, gas);
    commands.insert_resource(Backdrop(handle));
}

/// The gas's overall brightness at `t`: 0 before the flash, rising to GAS_PEAK by BURST, held
/// through the galaxies, then settling to GAS_SETTLED by SETTLE_END.
fn backdrop_brightness(t: f32) -> f32 {
    if t < FLASH {
        0.0
    } else if t < BURST {
        GAS_PEAK * ease::smooth(frac(t, FLASH, BURST))
    } else if t < GALAXIES {
        GAS_PEAK
    } else {
        GAS_PEAK + (GAS_SETTLED - GAS_PEAK) * ease::smooth(frac(t, GALAXIES, SETTLE_END))
    }
}

/// Animates the gas: its brightness, and the flash's light, a spike at FLASH that decays.
fn animate_backdrop(clock: Res<IntroClock>, backdrop: Res<Backdrop>, mut nebulas: ResMut<Assets<NebulaMaterial>>) {
    let t = clock.t;
    let spike = if t < FLASH { 0.0 } else { (-(t - FLASH) * FLASH_DECAY).exp() };
    if let Some(mut gas) = nebulas.get_mut(&backdrop.0) {
        gas.params.y = backdrop_brightness(t);
        gas.flash.w = spike * FLASH_GAIN;
    }
}

/// Seconds of `t` through `from..to`, 0 to 1 (clamped).
fn frac(t: f32, from: f32, to: f32) -> f32 {
    ((t - from) / (to - from)).clamp(0.0, 1.0)
}

/// Linear mix of two colours.
fn mix(a: Color, b: Color, x: f32) -> Color {
    let (a, b) = (a.to_linear(), b.to_linear());
    Color::linear_rgb(a.red + (b.red - a.red) * x, a.green + (b.green - a.green) * x, a.blue + (b.blue - a.blue) * x)
}

/// The expansion's colour and emissive strength at heat `h`: 0 white-hot PAPER, through VERMILION,
/// to 1 cool STEEL. The strength falls as it cools, so a cool block is dim and a hot one blooms.
fn glow(h: f32) -> (Color, f32) {
    let h = h.clamp(0.0, 1.0);
    let colour = if h < 0.5 { mix(colours::PAPER, colours::VERMILION, h * 2.0) } else { mix(colours::VERMILION, colours::STEEL, (h - 0.5) * 2.0) };
    (colour, 6.0 - 5.7 * h)
}

/// A galaxy block's colour and emissive strength at heat `h`: a white-hot PAPER core cooling to
/// grey-blue STEEL at the rims. No VERMILION here, so the arms do not read pink.
fn galaxy_glow(h: f32) -> (Color, f32) {
    let h = h.clamp(0.0, 1.0);
    (mix(colours::PAPER, colours::STEEL, h), 6.0 - 4.8 * h)
}

/// A matte material that glows with `colour` at `strength`.
fn lit(colour: Color, strength: f32) -> StandardMaterial {
    let c = colour.to_linear();
    StandardMaterial {
        base_color: colour,
        emissive: LinearRgba::new(c.red * strength, c.green * strength, c.blue * strength, 1.0),
        perceptual_roughness: 0.9,
        ..default()
    }
}

/// The ramp step for heat `h` (0 to 1): the nearest step.
fn shade(h: f32) -> usize {
    (h.clamp(0.0, 1.0) * (STEPS - 1) as f32).round() as usize
}

/// The palette slot for a block at heat `h` at time `t`: the expansion's ramp until the galaxies
/// form, the galaxy ramp after.
fn slot_at(t: f32, h: f32) -> usize {
    if t < BURST { shade(h) } else { GALAXY_BASE + shade(h) }
}

/// The centre of logo cell `c` (x right, y up), metres, with the whole logo centred on x = 0.
/// `logo` is `intro::logo_size`, so the dot is part of the centring.
fn logo_cell(c: Vec2, logo: IVec2) -> Vec3 {
    Vec3::new((c.x + 0.5 - logo.x as f32 * 0.5) * BLOCK, (c.y + 0.5) * BLOCK, WORD_Z)
}

/// The shared materials, made once: the two ramps, then the word, the flash and the ember.
#[derive(Resource)]
struct Palette(Vec<Handle<StandardMaterial>>);

/// The camera's end and the logo's dot, metres: where the camera stops and looks at the word, and
/// where the ember lands.
#[derive(Resource)]
struct Framing {
    eye: Vec3,
    dot: Vec3,
}

/// One block's word cell and when it leaves its galaxy for it.
struct Word {
    cell: Vec3,
    start: f32,
}

/// One block of the burst, and its path. Everything it does is a function of these and the clock.
#[derive(Component)]
struct Mote {
    /// where the flash throws it, metres from the origin
    thrown: Vec3,
    /// seconds after the flash before it leaves (so the burst is not one sheet)
    delay: f32,
    /// the centre of the galaxy it clumps into, metres
    galaxy: Vec3,
    /// where its arm starts around the galaxy, radians
    arm: f32,
    /// how far from the galaxy's centre it orbits, metres
    radius: f32,
    /// its heat once in the galaxy, 0 white-hot to 1 cool: the core is PAPER, the rims STEEL
    heat: f32,
    /// a little height off the galaxy's plane, so the disk has depth
    depth: f32,
    /// where it rests once the word is written (a leftover star), metres
    star: Vec3,
    /// its cell in the word, if it becomes part of the word
    word: Option<Word>,
}

impl Mote {
    /// Where the galaxy puts it at time `t`: on its arm, turning, the inner blocks faster.
    /// The arms wind with radius, so the galaxy reads as a spiral from the camera.
    fn spiral(&self, t: f32) -> Vec3 {
        let turn = (t - BURST).max(0.0) * SPIN / (0.5 + self.radius);
        let a = self.arm + self.radius * 4.0 + turn;
        self.galaxy + Vec3::new(a.cos() * self.radius, a.sin() * self.radius, self.depth)
    }

    /// The block's position (metres), its scale (1 is a block) and its palette slot at `t`.
    fn pose(&self, t: f32) -> (Vec3, f32, usize) {
        let start = FLASH + self.delay;
        if t < start {
            return (Vec3::ZERO, 0.0, 0);
        }
        // out of the flash fast, slowing as it goes (out_cubic), then pulled into its galaxy
        let thrown = self.thrown * ease::out_cubic(frac(t, start, BURST));
        let base = thrown.lerp(self.spiral(t), ease::in_out_cubic(frac(t, BURST, GALAXY_FORM)));
        // it grows out of the flash rather than popping in
        let grow = ease::out_cubic(frac(t, start, start + 0.12));
        // heat: white-hot as it leaves the flash, cooling through the expansion, then settling to
        // its galaxy heat as it joins the arms (a hot PAPER core, the arms cooling outward)
        let h_gal = if t < BURST { 0.85 * frac(t, start, BURST) } else { 0.85 + (self.heat - 0.85) * frac(t, BURST, GALAXY_FORM) };
        match &self.word {
            Some(w) => {
                if t < w.start {
                    return (base, grow, slot_at(t, h_gal));
                }
                // leaves its galaxy along an arc into its cell, cooling to PAPER as it lands
                let fly = ease::in_out_cubic(frac(t, w.start, w.start + WORD_FLIGHT));
                let pos = self.spiral(w.start).lerp(w.cell, fly) + Vec3::Y * WORD_LIFT * (PI * fly).sin();
                if fly >= 1.0 {
                    (pos, 1.0, WORD_SLOT)
                } else {
                    (pos, 1.0, slot_at(t, h_gal * (1.0 - fly)))
                }
            }
            None => {
                // fades back into the dark as a small, cool star behind the word
                let e = ease::in_out_cubic(frac(t, GALAXIES, WORD_END));
                let h = h_gal + (1.0 - h_gal) * e;
                (base.lerp(self.star, e), grow * (1.0 - (1.0 - STAR_SCALE) * e), slot_at(t, h))
            }
        }
    }
}

/// The flash: a point of light at the origin that grows and fades.
#[derive(Component)]
struct Flash;

/// The singularity: one ember left at the flash point, which flies to the logo's dot.
#[derive(Component)]
struct Ember;

/// The ember's position (metres), scale (1 is a block) and palette slot at `t`. It waits at the
/// flash point, dim, then arcs to the dot and grows into it as it lands.
fn ember_pose(t: f32, dot: Vec3) -> (Vec3, Vec3, usize) {
    if t < EMBER_FLY {
        // it appears as the flash fades
        let on = ease::out_cubic(frac(t, EMBER_ON, EMBER_ON + 0.2));
        return (Vec3::ZERO, ember_size(EMBER_SCALE * on), EMBER_DIM_SLOT);
    }
    let f = frac(t, EMBER_FLY, EMBER_LAND);
    let pos = Vec3::ZERO.lerp(dot, ease::in_out_cubic(f)) + Vec3::Y * EMBER_ARC * (PI * f).sin();
    // it grows into the full dot as it arrives
    let scale = EMBER_SCALE + (DOT_SCALE - EMBER_SCALE) * ease::in_cubic(f);
    (pos, ember_size(scale), EMBER_GLOW_SLOT)
}

/// The ember's size (metres scale) from its width: as deep as a letter's block at the end, so the
/// dot sits flush with the wordmark and shows no side face from the camera's side.
fn ember_size(s: f32) -> Vec3 {
    Vec3::new(s, s, s * 0.5)
}

fn setup(
    mut commands: Commands,
    kit: Res<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut cues: ResMut<Cues>,
    seed: Res<IntroSeed>,
) {
    // every random choice comes from this one generator, in a fixed order, so a recording repeats
    let mut rng = intro::Rng::new(seed.0);

    // the logo is the word and its dot, centred on x = 0; the camera is framed on its whole width
    let size = intro::wordmark_size(STUDIO);
    let logo = intro::logo_size(STUDIO);
    let back = intro::distance_to_fit(logo.x as f32 * BLOCK);
    let dot_cells = intro::logo_dot(STUDIO);
    let dot = dot_cells.iter().map(|c| logo_cell(c.as_vec2(), logo)).sum::<Vec3>() / dot_cells.len() as f32;
    commands.insert_resource(Framing { eye: Vec3::new(0.0, WORD_HEIGHT, WORD_Z + back), dot });
    commands.spawn((Camera3d::default(), Hdr, Bloom::NATURAL, Transform::from_translation(FAR_EYE).looking_at(Vec3::ZERO, Vec3::Y)));
    // no lights: the blocks glow by their own emission; a little ambient keeps the unlit shapes faintly there
    commands.insert_resource(GlobalAmbientLight { brightness: 60.0, ..default() });

    // the shared materials, made once here: the two ramps, then the word, the flash and the ember
    let mut palette: Vec<Handle<StandardMaterial>> = (0..STEPS)
        .map(|i| {
            let (colour, strength) = glow(i as f32 / (STEPS - 1) as f32);
            materials.add(lit(colour, strength))
        })
        .collect();
    palette.extend((0..STEPS).map(|i| {
        let (colour, strength) = galaxy_glow(i as f32 / (STEPS - 1) as f32);
        materials.add(lit(colour, strength))
    }));
    palette.push(materials.add(lit(colours::PAPER, WORD_GLOW)));
    palette.push(materials.add(lit(colours::PAPER, FLASH_GLOW)));
    palette.push(materials.add(lit(colours::VERMILION, EMBER_DIM)));
    palette.push(materials.add(lit(colours::VERMILION, EMBER_GLOW)));

    commands.spawn((Flash, Mesh3d(kit.cube.clone()), MeshMaterial3d(palette[FLASH_SLOT].clone()), Transform::from_scale(Vec3::ZERO)));
    commands.spawn((Ember, Mesh3d(kit.cube.clone()), MeshMaterial3d(palette[EMBER_DIM_SLOT].clone()), Transform::from_scale(Vec3::ZERO)));

    // the galaxies' centres: across the word's width, in the XY plane so their spirals face the camera
    let galaxies: Vec<Vec3> = GALAXY_CENTRES
        .iter()
        .map(|c| Vec3::new(c.x + rng.range(-0.3, 0.3), c.y + rng.range(-0.3, 0.3), rng.range(-0.3, 0.3)))
        .collect();

    let words = intro::wordmark(STUDIO);
    let max_x = (size.x - 1).max(1) as f32;
    for i in 0..BLOCKS.max(words.len()) {
        // a seeded direction on the sphere, and how far the flash throws the block
        let z = rng.range(-1.0, 1.0);
        let phi = rng.range(0.0, TAU);
        let r = (1.0 - z * z).sqrt();
        // flattened toward the XY plane (z is scaled down), so the burst spreads out facing the camera
        // and reaches the frame's edges; 6 to 14 m out
        let thrown = Vec3::new(r * phi.cos(), r * phi.sin(), z * 0.4).normalize() * rng.range(6.0, 14.0);
        let delay = rng.range(0.0, 0.06);

        // the galaxy it falls in is the nearest one, so no block flies far to reach it
        let galaxy = galaxies
            .iter()
            .min_by(|a, b| a.distance_squared(thrown).total_cmp(&b.distance_squared(thrown)))
            .copied()
            .unwrap_or(Vec3::ZERO);
        let arm = if rng.unit() < 0.5 { 0.0 } else { PI } + rng.range(-0.3, 0.3);
        let radius = 0.2 + (GALAXY_RADIUS - 0.2) * rng.unit().sqrt();
        // the core (small radius) stays white-hot PAPER; the arms cool outward to STEEL at the rims
        let heat = 0.05 + 0.95 * (radius / GALAXY_RADIUS);
        let depth = rng.range(-0.06, 0.06);
        let star = Vec3::new(rng.range(STAR_MIN.x, STAR_MAX.x), rng.range(STAR_MIN.y, STAR_MAX.y), rng.range(STAR_MIN.z, STAR_MAX.z));

        // the first blocks are the word's cells, in the word's order; the rest are stars
        let word = words.get(i).map(|c| Word { cell: logo_cell(c.as_vec2(), logo), start: GALAXIES + WORD_STAGGER * (c.x as f32 / max_x) + rng.range(0.0, 0.03) });

        let mote = Mote { thrown, delay, galaxy, arm, radius, heat, depth, star, word };
        commands.spawn((
            mote,
            Mesh3d(kit.cube.clone()),
            MeshMaterial3d(palette[shade(0.0)].clone()),
            Transform::from_scale(Vec3::ZERO),
        ));
    }

    commands.insert_resource(Palette(palette));
    // the flash, a point of firework light; then the ember's knock as it lands as the logo's full stop
    cues.at(FLASH, "sounds/firework.wav");
    cues.at_volume(EMBER_LAND, "sounds/knock.wav", 0.5);
}

fn move_blocks(clock: Res<IntroClock>, palette: Res<Palette>, mut motes: Query<(&Mote, &mut Transform, &mut Paint)>) {
    let t = clock.t;
    for (mote, mut tr, mut mat) in &mut motes {
        let (pos, scale, slot) = mote.pose(t);
        tr.translation = pos;
        tr.scale = Vec3::splat(scale);
        mat.0 = palette.0[slot].clone();
    }
}

/// The flash grows to a bright point in its first tenth of a second, then fades away by 0.8 s.
fn move_flash(clock: Res<IntroClock>, palette: Res<Palette>, flash: Single<(&mut Transform, &mut Paint), With<Flash>>) {
    let t = clock.t;
    let grow = ease::out_cubic(frac(t, FLASH, FLASH + 0.1));
    let fade = 1.0 - frac(t, FLASH + 0.1, FLASH + 0.4);
    let (mut tr, mut mat) = flash.into_inner();
    tr.translation = Vec3::ZERO;
    tr.scale = Vec3::splat(FLASH_SIZE * grow * fade);
    mat.0 = palette.0[FLASH_SLOT].clone();
}

/// The ember: waits at the flash point, then flies to the dot and grows into it.
fn move_ember(clock: Res<IntroClock>, palette: Res<Palette>, framing: Res<Framing>, ember: Single<(&mut Transform, &mut Paint), With<Ember>>) {
    let (pos, scale, slot) = ember_pose(clock.t, framing.dot);
    let (mut tr, mut mat) = ember.into_inner();
    tr.translation = pos;
    tr.scale = scale;
    mat.0 = palette.0[slot].clone();
}

/// The camera starts far back, pushes in slowly and stops still on the word.
fn move_camera(clock: Res<IntroClock>, framing: Res<Framing>, mut camera: Query<&mut Transform, With<Camera3d>>) {
    let e = ease::smooth(clock.progress(0.0, PUSH));
    let eye = FAR_EYE.lerp(framing.eye, e);
    let aim = Vec3::ZERO.lerp(Vec3::new(0.0, WORD_HEIGHT, WORD_Z), e);
    for mut cam in &mut camera {
        *cam = Transform::from_translation(eye).looking_at(aim, Vec3::Y);
    }
}
