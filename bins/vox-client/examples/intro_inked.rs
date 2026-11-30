//! Candidate 4, "Inked" (docs/design/studio-intro.md): a comic page before it is coloured. A small
//! landscape of blocks (a floor, two terraces stepping up toward the back, two terraced hills, a
//! tree and a doorway with a dark brown door) stands behind the logo, all first drawn only as INK
//! outlines. The outlines are the silhouettes only (an edge is drawn where both faces meeting at it
//! are open to the air), so flat surfaces get no inner lines, like inked line art. They sweep in
//! from left to right. Then colour floods the landscape from its centre outward, and the wordmark,
//! also outlined first, fills with INK. Last, the logo's red dot (2 × 2 VERMILION cells after the K,
//! `intro::logo_dot`) is outlined with the word and fills in VERMILION with a knock: the only red in
//! the scene. The whole logo (word and dot) is centred on x = 0 with `intro::logo_size`. The camera
//! sits a little above and looks slightly down, so the landscape shows above the word, and makes a
//! slow push in that settles by 3.6 s, leaving the logo still for its last second.
//!
//! `cargo run --release -p vox-client --example intro_inked`

use std::collections::HashSet;

use bevy::{
    gizmos::{config::DefaultGizmoConfigGroup, config::GizmoConfigStore},
    prelude::*,
};
use toon::{LIGHT_DIR, ToonMaterial, ToonPlugin, toon};
use vox_client::intro::{self, BLOCK, Cues, IntroClock, Kit, STUDIO, colours, ease};

#[path = "intro_fx/toon.rs"]
mod toon;

/// The intro's length. The logo is still for the last second (3.6 s to 4.6 s).
const SECONDS: f32 = 4.6;
/// The outlines sweep from 0 to this, left to right.
const LINES_END: f32 = 1.1;
/// Each block's outline takes this long to draw.
const LINE_LEN: f32 = 0.2;
/// The colour flood starts at the centre at this time, and reaches the edge by `FLOOD_END`.
const FLOOD_START: f32 = 1.2;
const FLOOD_END: f32 = 2.4;
/// Each block's colour eases from paper over this long.
const PAINT_LEN: f32 = 0.3;
/// The word fills with ink from this time, left to right.
const FILL_START: f32 = 2.6;
const FILL_SPAN: f32 = 0.25;
/// The red dot fills last, after the word has finished (3.15 s), with its knock.
const DOT_AT: f32 = 3.3;

/// How far the landscape stands behind the logo, in cells (one cell is a quarter metre).
const LAND_BACK: i32 = -4;

/// The colours of the landscape's blocks, muted, from the studio's palette. No red: the door is a
/// dark brown, so the dot is the only red in the scene.
const GREEN: Color = Color::srgb(0.42, 0.56, 0.36);
const BROWN: Color = Color::srgb(0.52, 0.38, 0.25);
const DOOR: Color = Color::srgb(0.30, 0.20, 0.14);

/// What a block is part of: the landscape, the word, or the red dot. The word and the dot share
/// the logo's frame; the dot fills last, at its own time.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Land,
    Word,
    Dot,
}

/// A block: its own material, so it can be painted, when its outline and its colour come, and
/// the edges it outlines (silhouette only).
#[derive(Component)]
struct Painted {
    handle: Handle<ToonMaterial>,
    /// when its outline starts to draw, seconds
    outline_at: f32,
    /// when its colour starts to change, seconds
    paint_at: f32,
    /// the colour it ends as (the word's are INK, the dot's VERMILION)
    target: Color,
    /// the block's silhouette edges, metres
    edges: Vec<(Vec3, Vec3)>,
}

