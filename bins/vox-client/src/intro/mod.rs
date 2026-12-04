//! The studio intro (docs/design/studio-intro.md): the short "Machine Ink" intro the desktop game
//! plays at its start, and the lab its candidates were made in. It is drawn live in the engine,
//! not played from a video file: Bevy has no video player, and a live intro is made of the game's
//! own blocks, stays sharp at any window size and can differ a little on every launch.
//!
//! The game plays [`ink_drop`] ([`play_in_game`], from `crate::app`): its camera draws over the
//! world's on a layer of its own ([`LAYER`]) while the world connects and loads beneath it, and
//! everything it made is removed when it ends or is skipped. The lab plays one candidate alone
//! ([`run`]): each is an example, `bins/vox-client/examples/intro_<name>.rs`, so one that fails to
//! build never stops the others; `tools/dev/intro_lab.sh` records each to a video for review. The
//! shader effects are in [`fx`].
//!
//! What the harness gives every candidate:
//! - **a clock** ([`IntroClock`]): seconds since the intro began. Interactively it follows real
//!   time; while recording it steps exactly 1/30 s a frame, so a recording is the same every
//!   time and drops no frames however slow the machine. It holds at 0 for the first moments
//!   while the GPU compiles its pipelines, so nothing pops in late.
//! - **recording** (`INTRO_CAPTURE=<dir>`): every frame to `<dir>/f00000.png`, the sound cues to
//!   `<dir>/cues.txt`, then it quits.
//! - **skipping**: any key, mouse button or gamepad button ends it (not while recording).
//! - **scope** ([`scoped`], [`IntroSystems`]): an intro tags what it spawns and puts its systems in
//!   the set, so in the game they draw on the intro's layer, stop when it ends, and leave nothing.
//! - **sound cues** ([`Cues`]): a sound at a moment. Real recordings only (the project's rule,
//!   no synthesised sound): the files in `assets/sounds/`.
//! - **a seed** ([`IntroSeed`], [`Rng`]): fixed while recording, the time otherwise.
//! - **blocks**: a quarter-metre cube with one material per colour ([`Kit`]), a merged mesh of
//!   coloured cells with hidden faces left out ([`cells_mesh`]), the "MACHINE INK" wordmark as
//!   cells of a 5 × 7 block font ([`wordmark`]), and the red dot that ends the logo
//!   ([`logo_dot`], [`logo_size`]).
//!
//! Units: the scene is in metres, like the game; a block is [`BLOCK`] (0.25 m) and cell
//! (x, y, z) spans `x * BLOCK .. (x + 1) * BLOCK` on each axis ([`cell_centre`]).

pub mod fx;
pub mod ink_drop;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use bevy::{
    asset::RenderAssetUsages,
    camera::{ClearColorConfig, visibility::RenderLayers},
    input::{
        InputSystems,
        mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll},
    },
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
    render::view::screenshot::{Screenshot, save_to_disk},
    window::{PresentMode, WindowResolution},
};

/// One block's edge, in metres.
pub const BLOCK: f32 = vox_core::BLOCK_M;
/// Frames a second while recording.
pub const FPS: f32 = 30.0;
/// The clock holds at 0 for at least this many frames and this long before it starts, for
/// assets to load and the GPU to compile its pipelines (which it does in the background: while
/// recording, frames are not held to the screen's rate, so frames alone pass too quickly).
const WARMUP: Warmup = Warmup { frames: 45, seconds: 2.5 };
/// In the game the wait is short: the paper colour shows meanwhile, and the game is starting
/// beneath it anyway.
const WARMUP_IN_GAME: Warmup = Warmup { frames: 3, seconds: 0.5 };
/// The render layer the intro draws on in the game: apart from the world's (0) and the portals'
/// scenes (1 and up, one per portal in view).
pub const LAYER: usize = 30;
/// The intro's camera draws after the world's (whose order is 0), over it.
const CAMERA_ORDER: isize = 100;
/// The window (and the recording) size.
pub const SIZE: (u32, u32) = (1280, 720);

