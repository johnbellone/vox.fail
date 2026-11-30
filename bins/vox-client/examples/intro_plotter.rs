//! Candidate 2, "Plotter" (docs/design/studio-intro.md): a pen plotter built of steel blocks
//! prints the studio's logo lying flat on a sheet of paper: the wordmark first, then its red dot.
//! Two steel rails run along the paper's sides; a gantry (a beam on two chunky end blocks) rides
//! them and steps from row to row; a boxy carriage runs along the beam, and a pen with a VERMILION
//! cap and an ink tip hangs from it and dips onto the paper for each pass. Rows are printed top to
//! bottom, each pass going the other way (serpentine), and each ink block appears as the pen
//! passes over its cell. The logo (word and dot together) is centred on x = 0.
//! After the last pass the carriage glides to the dot's place, the pen dips once, and the 2 x 2
//! VERMILION dot appears with a knock; then the gantry and carriage park out of view. The camera
//! stays on the reader's side (+z, looking toward -z) the whole time, so the word always reads
//! correctly. It starts on a three-quarter view of the whole machine, drifts round while it
//! prints, and ends looking down at the logo as the gantry parks.
//!
//! Surfaces (`intro_fx/paper.rs`): the sheet is grained paper, the steel parts are brushed steel
//! (the rails and posts brushed along z, the beam and carriage along x, the pen along y), and
//! each printed row's ink (and the dot's) lands wet and glossy and dries matte over a second.
//!
//! `cargo run --release -p vox-client --example intro_plotter`

use bevy::prelude::*;
use vox_client::intro::{self, BLOCK, Cues, IntroClock, Kit, STUDIO, colours, ease};

#[path = "intro_fx/paper.rs"]
mod paper;
use paper::{Brush, PaperMaterial, PaperPlugin};