fn main() {
    intro::run(intro::Intro { name: "inked", seconds: SECONDS, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_plugins(ToonPlugin).add_systems(Startup, setup).add_systems(Update, (outlines, paint, push_in));
}

fn setup(
    mut commands: Commands,
    kit: Res<Kit>,
    mut materials: ResMut<Assets<ToonMaterial>>,
    mut cues: ResMut<Cues>,
    mut gizmo_store: ResMut<GizmoConfigStore>,
) {
    // thick enough to read on video, thin enough to stay line art
    gizmo_store.config_mut::<DefaultGizmoConfigGroup>().0.line.width = 2.5;

    // the toon shader lights itself from `LIGHT_DIR`; the scene's sun points the same way (it
    // lights nothing the shader draws, but keeps the scene's light and the bands in agreement)
    commands.spawn((
        DirectionalLight { shadow_maps_enabled: false, ..default() },
        Transform::from_translation(LIGHT_DIR * 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((Camera3d::default(), Transform::default()));

    // every block, as cells: (cell, colour, what it is part of)
    let mut pieces: Vec<(IVec3, Color, Part)> = vec![];
    landscape(&mut pieces);
    // pushed back, so the landscape clears the logo's top edge on screen
    for p in pieces.iter_mut().filter(|p| p.2 == Part::Land) {
        p.0.z += LAND_BACK;
    }
    // the whole logo, word and dot, centred on x = 0 (`logo_size` is the word plus its dot)
    let left = -intro::logo_size(STUDIO).x / 2;
    for c in intro::wordmark(STUDIO) {
        pieces.push((IVec3::new(c.x + left, c.y, 0), colours::INK, Part::Word));
    }
    for c in intro::logo_dot(STUDIO) {
        pieces.push((IVec3::new(c.x + left, c.y, 0), colours::VERMILION, Part::Dot));
    }
    let solid: HashSet<IVec3> = pieces.iter().map(|p| p.0).collect();

    // the sweep runs over the whole logo, the dot's span included
    let width = intro::logo_size(STUDIO).x as f32;
    let (lo, hi) = (-width * 0.5, width * 0.5);
    let sweep = |x: f32| ((x - lo) / (hi - lo)).clamp(0.0, 1.0);

    // the flood's distance runs from the middle of the landscape, on the ground
    let centre = intro::cell_centre(IVec3::new(0, 0, -18 + LAND_BACK)).xz();
    let far = pieces
        .iter()
        .filter(|p| p.2 == Part::Land)
        .map(|(c, _, _)| intro::cell_centre(*c).xz().distance(centre))
        .fold(0.0f32, f32::max)
        .max(1e-3);

    for (c, target, part) in &pieces {
        let at = intro::cell_centre(*c);
        let handle = materials.add(toon(colours::PAPER));
        let nx = sweep(c.x as f32);
        // the word fills last but one, the dot last of all; the landscape floods from its middle
        let paint_at = match part {
            Part::Word => FILL_START + FILL_SPAN * nx,
            Part::Dot => DOT_AT,
            Part::Land => {
                let d = at.xz().distance(centre) / far;
                FLOOD_START + (FLOOD_END - FLOOD_START - PAINT_LEN) * d
            }
        };
        commands.spawn((
            Mesh3d(kit.cube.clone()),
            MeshMaterial3d(handle.clone()),
            Transform::from_translation(at),
            Painted {
                handle,
                outline_at: LINES_END * nx,
                paint_at,
                target: *target,
                edges: silhouette(*c, &solid),
            },
        ));
    }

    // the sound: the knock as the red dot goes in
    cues.at(DOT_AT, "sounds/knock.wav");
}

/// The landscape behind the logo, in cells (x to the right, y up, z towards the camera; the word
/// is at z 0): a floor one block thick, two terraces stepping up toward the back, two terraced
/// hills, a tree and a doorway in a steel wall. About 1000 blocks.
fn landscape(out: &mut Vec<(IVec3, Color, Part)>) {
    // the floor, a band of blocks under everything behind the logo: green near the logo, brown
    // further back
    for x in -18..=18 {
        for z in -21..=-16 {
            let colour = if z >= -19 { GREEN } else { BROWN };
            out.push((IVec3::new(x, -1, z), colour, Part::Land));
        }
    }

    // two terraces stepping up toward the back: the middle one half a metre high (2 blocks), the
    // back one a metre (4 blocks); each is green on top
    for (z0, z1, h) in [(-21, -20, 2), (-23, -22, 4)] {
        for x in -14..=14 {
            for z in z0..=z1 {
                for y in 0..h {
                    let colour = if y == h - 1 { GREEN } else { BROWN };
                    out.push((IVec3::new(x, y, z), colour, Part::Land));
                }
            }
        }
    }

    // two terraced hills: a big one two metres high, a smaller one 1.4 m
    hill(out, IVec2::new(-12, -15), 5, [2, 5, 8]);
    hill(out, IVec2::new(9, -15), 3, [3, 5, 7]);

    // a tree, its trunk six blocks (1.5 m) and its crown three layers high
    for y in 0..6 {
        out.push((IVec3::new(4, y, -17), BROWN, Part::Land));
    }
    for y in 6..8 {
        for dx in -1..=1 {
            for dz in -1..=1 {
                out.push((IVec3::new(4 + dx, y, -17 + dz), GREEN, Part::Land));
            }
        }
    }
    for (dx, dz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
        out.push((IVec3::new(4 + dx, 8, -17 + dz), GREEN, Part::Land));
    }

    // a doorway in a steel wall, five wide and four high, its opening (one wide, two high) filled
    // with a dark brown door
    for x in -7..=-3 {
        for y in 0..4 {
            let door = x == -5 && y < 2;
            let colour = if door { DOOR } else { colours::STEEL };
            out.push((IVec3::new(x, y, -17), colour, Part::Land));
        }
    }
}

/// A terraced hill of radius `r` cells around `at` (x, z), on the floor, in three terraces: the
/// outer ring `h[0]` blocks high, the middle `h[1]`, the top `h[2]`. Each terrace's top is green,
/// the blocks under it brown.
fn hill(out: &mut Vec<(IVec3, Color, Part)>, at: IVec2, r: i32, h: [i32; 3]) {
    let rf = r as f32;
    for dx in -r..=r {
        for dz in -r..=r {
            let d = ((dx * dx + dz * dz) as f32).sqrt();
            if d >= rf {
                continue;
            }
            // the terraces, by distance from the hill's top
            let terrace = if d >= rf * 0.6 {
                0
            } else if d >= rf * 0.3 {
                1
            } else {
                2
            };
            let top = h[terrace];
            for y in 0..top {
                let colour = if y == top - 1 { GREEN } else { BROWN };
                out.push((IVec3::new(at.x + dx, y, at.y + dz), colour, Part::Land));
            }
        }
    }
}

/// The silhouette of the block at `c`: an edge is drawn only where both faces meeting at it are
/// open to the air, so the convex edges of the shape show and flat surfaces get no lines.
fn silhouette(c: IVec3, solid: &HashSet<IVec3>) -> Vec<(Vec3, Vec3)> {
    let normals = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z];
    let h = BLOCK * 0.5 * 1.01;
    let centre = intro::cell_centre(c);
    let mut edges = vec![];
    for (i, n1) in normals.iter().enumerate() {
        for n2 in &normals[i + 1..] {
            // only faces at right angles meet in an edge
            if n1.dot(*n2) != 0 {
                continue;
            }
            if solid.contains(&(c + *n1)) || solid.contains(&(c + *n2)) {
                continue;
            }
            let (a, b) = (n1.as_vec3(), n2.as_vec3());
            let mid = centre + (a + b) * h;
            let along = a.cross(b) * h;
            edges.push((mid - along, mid + along));
        }
    }
    edges
}

/// The ink outlines: each block's silhouette edges, drawn in from one end to the other once its
/// time has come. They are redrawn every frame (gizmos are immediate).
fn outlines(clock: Res<IntroClock>, blocks: Query<&Painted>, mut gizmos: Gizmos) {
    for b in &blocks {
        let p = clock.progress(b.outline_at, b.outline_at + LINE_LEN);
        if p <= 0.0 {
            continue;
        }
        for (a, e) in &b.edges {
            gizmos.line(*a, a.lerp(*e, ease::smooth(p)), colours::INK);
        }
    }
}

/// The colour: each block eases from paper to its colour, the flood from the centre outward; the
/// word's blocks fill with ink, and the dot's fill with vermilion last.
fn paint(clock: Res<IntroClock>, blocks: Query<&Painted>, mut materials: ResMut<Assets<ToonMaterial>>) {
    for b in &blocks {
        let p = clock.progress(b.paint_at, b.paint_at + PAINT_LEN);
        // not started, or already finished on an earlier frame: leave the material alone, so
        // finished blocks are not re-sent to the GPU every frame
        if p <= 0.0 || clock.t - clock.dt >= b.paint_at + PAINT_LEN {
            continue;
        }
        if let Some(mut m) = materials.get_mut(&b.handle) {
            let e = ease::smooth(p);
            m.set_base(colours::PAPER.mix(&b.target, e));
            // the shading prints in with the colour
            m.params.z = e;
        }
    }
}

/// The slow push in: the camera starts a little further back and draws in on the scene, settling
/// by 3.6 s so the last second is still. It sits above and looks down, so the landscape shows
/// above the logo.
fn push_in(clock: Res<IntroClock>, mut cams: Query<&mut Transform, With<Camera3d>>) {
    // the logo's width (about 16.25 m), with room, from the harness's lens
    let back = intro::distance_to_fit(16.4);
    let k = ease::out_cubic(clock.progress(0.0, SECONDS - 1.0));
    let dist = back * (1.08 - 0.08 * k);
    let target = Vec3::new(0.0, 0.9, -1.5);
    for mut t in &mut cams {
        *t = Transform::from_xyz(0.0, 8.5, target.z + dist).looking_at(target, Vec3::Y);
    }
}