/// The studio's colours. Every candidate draws from these, so the six read as one brand.
pub mod colours {
    use bevy::prelude::Color;
    /// Ink: a blue-black, the studio's main colour.
    pub const INK: Color = Color::srgb(0.055, 0.067, 0.086);
    /// Paper: a warm off-white.
    pub const PAPER: Color = Color::srgb(0.949, 0.937, 0.902);
    /// Steel: the machine's grey.
    pub const STEEL: Color = Color::srgb(0.46, 0.49, 0.53);
    /// Vermilion: the one accent, like a seal stamped in red.
    pub const VERMILION: Color = Color::srgb(0.878, 0.267, 0.173);
}

/// A candidate intro.
pub struct Intro {
    /// Short name, used in the window title (`ink-drop`).
    pub name: &'static str,
    /// How long it runs, in seconds; it ends (and a recording stops) after this.
    pub seconds: f32,
    /// The colour behind everything.
    pub background: Color,
    /// Adds the candidate's own systems and resources (its `Startup` builds the scene).
    pub build: fn(&mut App),
}

/// Marks everything an intro spawns: drawn on [`LAYER`], removed when the intro ends.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Scoped;

/// What to put on every entity an intro spawns (its camera and lights too).
pub fn scoped() -> (Scoped, RenderLayers) {
    (Scoped, RenderLayers::layer(LAYER))
}

/// An intro's systems: they run only while it plays.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct IntroSystems;

/// Present while an intro plays.
#[derive(Resource, Debug)]
pub struct Playing {
    /// the colour behind the intro, which its camera clears to in the game
    background: Color,
    /// in the game (removed at its end) rather than the lab (which quits)
    in_game: bool,
}

/// In the game: a key, click or button came while the intro played, so it ends (the press itself
/// went to the intro, not the game: see [`hold_input`]).
#[derive(Resource, Default, Debug)]
struct Skip(bool);

/// How long the clock holds at 0 before it starts.
#[derive(Resource, Clone, Copy, Debug)]
struct Warmup {
    frames: u32,
    seconds: f32,
}

/// Seconds since the intro began.
#[derive(Resource, Debug, Default)]
pub struct IntroClock {
    /// seconds since the start (0 during warm-up)
    pub t: f32,
    /// seconds since the last frame (0 during warm-up)
    pub dt: f32,
    /// the intro's length
    pub seconds: f32,
    /// false during warm-up
    pub started: bool,
    frames: u32,
}

impl IntroClock {
    /// How far through `from..to` the clock is, 0 to 1 (clamped).
    pub fn progress(&self, from: f32, to: f32) -> f32 {
        if to <= from {
            return if self.t >= to { 1.0 } else { 0.0 };
        }
        ((self.t - from) / (to - from)).clamp(0.0, 1.0)
    }
}

/// Easing curves, each from 0 at 0 to 1 at 1.
pub mod ease {
    pub fn smooth(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    }
    pub fn out_cubic(x: f32) -> f32 {
        let x = 1.0 - x.clamp(0.0, 1.0);
        1.0 - x * x * x
    }
    pub fn in_cubic(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        x * x * x
    }
    pub fn in_out_cubic(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x < 0.5 { 4.0 * x * x * x } else { 1.0 - (-2.0 * x + 2.0).powi(3) / 2.0 }
    }
    /// Overshoots a little before settling: for things that land.
    pub fn out_back(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        let (c1, c3) = (1.70158, 2.70158);
        1.0 + c3 * (x - 1.0).powi(3) + c1 * (x - 1.0).powi(2)
    }
    /// Bounces to rest, like something dropped.
    pub fn out_bounce(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        let (n, d) = (7.5625, 2.75);
        if x < 1.0 / d {
            n * x * x
        } else if x < 2.0 / d {
            let x = x - 1.5 / d;
            n * x * x + 0.75
        } else if x < 2.5 / d {
            let x = x - 2.25 / d;
            n * x * x + 0.9375
        } else {
            let x = x - 2.625 / d;
            n * x * x + 0.984375
        }
    }
}