fn main() {
    intro::run(intro::Intro { name: "plotter", seconds: 5.0, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_plugins(PaperPlugin).add_systems(Startup, setup).add_systems(Update, (move_plotter, print_ink, move_camera, surfaces));
}

// Timing (seconds). Seven passes of 0.4 s each from 0.2 s, so the last one ends at 3.0 s. Inside
// a pass: the pen lifts and the gantry steps (0 to 0.10), the pen comes down (0.10 to 0.14),
// then it sweeps the row (0.14 to 0.40). The pen is lifted for the step so it never drags
// across the ink.
const START: f32 = 0.2;
const PASS: f32 = 0.4;
const SWEEP_AT: f32 = 0.14;
const SWEEP_LEN: f32 = 0.26;
// The dot (after the last pass at 3.0 s). The carriage glides to the dot from 3.0 to 3.2 s; the
// pen dips onto it from 3.2 to 3.28 s; the dot's four cells pop in as the pen touches (3.28 s,
// with a knock) and the pen lifts again by 3.36 s. The dot is done by then.
const DOT_GO: f32 = 3.0;
const DOT_GLIDE: f32 = 0.2;
const DOT_AT: f32 = 3.2;
const DOT_PRINT: f32 = 3.28;
/// How long the pen takes to dip onto the dot, and then to lift off it.
const DOT_DIP: f32 = 0.08;
/// When the carriage and gantry start to park, after the dot is done. They take `PARK_LEN` to
/// slide off the logo, and the logo then holds still for the last second.
const PARK_T: f32 = 3.5;
const PARK_LEN: f32 = 0.5;
// Geometry (metres). The logo is 16.25 m by 1.75 m; the sheet and rails are much bigger so the
// machine has room to park well clear of it.
const PAPER_W: f32 = 40.0;
const PAPER_D: f32 = 40.0;
/// The rails run along z at these x values (outside the view of the final shot); each is half a metre wide and 20 m long, which ends
/// behind the logo where the final view cannot see them.
const RAIL_X: f32 = 13.5;
const RAIL_LEN: f32 = 20.0;
/// The carriage's reach: the outermost cells' centres are 8.0 m either side of the middle (the
/// logo runs from -8.125 m to 8.125 m), so the pen sweeps a little past them.
const X_EDGE: f32 = 8.25;
/// Where the carriage parks, past the logo's right end (the dot's edge is at 8.125 m), and where
/// the gantry parks: behind the logo, far enough that it is out of frame in the final view.
const PARK_X: f32 = 8.75;
const PARK_Z: f32 = -9.5;
/// The beam is half a metre thick; its underside is at `BEAM_Y - 0.25`.
const BEAM_Y: f32 = 1.75;
/// The carriage is three-quarters of a metre cube, hanging just under the beam.
const CARRIAGE_SIZE: f32 = 0.75;
const CARRIAGE_Y: f32 = BEAM_Y - 0.25 - CARRIAGE_SIZE * 0.5;
/// The carriage's underside, where the pen hangs from.
const CARRIAGE_BOTTOM: f32 = CARRIAGE_Y - CARRIAGE_SIZE * 0.5;
/// The pen's ink tip is half a block; its bottom is the pen's tip.
const TIP_H: f32 = BLOCK * 0.5;
/// The pen's VERMILION cap: the top half-block of the pen, just under the carriage. It is wider
/// than the pen body (1.5 blocks, against 1) so it reads from the camera; when the pen is up the
/// cap is the whole visible pen.
const CAP_H: f32 = BLOCK * 0.5;
const CAP_W: f32 = 1.5;
/// The pen's tip when lifted, and when down (on the ink, which is one block above the paper).
/// The dip is a quarter of a metre, so it reads from the camera.
const PEN_UP: f32 = 0.5;
const PEN_DOWN: f32 = BLOCK;

/// The row of the word that logo cell `c` is in (0 is the top row, 6 the baseline row).
fn row_of(c: IVec2) -> usize {
    (intro::logo_size(STUDIO).y - 1 - c.y) as usize
}

/// Half the logo's width, in cells: the logo's middle is at x = 0.
fn logo_half() -> f32 {
    intro::logo_size(STUDIO).x as f32 * 0.5
}

/// The row `row` (0 is the top row) has its centre at z = `(row - 2.5) * BLOCK`.
fn row_z(row: usize) -> f32 {
    (row as f32 - 2.5) * BLOCK
}

/// The centre of logo cell `c` on the paper, in metres (x, z). The logo's cells are centred on
/// x = 0 (word and dot together), so the word sits 1.5 cells left of centre.
fn cell_xz(c: IVec2) -> (f32, f32) {
    ((c.x as f32 + 0.5 - logo_half()) * BLOCK, row_z(row_of(c)))
}

/// The dot's centre on the paper, in metres (x, z): the middle of its four cells.
fn dot_place() -> (f32, f32) {
    let cells = intro::logo_dot(STUDIO);
    let (mut x, mut z) = (0.0, 0.0);
    for c in &cells {
        let (cx, cz) = cell_xz(*c);
        x += cx;
        z += cz;
    }
    let n = cells.len() as f32;
    (x / n, z / n)
}

/// The pen's x at the start and end of a pass: even rows go left to right, odd rows back.
fn sweep(row: usize) -> (f32, f32) {
    if row.is_multiple_of(2) { (-X_EDGE, X_EDGE) } else { (X_EDGE, -X_EDGE) }
}

/// Which pass the time is in (clamped to the seven passes), and the time since that pass began.
/// Before the first pass the time is negative.
fn pass_at(t: f32) -> (usize, f32) {
    let r = ((t - START) / PASS).floor().clamp(0.0, 6.0) as usize;
    (r, t - (START + r as f32 * PASS))
}

/// When the pen passes over x (metres) in row `row`.
fn print_time(row: usize, x: f32) -> f32 {
    let (from, to) = sweep(row);
    START + row as f32 * PASS + SWEEP_AT + SWEEP_LEN * (x - from) / (to - from)
}

/// The plotter's head at time `t`: the pen's x, the gantry's z, and how far down the pen is (0
/// up, 1 down).
fn head(t: f32) -> (f32, f32, f32) {
    let (row, lt) = pass_at(t);
    let (from, to) = sweep(row);
    let cur = row_z(row);
    let prev = row_z(row.saturating_sub(1));

    // the gantry steps while the pen is up
    let mut gz = if lt < 0.04 {
        prev
    } else if lt < 0.10 {
        prev + (cur - prev) * ease::smooth((lt - 0.04) / 0.06)
    } else {
        cur
    };
    let mut px = if lt < SWEEP_AT {
        from
    } else if lt < PASS {
        from + (to - from) * (lt - SWEEP_AT) / SWEEP_LEN
    } else {
        to
    };

    // the pen lifts from the last pass, dips for the next, and lifts after the last one
    let mut down = if lt < 0.04 {
        if row == 0 { 0.0 } else { 1.0 - ease::smooth(lt / 0.04) }
    } else if lt < 0.10 {
        0.0
    } else if lt < SWEEP_AT {
        ease::smooth((lt - 0.10) / 0.04)
    } else if lt < PASS {
        1.0
    } else {
        1.0 - ease::smooth((lt - PASS) / 0.04)
    };

    // after the last pass the carriage glides to the dot's place (the pen is up by then), and
    // the pen dips onto the dot once, then lifts
    let (dot_x, dot_z) = dot_place();
    if t >= DOT_GO {
        let p = ease::smooth((t - DOT_GO) / DOT_GLIDE);
        gz = cur + (dot_z - cur) * p;
        px = X_EDGE + (dot_x - X_EDGE) * p;
    }
    if t >= DOT_AT {
        down = if t < DOT_PRINT {
            ease::smooth((t - DOT_AT) / DOT_DIP)
        } else {
            1.0 - ease::smooth((t - DOT_PRINT) / DOT_DIP)
        };
    }

    // then the carriage and gantry park clear of the logo
    if t >= PARK_T {
        let p = ease::smooth((t - PARK_T) / PARK_LEN);
        gz = dot_z + (PARK_Z - dot_z) * p;
        px = dot_x + (PARK_X - dot_x) * p;
    }
    (px, gz, down)
}

/// The logo's centre and the camera's end position: looking down at 60 degrees, from the reader's
/// side (+z), far enough back to fit the whole logo (word and dot) with a margin.
fn final_view() -> (Vec3, Vec3) {
    // the logo's middle: x = 0, and z halfway between the top row's back edge and the baseline's front
    let at = Vec3::new(0.0, 0.0, 0.125);
    let far = 1.05 * intro::distance_to_fit(intro::logo_size(STUDIO).x as f32 * BLOCK);
    let (s, c) = 60f32.to_radians().sin_cos();
    (at, at + Vec3::new(0.0, s, c) * far)
}

/// Which part of the plotter a block is; each moves with the gantry, the carriage or the pen.
#[derive(Component, Clone, Copy)]
enum Part {
    /// the beam, and the two posts that ride the rails
    Gantry,
    Carriage,
    /// the steel body of the pen
    Pen,
    /// the VERMILION cap at the top of the pen
    Cap,
    /// the ink tip at the bottom of the pen
    Tip,
}

/// One ink block: it pops in at `at`, as the pen passes its cell (or touches the dot's place).
#[derive(Component)]
struct Ink {
    at: f32,
}

/// The surfaces, made once: each printed row's ink dries from the moment its pass ends.
#[derive(Resource)]
struct Surfaces {
    paper: Handle<PaperMaterial>,
    steel: Vec<Handle<PaperMaterial>>,
    /// one ink per row of the word (row 0 first)
    rows: Vec<Handle<PaperMaterial>>,
    dot: Handle<PaperMaterial>,
}

/// How long ink takes to dry once its pass (or the dot) is laid.
const DRY: f32 = 1.0;

/// A block with `material` at `at` (metres) stretched to `scale` (in block units).
fn block(kit: &Kit, material: &Handle<PaperMaterial>, at: Vec3, scale: Vec3) -> (Mesh3d, MeshMaterial3d<PaperMaterial>, Transform) {
    (Mesh3d(kit.cube.clone()), MeshMaterial3d(material.clone()), Transform::from_translation(at).with_scale(scale))
}

fn setup(mut commands: Commands, kit: Res<Kit>, mut materials: ResMut<Assets<PaperMaterial>>, mut cues: ResMut<Cues>) {
    let kit = &*kit;
    let paper_m = materials.add(paper::paper(colours::PAPER));
    // steel brushed along x, y and z (the beam and carriage, the pen, the rails and posts)
    let steel_x = materials.add(paper::metal_along(colours::STEEL, Brush::X));
    let steel_y = materials.add(paper::metal_along(colours::STEEL, Brush::Y));
    let steel_z = materials.add(paper::metal_along(colours::STEEL, Brush::Z));
    // one per row of the logo (`row_of` indexes it), so each row dries from its own pass
    let rows: Vec<_> = (0..intro::logo_size(STUDIO).y).map(|_| materials.add(paper::ink(colours::INK))).collect();
    let dot_m = materials.add(paper::ink(colours::VERMILION));
    let cap_m = materials.add(paper::metal_along(colours::VERMILION, Brush::Y));
    let tip_m = materials.add(paper::ink(colours::INK));
    commands.insert_resource(Surfaces {
        paper: paper_m.clone(),
        steel: vec![steel_x.clone(), steel_y.clone(), steel_z.clone(), cap_m.clone(), tip_m.clone()],
        rows: rows.clone(),
        dot: dot_m.clone(),
    });

    // the camera's transform is set every frame by `move_camera`
    commands.spawn((Camera3d::default(), Transform::default()));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-5.0, 4.5, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the paper: top at y = 0, so the ink sits on it
    let paper = block(
        kit,
        &paper_m,
        Vec3::new(0.0, -BLOCK * 0.5, 0.0),
        Vec3::new(PAPER_W / BLOCK, 1.0, PAPER_D / BLOCK),
    );
    commands.spawn(paper);

    // the rails: two steel rails along the paper's sides, half a metre wide
    for x in [-RAIL_X, RAIL_X] {
        let rail = block(
            kit,
            &steel_z,
            Vec3::new(x, BLOCK * 0.5, 0.0),
            Vec3::new(2.0, 1.0, RAIL_LEN / BLOCK),
        );
        commands.spawn(rail);
    }

    // the gantry: a beam across the rails on two chunky end blocks, which ride the rails together
    let beam = block(kit, &steel_x, Vec3::new(0.0, BEAM_Y, 0.0), Vec3::new(2.0 * RAIL_X / BLOCK, 2.0, 2.0));
    commands.spawn((Part::Gantry, beam));
    let post_bottom = BLOCK;
    let post_top = BEAM_Y - 0.25;
    for x in [-RAIL_X, RAIL_X] {
        let post = block(
            kit,
            &steel_z,
            Vec3::new(x, (post_bottom + post_top) * 0.5, 0.0),
            Vec3::new(1.5, (post_top - post_bottom) / BLOCK, 1.5),
        );
        commands.spawn((Part::Gantry, post));
    }

    // the carriage: a boxy block under the beam, and the pen hanging from it
    let carriage = block(
        kit,
        &steel_x,
        Vec3::new(0.0, CARRIAGE_Y, 0.0),
        Vec3::splat(CARRIAGE_SIZE / BLOCK),
    );
    commands.spawn((Part::Carriage, carriage));
    let pen = block(kit, &steel_y, Vec3::new(0.0, 0.4, 0.0), Vec3::new(1.0, 1.0, 1.0));
    commands.spawn((Part::Pen, pen));
    let cap = block(kit, &cap_m, Vec3::new(0.0, 0.4, 0.0), Vec3::new(CAP_W, CAP_H / BLOCK, CAP_W));
    commands.spawn((Part::Cap, cap));
    let tip = block(kit, &tip_m, Vec3::new(0.0, 0.4, 0.0), Vec3::splat(0.5));
    commands.spawn((Part::Tip, tip));

    // the ink: one block per cell of the word, lying flat on the paper, each shown when the pen
    // reaches it. Row 0 is the top row of the word and is printed first.
    for c in intro::wordmark(STUDIO) {
        let (x, z) = cell_xz(c);
        let at = print_time(row_of(c), x);
        let b = block(kit, &rows[row_of(c)], Vec3::new(x, BLOCK * 0.5, z), Vec3::ZERO);
        commands.spawn((Ink { at }, b));
    }
    // the dot: its four VERMILION cells, popping in as the pen touches the paper
    for c in intro::logo_dot(STUDIO) {
        let (x, z) = cell_xz(c);
        let b = block(kit, &dot_m, Vec3::new(x, BLOCK * 0.5, z), Vec3::ZERO);
        commands.spawn((Ink { at: DOT_PRINT }, b));
    }

    // a soft pop as each pass starts laying ink, the dot's knock as the pen touches the paper,
    // and a soft pop as the gantry starts to park
    for r in 0..7 {
        cues.at_volume(START + r as f32 * PASS + SWEEP_AT - 0.04, "sounds/pop.wav", 0.25);
    }
    cues.at_volume(DOT_PRINT, "sounds/knock.wav", 0.8);
    cues.at_volume(PARK_T, "sounds/pop.wav", 0.25);
}

/// Places the gantry, carriage, pen and cap from the clock.
fn move_plotter(clock: Res<IntroClock>, mut parts: Query<(&Part, &mut Transform)>) {
    let (px, gz, down) = head(clock.t);
    let tip = PEN_UP + (PEN_DOWN - PEN_UP) * down;
    // the pen body runs from just under the carriage down to the ink tip
    let body_top = CARRIAGE_BOTTOM;
    let body_bottom = tip + TIP_H;
    for (part, mut t) in &mut parts {
        match part {
            Part::Gantry => t.translation.z = gz,
            Part::Carriage => t.translation = Vec3::new(px, CARRIAGE_Y, gz),
            Part::Pen => {
                t.translation = Vec3::new(px, (body_top + body_bottom) * 0.5, gz);
                t.scale = Vec3::new(1.0, (body_top - body_bottom) / BLOCK, 1.0);
            }
            Part::Cap => t.translation = Vec3::new(px, body_top - CAP_H * 0.5, gz),
            Part::Tip => t.translation = Vec3::new(px, tip + TIP_H * 0.5, gz),
        }
    }
}

/// Each block pops in at its moment.
fn print_ink(clock: Res<IntroClock>, mut ink: Query<(&Ink, &mut Transform), Without<Part>>) {
    for (i, mut t) in &mut ink {
        t.scale = Vec3::splat(ease::out_back(clock.progress(i.at, i.at + 0.08)));
    }
}

/// Shows the whole machine while it prints, from a three-quarter view on the reader's side
/// that drifts slowly round (so the word is never seen from behind), then eases into the
/// final view looking down on the logo as the dot lands and the carriage parks. A close
/// follow-shot was tried and lost the machine: the plotter only reads as one when its rails,
/// gantry and pen are all seen.
fn move_camera(clock: Res<IntroClock>, mut cams: Query<&mut Transform, With<Camera3d>>) {
    let drift = ease::in_out_cubic(clock.progress(0.0, DOT_GO));
    let print_at = Vec3::new(0.0, 0.4, -0.5);
    let print_eye = Vec3::new(-8.0, 6.5, 13.0).lerp(Vec3::new(3.0, 8.0, 14.5), drift);
    let (word_at, word_eye) = final_view();
    let e = ease::in_out_cubic(clock.progress(DOT_GO - 0.3, PARK_T + PARK_LEN));
    let at = print_at.lerp(word_at, e);
    let eye = print_eye.lerp(word_eye, e);
    for mut t in &mut cams {
        *t = Transform::from_translation(eye).looking_at(at, Vec3::Y);
    }
}

/// Sets every surface's clock, and dries the inks: a row's ink is wet until its pass has ended,
/// then dries over [`DRY`]; the dot's from when the pen lifts.
fn surfaces(clock: Res<IntroClock>, surfaces: Res<Surfaces>, mut materials: ResMut<Assets<PaperMaterial>>) {
    let t = clock.t;
    let dry = |from: f32| 1.0 - ease::smooth(clock.progress(from, from + DRY));
    let all = std::iter::once(&surfaces.paper).chain(&surfaces.steel).chain(&surfaces.rows).chain(std::iter::once(&surfaces.dot));
    for h in all {
        if let Some(mut m) = materials.get_mut(h) {
            paper::set_time(&mut m, t);
        }
    }
    for (r, h) in surfaces.rows.iter().enumerate() {
        if let Some(mut m) = materials.get_mut(h) {
            paper::set_wetness(&mut m, dry(START + r as f32 * PASS + SWEEP_AT + SWEEP_LEN));
        }
    }
    if let Some(mut m) = materials.get_mut(&surfaces.dot) {
        paper::set_wetness(&mut m, dry(DOT_PRINT + 0.08));
    }
}
