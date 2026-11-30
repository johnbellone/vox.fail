//! Candidate 5, Letterpress (docs/design/studio-intro.md): a printing press made of STEEL blocks.
//! A heavy platen carries the wordmark as raised INK type (backwards seen from below, as type is). It drops a
//! little onto a PAPER sheet and hits (a thud and a short decaying shake), rests, and lifts away
//! to show the word printed on the paper as wet INK cells. The paper is real-looking PAPER (a fibre
//! grain, from `intro_fx/paper.rs`) and the word is pressed into it: a deboss that appears at the
//! hit, shaded at the edge of every cell. Then a small hand stamp with a 2 × 2 VERMILION face and
//! a STEEL knob comes down over the logo's red dot (a knock), leaves a flat 2 × 2 VERMILION print
//! of the dot, pressed into the paper at the same moment, and lifts out of frame. The camera starts
//! low and close, so the platen's raised type is in view and seen from below, and rises to look
//! straight down on the sheet, where the whole logo (word and dot) is centred and framed by its
//! width. The key light comes in low from one side for the final hold, so the grain and the
//! impression show.
//!
//! The deboss is one height image per stage: the word alone until the stamp, then the word and the
//! dot together (the same sheet material, its texture swapped at the knock).
//!
//! `cargo run --release -p vox-client --example intro_letterpress`

#[path = "intro_fx/paper.rs"]
mod paper;

use std::f32::consts::TAU;

use bevy::prelude::*;
use paper::{PaperMaterial, PaperPlugin};
use vox_client::intro::{self, BLOCK, Cues, IntroClock, IntroSeed, Kit, Rng, STUDIO, colours, ease};

// The timeline, in seconds (docs/design/studio-intro.md, section 5).
/// the platen falls and hits the paper: the thud, and the shake starts
const HIT: f32 = 0.9;
/// the platen rests on the paper for a moment, then lifts away
const LIFT_START: f32 = 1.0;
const LIFT_END: f32 = 1.6;
/// the camera rises from its low view to look straight down at the sheet
const RISE_START: f32 = 1.6;
const RISE_END: f32 = 2.4;
/// the stamp starts down, presses on the dot at STAMP_PRESS (the knock), and lifts away out of frame
const STAMP_DOWN: f32 = 1.9;
const STAMP_PRESS: f32 = 2.4;
const STAMP_LIFT_END: f32 = 3.0;
/// the intro's length: the logo is still for the last 1.5 seconds (from STAMP_LIFT_END)
const SECONDS: f32 = 4.5;

// The press, in metres. The platen is a little wider than the word; the columns stand just
// outside it. The lift is set by the camera: the top-down view's eye is about 12.7 m up (the
// logo's width through `distance_to_fit`), so the platen must clear that height to stop covering
// the word.
/// half the platen's thickness: 0.75 m thick
const PLATEN_HALF: f32 = 0.375;
/// the platen's centre when its type touches the paper: one block of type below its underside
const PLATEN_HIT_Y: f32 = BLOCK + PLATEN_HALF;
/// the platen's centre when the drop starts (low enough to show its underside), and when it has
/// lifted clear of the final camera
const PLATEN_DROP_Y: f32 = 3.0;
const PLATEN_LIFT_Y: f32 = 15.0;
/// the platen's size: the word and a margin either side, and a steel depth
const PLATEN_W: f32 = 17.0;
const PLATEN_D: f32 = 3.0;
/// the columns stand at this x, thin, and the top beam is above the lifted platen
const COLUMN_X: f32 = 11.0;
const COLUMN_W: f32 = 0.8;
const PRESS_D: f32 = 2.6;
const PRESS_TOP: f32 = 16.2;