/// A sound at a moment.
#[derive(Clone, Debug)]
pub struct Cue {
    pub at: f32,
    /// under assets/ (`sounds/splat.wav`)
    pub path: String,
    /// 1.0 is as recorded
    pub volume: f32,
    played: bool,
}

/// The sounds to play, by time. Add them in `Startup` (or any time before they are due).
#[derive(Resource, Default, Debug)]
pub struct Cues {
    pub list: Vec<Cue>,
}

impl Cues {
    /// `path` (under assets/, a real recording) at `at` seconds, as recorded.
    pub fn at(&mut self, at: f32, path: &str) {
        self.at_volume(at, path, 1.0);
    }
    pub fn at_volume(&mut self, at: f32, path: &str, volume: f32) {
        self.list.push(Cue { at, path: path.to_string(), volume, played: false });
    }
}

/// A shared quarter-metre cube and one material per colour, so a scene of many blocks makes
/// few assets.
#[derive(Resource)]
pub struct Kit {
    /// a cube one block across, centred on its origin
    pub cube: Handle<Mesh>,
    materials: HashMap<[u8; 4], Handle<StandardMaterial>>,
}

impl FromWorld for Kit {
    fn from_world(world: &mut World) -> Self {
        let cube = world.resource_mut::<Assets<Mesh>>().add(Cuboid::from_length(BLOCK));
        Kit { cube, materials: HashMap::new() }
    }
}

impl Kit {
    /// A matte material of this colour (made once, then shared).
    pub fn material(&mut self, materials: &mut Assets<StandardMaterial>, colour: Color) -> Handle<StandardMaterial> {
        let key = colour.to_srgba().to_u8_array();
        self.materials
            .entry(key)
            // a low reflectance: at the default, the sheen of the lights lifts dark ink to grey
            .or_insert_with(|| materials.add(StandardMaterial { base_color: colour, perceptual_roughness: 0.9, reflectance: 0.15, ..default() }))
            .clone()
    }

    /// One block of `colour` centred at `at` (metres): spawn it, and add your own marker.
    pub fn block(&mut self, materials: &mut Assets<StandardMaterial>, colour: Color, at: Vec3) -> (Mesh3d, MeshMaterial3d<StandardMaterial>, Transform) {
        (Mesh3d(self.cube.clone()), MeshMaterial3d(self.material(materials, colour)), Transform::from_translation(at))
    }
}

/// How far back a camera with Bevy's default lens (45° high) must stand, in metres, to see a
/// thing `width` metres across with a little room either side, in the lab's 16:9 window.
pub fn distance_to_fit(width: f32) -> f32 {
    distance_to_fit_view(width, std::f32::consts::FRAC_PI_4, SIZE.0 as f32 / SIZE.1 as f32)
}

/// As [`distance_to_fit`], for a lens `fov` radians high on a view `aspect` wide to high: the
/// game's window can be any shape, so an intro framing a wide logo there asks its camera.
pub fn distance_to_fit_view(width: f32, fov: f32, aspect: f32) -> f32 {
    let half_wide = ((fov * 0.5).tan() * aspect.max(0.1)).atan();
    width * 0.5 * 1.15 / half_wide.tan()
}

/// This launch's seed: fixed while recording (`INTRO_SEED`, or 1), so recordings repeat; the
/// time otherwise, so each launch differs a little.
#[derive(Resource, Clone, Copy, Debug)]
pub struct IntroSeed(pub u64);

/// A small seeded random number generator (xorshift64*): for splashes, scatter, wobble.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// 0 (inclusive) to 1 (exclusive)
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// `lo` to `hi`
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// The middle of cell `c`, in metres.
pub fn cell_centre(c: IVec3) -> Vec3 {
    (c.as_vec3() + Vec3::splat(0.5)) * BLOCK
}

// ------------------------------------------------------------------------------------------
// The wordmark
// ------------------------------------------------------------------------------------------

