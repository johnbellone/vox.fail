//! Demo of the paper and ink shader (`intro_fx/paper.rs`, `assets/shaders/intro_paper.wesl`; see
//! docs/design/studio-intro.md, "Shaders"): a big sheet of paper, the logo's cells as wet ink
//! blocks standing on it, and the same logo pressed into the paper in front. A key light sweeps
//! from grazing to higher over the intro so the grain, the sheen and the deboss all show, and the
//! camera drifts slowly.
//!
//! `cargo run --release -p vox-client --example intro_fx_paper`

#[path = "intro_fx/paper.rs"]
mod paper;

use bevy::prelude::*;
use paper::{PaperMaterial, PaperPlugin};
use vox_client::intro::{self, BLOCK, IntroClock, STUDIO, colours, ease};

fn main() {
    intro::run(intro::Intro { name: "fx-paper", seconds: 5.0, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_plugins(PaperPlugin).add_systems(Startup, setup).add_systems(Update, (animate, update_time));
}

/// The materials whose clock the example sets.
#[derive(Resource)]
struct Mats(Vec<Handle<PaperMaterial>>);

#[derive(Component)]
struct Sun;

#[derive(Component)]
struct Rig;

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut papers: ResMut<Assets<PaperMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let size = intro::logo_size(STUDIO);
    let mut cells: Vec<IVec2> = intro::wordmark(STUDIO);
    let dot = intro::logo_dot(STUDIO);
    cells.extend(dot.iter().copied());

    // the sheet: a thin big box, its top at y = 0, pressed with the logo in front of the ink
    let print_centre = Vec2::new(0.0, 4.6);
    let height = paper::deboss_texture(&mut images, &cells, size);
    let rect = paper::deboss_rect(size, print_centre);
    let mut sheet = paper::paper(colours::PAPER);
    sheet.extension.set_deboss(rect, 0.02, height);
    let sheet = papers.add(sheet);
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(40.0, 0.2, 22.0))),
        MeshMaterial3d(sheet.clone()),
        Transform::from_xyz(0.0, -0.1, 1.5),
    ));

    // the ink: the word's cells standing on the paper, the dot in vermilion, one wet material
    let ink = papers.add(paper::ink(Color::WHITE));
    let ink_cells: Vec<(IVec3, Color)> = intro::wordmark(STUDIO)
        .iter()
        .map(|c| (IVec3::new(c.x - size.x / 2, c.y, 0), colours::INK))
        .chain(dot.iter().map(|c| (IVec3::new(c.x - size.x / 2, c.y, 0), colours::VERMILION)))
        .collect();
    commands.spawn((Mesh3d(meshes.add(intro::cells_mesh(&ink_cells))), MeshMaterial3d(ink.clone()), Transform::default()));
    commands.insert_resource(Mats(vec![sheet, ink]));

    let back = intro::distance_to_fit(size.x as f32 * BLOCK);
    commands.spawn((Camera3d::default(), Transform::from_xyz(0.0, 7.5, back * 1.4).looking_at(Vec3::new(0.0, 0.0, 2.2), Vec3::Y), Rig));
    commands.spawn((
        DirectionalLight { illuminance: 14000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-8.0, 1.5, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
        Sun,
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 450.0, ..default() });
}

fn animate(clock: Res<IntroClock>, mut sun: Query<&mut Transform, (With<Sun>, Without<Rig>)>, mut cam: Query<&mut Transform, (With<Rig>, Without<Sun>)>) {
    let p = ease::smooth(clock.progress(0.0, 5.0));
    // the key light: low and from the left, sweeping round behind the ink and up, so the grain
    // shows raking and the wet ink's tops catch it
    let az = (-50.0f32 - p * 120.0).to_radians();
    let el = (7.0f32 + p * 25.0).to_radians();
    let dir = Vec3::new(az.sin() * el.cos(), el.sin(), az.cos() * el.cos());
    for mut t in &mut sun {
        *t = Transform::from_translation(dir * 12.0).looking_at(Vec3::ZERO, Vec3::Y);
    }
    // the camera drifts sideways and settles
    let back = intro::distance_to_fit(intro::logo_size(STUDIO).x as f32 * BLOCK);
    for mut t in &mut cam {
        let x = (-1.2 + p * 2.4) * 1.0;
        *t = Transform::from_xyz(x, 7.5 - p * 1.0, back * 1.4 - p * 1.5).looking_at(Vec3::new(0.0, 0.0, 2.2), Vec3::Y);
    }
}

fn update_time(clock: Res<IntroClock>, mats: Option<Res<Mats>>, mut papers: ResMut<Assets<PaperMaterial>>) {
    let Some(mats) = mats else { return };
    for h in &mats.0 {
        if let Some(mut m) = papers.get_mut(h) {
            paper::set_time(&mut m, clock.t);
        }
    }
}