/// the ink on the paper: a film a tenth of a block thick, lying flat
const INK_THICK: f32 = BLOCK * 0.1;
/// how deep the impression is pressed into the paper, in metres (the deboss shader's depth; the
/// bevel at each cell's edge is a few centimetres wide, so this is steeper than the real print)
const DEBOSS_DEPTH: f32 = 0.06;
/// the key light at the start (from the camera's side, high) and in the final hold: low, from the
/// front and a little to one side (10 degrees off the camera's line, 25 degrees up). From there the
/// press's columns cast their shadows straight back, outside the frame, while the grain and the
/// bevels rake across the sheet.
const KEY_START: Vec3 = Vec3::new(0.0, 8.0, 14.0);
const KEY_END: Vec3 = Vec3::new(-1.9, 5.1, 10.7);
const KEY_ILLUM_START: f32 = 11000.0;
const KEY_ILLUM_END: f32 = 24000.0;
/// the stamp's head when its fall starts, above the paper
const STAMP_START_Y: f32 = 3.0;
const STAMP_LIFT_TOP: f32 = 6.0;

/// The word's size on the sheet, in metres (x across, y the height of the letters).
fn word_size() -> Vec2 {
    intro::wordmark_size(STUDIO).as_vec2() * BLOCK
}

/// The whole logo's width on the sheet (the word and its dot), in metres.
fn logo_width() -> f32 {
    intro::logo_size(STUDIO).x as f32 * BLOCK
}

/// The shift, in x, that centres the whole logo on the sheet's origin. `sheet` centres the word
/// alone, so the dot's extra width on the right pulls the logo's centre off by half of it.
fn shift_x() -> f32 {
    (word_size().x - logo_width()) * 0.5
}

/// A cell's centre on the sheet, lying flat: x to the right, the top of the letters toward -z.
/// Seen from straight above, with the top of the view toward -z, the word reads correctly.
fn sheet(c: IVec2) -> Vec3 {
    let s = word_size();
    Vec3::new((c.x as f32 + 0.5) * BLOCK - s.x * 0.5 + shift_x(), 0.0, -((c.y as f32 + 0.5) * BLOCK - s.y * 0.5))
}

/// The dot's cells, as the stamp sees them: the smallest x and the largest y (the one nearest
/// the far edge, with the least z).
fn dot_extent() -> (i32, i32) {
    let dot = intro::logo_dot(STUDIO);
    let min_x = dot.iter().map(|c| c.x).min().unwrap_or(0);
    let max_y = dot.iter().map(|c| c.y).max().unwrap_or(0);
    (min_x, max_y)
}

/// The stamp's origin on the sheet: the corner of the dot's cells with the least x and least z.
/// The stamp's own cells are counted from here (x to the right, z toward the viewer).
fn dot_origin() -> Vec3 {
    let (min_x, max_y) = dot_extent();
    let corner = sheet(IVec2::new(min_x, max_y));
    Vec3::new(corner.x - BLOCK * 0.5, 0.0, corner.z - BLOCK * 0.5)
}

/// The camera before it rises: low (under the platen, which hangs at 2.6 m) and close (7 m away),
/// so the platen's underside and its raised type fill the first second. The view is steep enough
/// (about 16 degrees up at the type) to read the letters, and the platen is centred in the frame.
const CAM_START_EYE: Vec3 = Vec3::new(-3.0, 0.45, 6.5);
const CAM_START_AT: Vec3 = Vec3::new(0.0, 2.5, 0.0);