/// The block font: 5 wide, 7 high, top row first. Letters A to Z and the space.
fn glyph(c: char) -> Option<[&'static str; 7]> {
    Some(match c.to_ascii_uppercase() {
        'A' => [" ### ", "#   #", "#   #", "#####", "#   #", "#   #", "#   #"],
        'B' => ["#### ", "#   #", "#   #", "#### ", "#   #", "#   #", "#### "],
        'C' => [" ####", "#    ", "#    ", "#    ", "#    ", "#    ", " ####"],
        'D' => ["#### ", "#   #", "#   #", "#   #", "#   #", "#   #", "#### "],
        'E' => ["#####", "#    ", "#    ", "#### ", "#    ", "#    ", "#####"],
        'F' => ["#####", "#    ", "#    ", "#### ", "#    ", "#    ", "#    "],
        'G' => [" ####", "#    ", "#    ", "#  ##", "#   #", "#   #", " ####"],
        'H' => ["#   #", "#   #", "#   #", "#####", "#   #", "#   #", "#   #"],
        'I' => ["#####", "  #  ", "  #  ", "  #  ", "  #  ", "  #  ", "#####"],
        'J' => ["  ###", "   # ", "   # ", "   # ", "#  # ", "#  # ", " ##  "],
        'K' => ["#   #", "#  # ", "# #  ", "##   ", "# #  ", "#  # ", "#   #"],
        'L' => ["#    ", "#    ", "#    ", "#    ", "#    ", "#    ", "#####"],
        'M' => ["#   #", "## ##", "# # #", "#   #", "#   #", "#   #", "#   #"],
        'N' => ["#   #", "##  #", "# # #", "#  ##", "#   #", "#   #", "#   #"],
        'O' => [" ### ", "#   #", "#   #", "#   #", "#   #", "#   #", " ### "],
        'P' => ["#### ", "#   #", "#   #", "#### ", "#    ", "#    ", "#    "],
        'Q' => [" ### ", "#   #", "#   #", "#   #", "# # #", "#  # ", " ## #"],
        'R' => ["#### ", "#   #", "#   #", "#### ", "# #  ", "#  # ", "#   #"],
        'S' => [" ####", "#    ", "#    ", " ### ", "    #", "    #", "#### "],
        'T' => ["#####", "  #  ", "  #  ", "  #  ", "  #  ", "  #  ", "  #  "],
        'U' => ["#   #", "#   #", "#   #", "#   #", "#   #", "#   #", " ### "],
        'V' => ["#   #", "#   #", "#   #", "#   #", "#   #", " # # ", "  #  "],
        'W' => ["#   #", "#   #", "#   #", "# # #", "# # #", "## ##", "#   #"],
        'X' => ["#   #", "#   #", " # # ", "  #  ", " # # ", "#   #", "#   #"],
        'Y' => ["#   #", "#   #", " # # ", "  #  ", "  #  ", "  #  ", "  #  "],
        'Z' => ["#####", "    #", "   # ", "  #  ", " #   ", "#    ", "#####"],
        _ => return None,
    })
}

/// The cells of `text` in the block font: x to the right, y up, (0, 0) the bottom-left corner.
/// Letters are 5 × 7 with one empty column between them; a space is 3 columns wide. Other
/// characters are left out.
pub fn wordmark(text: &str) -> Vec<IVec2> {
    let mut out = vec![];
    let mut x = 0;
    for ch in text.chars() {
        if ch == ' ' {
            x += 3;
            continue;
        }
        let Some(rows) = glyph(ch) else { continue };
        for (row, line) in rows.iter().enumerate() {
            for (col, b) in line.bytes().enumerate() {
                if b == b'#' {
                    out.push(IVec2::new(x + col as i32, 6 - row as i32));
                }
            }
        }
        x += 6;
    }
    out
}

/// The width and height, in cells, of `wordmark(text)`.
pub fn wordmark_size(text: &str) -> IVec2 {
    let cells = wordmark(text);
    let w = cells.iter().map(|c| c.x + 1).max().unwrap_or(0);
    IVec2::new(w, if cells.is_empty() { 0 } else { 7 })
}

/// The studio's name, as it is always written.
pub const STUDIO: &str = "MACHINE INK";

/// The logo ends with a red dot: VERMILION, 2 × 2 cells on the baseline, one empty column after
/// the last letter. It is the one accent, so it is a little heavier than a stroke (one cell) to
/// read as a mark rather than a full stop.
pub const DOT: i32 = 2;

/// The cells of the red dot after `wordmark(text)`, in the same frame (x right, y up, (0, 0) the
/// wordmark's bottom-left corner).
pub fn logo_dot(text: &str) -> Vec<IVec2> {
    let x = wordmark_size(text).x + 1;
    (0..DOT).flat_map(|dx| (0..DOT).map(move |dy| IVec2::new(x + dx, dy))).collect()
}

/// The width and height, in cells, of the whole logo: the wordmark and its dot. Centre and frame
/// the logo with this, not `wordmark_size`, so the dot is not left hanging off one side.
pub fn logo_size(text: &str) -> IVec2 {
    let w = wordmark_size(text);
    IVec2::new(w.x + 1 + DOT, w.y)
}

// ------------------------------------------------------------------------------------------
// Merged meshes
// ------------------------------------------------------------------------------------------

const FACES: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];

/// One mesh of many cells, each its own colour, with faces between two cells left out; draw it
/// with a white [`Kit::material`] (the colours are in the vertices). Cells in metres as
/// [`cell_centre`] says, relative to the entity's transform.
pub fn cells_mesh(cells: &[(IVec3, Color)]) -> Mesh {
    let solid: HashSet<IVec3> = cells.iter().map(|c| c.0).collect();
    let (mut pos, mut nrm, mut col, mut idx) = (vec![], vec![], vec![], vec![]);
    for (c, colour) in cells {
        for n in FACES {
            if solid.contains(&(*c + n)) {
                continue;
            }
            // a slightly darker underside and sides, so the shape reads even in flat light
            let shade = if n == IVec3::Y {
                1.0
            } else if n == IVec3::NEG_Y {
                0.55
            } else {
                0.82
            };
            let lin = colour.to_linear();
            let rgba = [lin.red * shade, lin.green * shade, lin.blue * shade, lin.alpha];
            let nf = n.as_vec3();
            // two axes across the face, chosen so the corners wind outward
            let (u, v) = match n {
                IVec3::X => (Vec3::Y, Vec3::Z),
                IVec3::NEG_X => (Vec3::Z, Vec3::Y),
                IVec3::Y => (Vec3::Z, Vec3::X),
                IVec3::NEG_Y => (Vec3::X, Vec3::Z),
                IVec3::Z => (Vec3::X, Vec3::Y),
                _ => (Vec3::Y, Vec3::X),
            };
            let centre = cell_centre(*c) + nf * (BLOCK * 0.5);
            let h = BLOCK * 0.5;
            let base = pos.len() as u32;
            for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                pos.push((centre + u * (a * h) + v * (b * h)).to_array());
                nrm.push(nf.to_array());
                col.push(rgba);
            }
            idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nrm)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, col)
        .with_inserted_indices(Indices::U32(idx))
}

// ------------------------------------------------------------------------------------------
// Running
// ------------------------------------------------------------------------------------------

/// Recording: where the frames go and how far it has got.
#[derive(Resource)]
struct Recording {
    dir: PathBuf,
    /// in the game, which goes on after the recording (and after the intro, which has gone by then)
    in_game: bool,
    frames: u32,
    shot: u32,
    after: u32,
}

/// `INTRO_CAPTURE=<dir>`: where to record the frames, if anywhere.
fn capture_dir() -> Option<PathBuf> {
    std::env::var("INTRO_CAPTURE").ok().filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// The seed: `INTRO_SEED`, else fixed while recording (so recordings repeat), else the time.
fn seed_for(capture: bool) -> u64 {
    match std::env::var("INTRO_SEED").ok().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None if capture => 1,
        None => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1),
    }
}