fn main() {
    intro::run(intro::Intro { name: "letterpress", seconds: SECONDS, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_plugins(PaperPlugin).add_systems(Startup, setup).add_systems(Update, animate);
}

/// The paper sheet, its ink materials, and the two deboss images (the word alone, then the word
/// with the dot), with the rectangle they lie in.
#[derive(Resource)]
struct Press {
    sheet: Handle<PaperMaterial>,
    word_ink: Handle<PaperMaterial>,
    dot_ink: Handle<PaperMaterial>,
    word_only: Handle<Image>,
    word_and_dot: Handle<Image>,
    rect: Vec4,
}

/// The key light (its transform and strength move from the start view to the raking final one).
#[derive(Component)]
struct KeyLight;

/// The platen, with the type as its children.
#[derive(Component)]
struct Platen;

/// A flat INK or VERMILION cell on the paper, at its place on the sheet, growing from `at`.
#[derive(Component)]
struct PrintCell {
    rest: Vec3,
    at: f32,
}

/// The stamp: its head (VERMILION) and knob (STEEL), one mesh.
#[derive(Component)]
struct Stamp;

/// A block-built box of `size` metres, centred at `centre`: the shared cube, scaled.
fn box_at(kit: &mut Kit, materials: &mut Assets<StandardMaterial>, colour: Color, centre: Vec3, size: Vec3) -> (Mesh3d, MeshMaterial3d<StandardMaterial>, Transform) {
    let (mesh, material, mut t) = kit.block(materials, colour, centre);
    t.scale = size / BLOCK;
    (mesh, material, t)
}

/// The shared cube, centred at `centre` and scaled to `size` metres (for a material of any kind).
fn cube_at(kit: &Kit, centre: Vec3, size: Vec3) -> (Mesh3d, Transform) {
    (Mesh3d(kit.cube.clone()), Transform::from_translation(centre).with_scale(size / BLOCK))
}

fn lerp(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

fn setup(
    mut commands: Commands,
    mut kit: ResMut<Kit>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut papers: ResMut<Assets<PaperMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cues: ResMut<Cues>,
) {
    let cells = intro::wordmark(STUDIO);
    let dot = intro::logo_dot(STUDIO);

    commands.spawn((Camera3d::default(), Transform::from_translation(CAM_START_EYE).looking_at(CAM_START_AT, Vec3::Y)));
    // a key light from the camera's side, so the press's shadow falls off the back of the sheet
    // instead of across the word; it swings low and to one side for the final hold (`animate`)
    commands.spawn((
        DirectionalLight { illuminance: KEY_ILLUM_START, shadow_maps_enabled: true, ..default() },
        Transform::from_translation(KEY_START).looking_at(Vec3::ZERO, Vec3::Y),
        KeyLight,
    ));
    // a fill light from below and in front, without shadows: it lights only faces turned down,
    // so the platen's underside shows grey behind the INK type instead of black on black
    commands.spawn((
        DirectionalLight { illuminance: 14000.0, shadow_maps_enabled: false, ..default() },
        Transform::from_xyz(0.0, -4.0, 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the paper: its top is y = 0, where the type touches it. The deboss images cover the logo's
    // cells in the logo's frame, centred on the sheet's origin (the same mapping as `sheet`), and
    // the sheet starts with no impression (depth 0) until the hit.
    let size = intro::logo_size(STUDIO);
    let mut word_and_dot = cells.clone();
    word_and_dot.extend(dot.iter().copied());
    let word_only = paper::deboss_texture(&mut images, &cells, size);
    let word_and_dot_tex = paper::deboss_texture(&mut images, &word_and_dot, size);
    let rect = paper::deboss_rect(size, Vec2::ZERO);
    let mut sheet_material = paper::paper(colours::PAPER);
    sheet_material.extension.set_deboss(rect, 0.0, word_only.clone());
    let sheet_handle = papers.add(sheet_material);
    let (sheet_mesh, sheet_transform) = cube_at(&kit, Vec3::new(0.0, -0.125, 0.0), Vec3::new(40.0, 0.25, 40.0));
    commands.spawn((sheet_mesh, MeshMaterial3d(sheet_handle.clone()), sheet_transform));

    // the wet inks: the word's and the dot's, one shared material each
    let word_ink = papers.add(paper::ink(colours::INK));
    let dot_ink = papers.add(paper::ink(colours::VERMILION));
    commands.insert_resource(Press {
        sheet: sheet_handle,
        word_ink: word_ink.clone(),
        dot_ink: dot_ink.clone(),
        word_only,
        word_and_dot: word_and_dot_tex,
        rect,
    });

    // the press frame: two thin columns and a top beam, all steel
    for side in [-1.0, 1.0] {
        commands.spawn(box_at(
            &mut kit,
            &mut materials,
            colours::STEEL,
            Vec3::new(side * COLUMN_X, PRESS_TOP * 0.5, 0.0),
            Vec3::new(COLUMN_W, PRESS_TOP, PRESS_D),
        ));
    }
    commands.spawn(box_at(
        &mut kit,
        &mut materials,
        colours::STEEL,
        Vec3::new(0.0, PRESS_TOP - 0.3, 0.0),
        Vec3::new(COLUMN_X * 2.0 + COLUMN_W, 0.6, PRESS_D),
    ));

    // the platen, with the raised type under it. A straight-down press prints exactly the
    // footprint of its type, so each piece of type sits right over the cell it prints (the
    // platen is at x = 0); seen from below, the type reads backwards, as real type does.
    let mut type_cells = vec![];
    for c in &cells {
        let p = sheet(*c);
        let local = Vec3::new(p.x, -(PLATEN_HALF + BLOCK * 0.5), p.z);
        type_cells.push(kit.block(&mut materials, colours::INK, local));
    }
    // The platen's root is unscaled (a child inherits its parent's scale, which would stretch the
    // type cells to the platen's size): the steel body is a scaled child, the type unscaled ones.
    let body = box_at(&mut kit, &mut materials, colours::STEEL, Vec3::ZERO, Vec3::new(PLATEN_W, PLATEN_HALF * 2.0, PLATEN_D));
    commands
        .spawn((Transform::from_xyz(0.0, PLATEN_DROP_Y, 0.0), Visibility::default(), Platen))
        .with_children(move |p| {
            p.spawn(body);
            for cell in type_cells {
                p.spawn(cell);
            }
        });

    // the word's cells, lying flat on the paper; they start as nothing and grow at the hit
    for c in &cells {
        let rest = sheet(*c);
        commands.spawn((
            Mesh3d(kit.cube.clone()),
            MeshMaterial3d(word_ink.clone()),
            Transform::from_translation(rest).with_scale(Vec3::ZERO),
            PrintCell { rest, at: HIT },
        ));
    }

    // the dot's print: flat VERMILION cells on the paper, grown when the stamp presses
    for c in &dot {
        let rest = sheet(*c);
        commands.spawn((
            Mesh3d(kit.cube.clone()),
            MeshMaterial3d(dot_ink.clone()),
            Transform::from_translation(rest).with_scale(Vec3::ZERO),
            PrintCell { rest, at: STAMP_PRESS },
        ));
    }

    // the stamp: a two-by-two vermilion face, one block thick, with a two-by-two steel knob on
    // top, two blocks high in all. Its cells are counted from the dot's corner (`dot_origin`).
    let (min_x, max_y) = dot_extent();
    let mut stamp_cells = vec![];
    for c in &dot {
        stamp_cells.push((IVec3::new(c.x - min_x, 0, max_y - c.y), colours::VERMILION));
    }
    for c in &dot {
        stamp_cells.push((IVec3::new(c.x - min_x, 1, max_y - c.y), colours::STEEL));
    }
    commands.spawn((
        Mesh3d(meshes.add(intro::cells_mesh(&stamp_cells))),
        MeshMaterial3d(kit.material(&mut materials, Color::WHITE)),
        Transform::from_translation(dot_origin() + Vec3::Y * STAMP_START_Y),
        Visibility::Hidden,
        Stamp,
    ));

    cues.at(HIT, "sounds/thud.wav");
    cues.at(STAMP_PRESS, "sounds/knock.wav");
}

// The `Without` filters keep the queries disjoint (Bevy needs that to borrow Transform mutably
// in several of them), so the complex types are the price of the one system.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn animate(
    clock: Res<IntroClock>,
    seed: Res<IntroSeed>,
    press: Res<Press>,
    mut papers: ResMut<Assets<PaperMaterial>>,
    mut camera: Query<&mut Transform, With<Camera3d>>,
    mut key: Query<(&mut Transform, &mut DirectionalLight), (With<KeyLight>, Without<Camera3d>, Without<Platen>, Without<PrintCell>, Without<Stamp>)>,
    mut platen: Query<&mut Transform, (With<Platen>, Without<Camera3d>, Without<PrintCell>, Without<Stamp>)>,
    mut prints: Query<(&PrintCell, &mut Transform), (Without<Camera3d>, Without<Platen>, Without<Stamp>)>,
    mut stamp: Query<(&mut Transform, &mut Visibility), (With<Stamp>, Without<Camera3d>, Without<Platen>, Without<PrintCell>)>,
) {
    let t = clock.t;

    // the paper: the impression presses in at the hit (depth 0 before it, so no shading), and the
    // dot's part joins it at the knock, by swapping in the image with both. The wet inks and the
    // paper all read the clock for their ripples and grain.
    let press_k = ease::smooth(clock.progress(HIT, HIT + 0.2));
    let deboss_tex = if t >= STAMP_PRESS { press.word_and_dot.clone() } else { press.word_only.clone() };
    if let Some(mut m) = papers.get_mut(&press.sheet) {
        paper::set_time(&mut m, t);
        m.extension.set_deboss(press.rect, DEBOSS_DEPTH * press_k, deboss_tex);
    }
    for h in [&press.word_ink, &press.dot_ink] {
        if let Some(mut m) = papers.get_mut(h) {
            paper::set_time(&mut m, t);
        }
    }

    // the key light: from the start view to the low, raking view, as the camera rises
    let k_light = ease::smooth(clock.progress(RISE_START, RISE_END));
    for (mut tr, mut light) in &mut key {
        *tr = Transform::from_translation(KEY_START.lerp(KEY_END, k_light)).looking_at(Vec3::ZERO, Vec3::Y);
        light.illuminance = lerp(KEY_ILLUM_START, KEY_ILLUM_END, k_light);
    }

    // the platen: drops onto the paper, rests, then lifts clear of the final camera
    let platen_y = if t < LIFT_START {
        lerp(PLATEN_DROP_Y, PLATEN_HIT_Y, ease::in_cubic(clock.progress(0.0, HIT)))
    } else {
        lerp(PLATEN_HIT_Y, PLATEN_LIFT_Y, ease::in_out_cubic(clock.progress(LIFT_START, LIFT_END)))
    };
    for mut tr in &mut platen {
        tr.translation = Vec3::new(0.0, platen_y, 0.0);
    }

    // the prints: each cell's ink grows flat on the paper from its own moment
    for (cell, mut tr) in &mut prints {
        // nothing on the paper before the hit, so the lift is what shows the word
        let k = ease::out_cubic(clock.progress(cell.at, cell.at + 0.12));
        if k <= 0.0 {
            tr.scale = Vec3::ZERO;
            continue;
        }
        let thick = (INK_THICK * k).max(0.002);
        tr.translation = Vec3::new(cell.rest.x, 0.0005 + thick * 0.5, cell.rest.z);
        tr.scale = Vec3::new(1.0, thick / BLOCK, 1.0);
    }

    // the stamp: comes down and presses on the dot, then lifts out of frame
    let stamp_y = if t < STAMP_PRESS {
        lerp(STAMP_START_Y, 0.0, ease::in_cubic(clock.progress(STAMP_DOWN, STAMP_PRESS)))
    } else {
        lerp(0.0, STAMP_LIFT_TOP, ease::in_out_cubic(clock.progress(STAMP_PRESS, STAMP_LIFT_END)))
    };
    let origin = dot_origin();
    for (mut tr, mut vis) in &mut stamp {
        tr.translation = Vec3::new(origin.x, stamp_y, origin.z);
        *vis = if (STAMP_DOWN..STAMP_LIFT_END).contains(&t) { Visibility::Inherited } else { Visibility::Hidden };
    }

    // the camera: a short shake on the hit, decaying (seeded phases, so every run matches)
    let mut rng = Rng::new(seed.0);
    let (phase_a, phase_b) = (rng.range(0.0, TAU), rng.range(0.0, TAU));
    let amp = if (HIT..RISE_START).contains(&t) { 0.07 * (-6.0 * (t - HIT)).exp() } else { 0.0 };
    let shake = Vec3::new((phase_a + t * 61.0).sin(), (phase_b + t * 47.0).sin() * 0.6, 0.0) * amp;

    // then it rises to look straight down at the sheet, far enough to frame the whole logo
    // (word and dot) across its width, with a margin either side
    let d = intro::distance_to_fit(logo_width());
    let eye_end = Vec3::new(0.0, d, 0.0);
    let k = ease::smooth(clock.progress(RISE_START, RISE_END));
    let eye = CAM_START_EYE.lerp(eye_end, k) + shake;
    let at = CAM_START_AT.lerp(Vec3::ZERO, k) + shake * 0.5;
    // the up vector turns from the start's up (+y) to -z at the end, so the word reads the right
    // way round when the camera looks straight down
    let up = Vec3::Y.lerp(Vec3::NEG_Z, k).normalize();
    for mut tr in &mut camera {
        *tr = Transform::from_translation(eye).looking_at(at, up);
    }
}