/// Play `intro` at the start of the game, over the world while it loads beneath: the intro's
/// camera draws on [`LAYER`] after the world's and clears to the intro's background; at its end
/// (or the first key, click or button) everything it spawned goes and the world shows. The game's
/// own camera must be the UI's (`IsDefaultUiCamera`), or the HUD would draw on the intro's.
/// `INTRO_CAPTURE=<dir>` records its frames here too, and two seconds of the world after it (the
/// game goes on afterwards).
pub fn play_in_game(app: &mut App, intro: Intro) {
    let capture = capture_dir();
    let seed = seed_for(capture.is_some());
    add(app, &intro, seed, WARMUP_IN_GAME, true, capture);
}

/// The harness's resources and systems, then the intro's own.
fn add(app: &mut App, intro: &Intro, seed: u64, warmup: Warmup, in_game: bool, capture: Option<PathBuf>) {
    // the cues are `.wav` recordings, played as `Clip`s (see `ClipPlugin`: never Bevy's own
    // `AudioSource`, which can't read a `.wav` here and panics, issue #83)
    if !app.is_plugin_added::<vox_world::works_sound::ClipPlugin>() {
        app.add_plugins(vox_world::works_sound::ClipPlugin);
    }
    app.insert_resource(IntroClock { seconds: intro.seconds, ..default() })
        .insert_resource(IntroSeed(seed))
        .insert_resource(warmup)
        .insert_resource(Playing { background: intro.background, in_game })
        .init_resource::<Cues>()
        .init_resource::<Kit>()
        .configure_sets(First, IntroSystems.run_if(resource_exists::<Playing>))
        .configure_sets(PreUpdate, IntroSystems.run_if(resource_exists::<Playing>))
        .configure_sets(Update, IntroSystems.run_if(resource_exists::<Playing>))
        .configure_sets(Last, IntroSystems.run_if(resource_exists::<Playing>))
        .add_systems(PostStartup, adopt_cameras)
        .add_systems(First, tick.in_set(IntroSystems))
        .add_systems(Update, play_cues.in_set(IntroSystems))
        .add_systems(Last, end.in_set(IntroSystems));
    if in_game {
        // after Bevy reads the devices, before the game turns them into actions
        app.init_resource::<Skip>().add_systems(PreUpdate, hold_input.after(InputSystems).before(vox_world::input::read_actions).in_set(IntroSystems));
    }
    if let Some(dir) = capture {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("intro: can't make {}: {e}", dir.display());
        } else {
            // in the game, two seconds of the world after it too, to see the hand-over
            let extra = if in_game { 2.0 } else { 0.0 };
            let frames = ((intro.seconds + extra) * FPS).ceil() as u32 + 1;
            app.insert_resource(Recording { dir, in_game, frames, shot: 0, after: 0 }).add_systems(Last, record.run_if(resource_exists::<Recording>));
        }
    }
    (intro.build)(app);
}

/// In the game, the intro's camera draws after the world's and clears to the intro's background
/// (in the lab it is the only camera, and the window's clear colour does).
fn adopt_cameras(playing: Res<Playing>, mut cams: Query<&mut Camera, With<Scoped>>) {
    if !playing.in_game {
        return;
    }
    for mut cam in &mut cams {
        cam.order = CAMERA_ORDER;
        cam.clear_color = ClearColorConfig::Custom(playing.background);
    }
}

/// Run a candidate: a window (or a recording, with `INTRO_CAPTURE=<dir>`) until it ends or is
/// skipped.
pub fn run(intro: Intro) {
    let base = vox_world::files::base();
    let capture = capture_dir();
    let seed = seed_for(capture.is_some());
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: format!("Machine Ink intro: {}", intro.name),
                    resolution: WindowResolution::new(SIZE.0, SIZE.1),
                    resizable: capture.is_none(),
                    // recording runs as fast as the machine can draw; the clock is fixed anyway
                    present_mode: if capture.is_some() { PresentMode::AutoNoVsync } else { PresentMode::AutoVsync },
                    ..default()
                }),
                ..default()
            })
            .set(AssetPlugin { file_path: base.join("assets").to_string_lossy().into_owned(), ..default() }),
    )
    .insert_resource(ClearColor(intro.background));
    add(&mut app, &intro, seed, WARMUP, false, capture);
    app.run();
}

fn tick(mut clock: ResMut<IntroClock>, time: Res<Time>, warmup: Res<Warmup>, rec: Option<Res<Recording>>) {
    clock.frames += 1;
    if clock.frames <= warmup.frames || time.elapsed_secs() < warmup.seconds {
        return;
    }
    if !clock.started {
        clock.started = true;
        clock.t = 0.0;
        clock.dt = 0.0;
        return;
    }
    clock.dt = if rec.is_some() { 1.0 / FPS } else { time.delta_secs().min(0.1) };
    clock.t += clock.dt;
}

fn play_cues(mut commands: Commands, clock: Res<IntroClock>, mut cues: ResMut<Cues>, assets: Res<AssetServer>, rec: Option<Res<Recording>>) {
    if !clock.started {
        return;
    }
    for cue in cues.list.iter_mut().filter(|c| !c.played && clock.t >= c.at) {
        cue.played = true;
        // a recording is silent; its cues are mixed in afterwards from cues.txt
        if rec.is_none() {
            commands.spawn((
                AudioPlayer(assets.load::<vox_world::works_sound::Clip>(cue.path.clone())),
                PlaybackSettings::DESPAWN.with_volume(bevy::audio::Volume::Linear(cue.volume)),
            ));
        }
    }
}

/// In the game the intro takes the input while it plays: a key, click or button skips it (and is
/// not also a click that breaks a block, or Esc opening the menu), and nothing else reaches the
/// world beneath, which the player cannot see yet: no walking blind, no turning the camera.
#[allow(clippy::too_many_arguments)] // a Bevy system takes what it needs
fn hold_input(
    mut skip: ResMut<Skip>,
    rec: Option<Res<Recording>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut pads: Query<&mut Gamepad>,
    motion: Option<ResMut<AccumulatedMouseMotion>>,
    scroll: Option<ResMut<AccumulatedMouseScroll>>,
) {
    let pressed = keys.get_just_pressed().next().is_some()
        || mouse.get_just_pressed().next().is_some()
        || pads.iter().any(|p| p.get_just_pressed().next().is_some());
    // a recording runs to its end
    if pressed && rec.is_none() {
        skip.0 = true;
    }
    keys.reset_all();
    mouse.reset_all();
    for mut pad in &mut pads {
        pad.digital_mut().reset_all();
    }
    if let Some(mut m) = motion {
        m.delta = Vec2::ZERO;
    }
    if let Some(mut s) = scroll {
        s.delta = Vec2::ZERO;
    }
}

/// Ends the intro: when it has run its length (and a moment more), or on any button. The lab
/// quits; the game removes everything the intro made and goes on.
#[allow(clippy::too_many_arguments)] // a Bevy system takes what it needs
fn end(
    mut commands: Commands,
    clock: Res<IntroClock>,
    playing: Res<Playing>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pads: Query<&Gamepad>,
    rec: Option<Res<Recording>>,
    skip: Option<Res<Skip>>,
    scoped: Query<Entity, With<Scoped>>,
    mut exit: MessageWriter<AppExit>,
) {
    // the lab's recording runs to its end and quits; in the game a recording goes on past the
    // intro (to see the hand-over), and a button skips even the warm-up
    if (rec.is_some() && !playing.in_game) || (!clock.started && !playing.in_game) {
        return;
    }
    // in the game the input was taken earlier in the frame (`hold_input`), and noted
    let pressed = if playing.in_game {
        skip.is_some_and(|s| s.0)
    } else {
        rec.is_none()
            && (keys.get_just_pressed().next().is_some()
                || mouse.get_just_pressed().next().is_some()
                || pads.iter().any(|p| p.get_just_pressed().next().is_some()))
    };
    // the game cuts to the world as the logo's hold ends; the lab holds a moment more
    let after = if playing.in_game { 0.0 } else { 1.0 };
    if !pressed && !(clock.started && clock.t > clock.seconds + after) {
        return;
    }
    if playing.in_game {
        for e in &scoped {
            commands.entity(e).despawn();
        }
        commands.remove_resource::<Playing>();
    } else {
        exit.write(AppExit::Success);
    }
}

fn record(
    mut commands: Commands,
    clock: Res<IntroClock>,
    mut rec: ResMut<Recording>,
    cues: Res<Cues>,
    mut exit: MessageWriter<AppExit>,
) {
    if !clock.started {
        return;
    }
    if rec.shot < rec.frames {
        let path = rec.dir.join(format!("f{:05}.png", rec.shot));
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
        rec.shot += 1;
        return;
    }
    // a few frames for the last pictures to be written
    rec.after += 1;
    if rec.after == 20 {
        let text: String = cues.list.iter().map(|c| format!("{:.4} {} {:.3}\n", c.at, c.path, c.volume)).collect();
        if let Err(e) = std::fs::write(rec.dir.join("cues.txt"), text) {
            eprintln!("intro: can't write the cues: {e}");
        }
        // the lab quits once recorded; the game goes on (and the intro ends as it would)
        if rec.in_game {
            commands.remove_resource::<Recording>();
        } else {
            exit.write(AppExit::Success);
        }
    }
}

#[cfg(test)]
mod tests {

    /// Every cue the game's intro plays decodes as a `Clip` (issue #83: a `.wav` handed to Bevy's
    /// own `AudioSource` crashed every desktop start).
    #[test]
    fn the_intros_cues_decode_as_clips() {
        // the cue paths as ink_drop.rs names them (its cues are set inside a system)
        let src = include_str!("ink_drop.rs");
        let paths: Vec<&str> = src.split('"').filter(|p| p.starts_with("sounds/")).collect();
        assert!(!paths.is_empty(), "the intro names its sounds");
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        for path in paths {
            let bytes = std::fs::read(assets.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(vox_world::works_sound::clip_from_wav(&bytes).is_ok(), "{path} does not decode");
        }
    }
    use super::*;

    #[test]
    fn studio_wordmark_is_seven_high_and_sixty_two_wide() {
        // MACHINE: 7 letters of 6 columns (5 and a gap) = 42; the space, 3; INK: 6 + 6 + 5
        assert_eq!(wordmark_size(STUDIO), IVec2::new(42 + 3 + 17, 7));
        assert!(wordmark(STUDIO).iter().all(|c| c.y >= 0 && c.y < 7 && c.x >= 0));
    }

    #[test]
    fn the_dot_sits_on_the_baseline_after_a_gap() {
        // the wordmark is 62 wide, so its last column is 61, 62 is the gap, the dot 63 and 64
        let dot = logo_dot(STUDIO);
        assert_eq!(dot.len(), (DOT * DOT) as usize);
        assert!(dot.iter().all(|c| (63..65).contains(&c.x) && (0..DOT).contains(&c.y)));
        assert_eq!(logo_size(STUDIO), IVec2::new(65, 7));
    }

    #[test]
    fn hidden_faces_are_left_out() {
        let one = cells_mesh(&[(IVec3::ZERO, Color::WHITE)]);
        let two = cells_mesh(&[(IVec3::ZERO, Color::WHITE), (IVec3::X, Color::WHITE)]);
        // a lone cube has 6 faces of 4 corners; two side by side hide one face each
        assert_eq!(one.count_vertices(), 24);
        assert_eq!(two.count_vertices(), 40);
    }

    #[test]
    fn rng_repeats_and_stays_in_range() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        for _ in 0..1000 {
            let x = a.unit();
            assert_eq!(x, b.unit());
            assert!((0.0..1.0).contains(&x));
        }
    }

    #[test]
    fn eases_run_from_zero_to_one() {
        for f in [ease::smooth, ease::out_cubic, ease::in_cubic, ease::in_out_cubic, ease::out_back, ease::out_bounce] {
            assert!(f(0.0).abs() < 1e-4);
            assert!((f(1.0) - 1.0).abs() < 1e-4);
        }
    }
}
