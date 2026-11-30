//! The intro lab's template (docs/design/studio-intro.md): not a candidate, the smallest intro
//! that shows how the harness is used. The wordmark's blocks drop onto paper one column at a
//! time, with a thud, and the red dot that ends the logo drops last. Copy it to start a candidate.
//!
//! `cargo run --release -p vox-client --example intro_template`

use bevy::prelude::*;
use vox_client::intro::{self, BLOCK, Cues, IntroClock, Kit, STUDIO, colours, ease};

fn main() {
    intro::run(intro::Intro { name: "template", seconds: 3.0, background: colours::PAPER, build });
}

fn build(app: &mut App) {
    app.add_systems(Startup, setup).add_systems(Update, drop_blocks);
}

/// One block of the wordmark, and where it comes to rest.
#[derive(Component)]
struct Letter {
    rest: Vec3,
    /// when it starts to fall, seconds
    starts: f32,
}

fn setup(mut commands: Commands, mut kit: ResMut<Kit>, mut materials: ResMut<Assets<StandardMaterial>>, mut cues: ResMut<Cues>) {
    // the camera looks at the wordmark, centred on the origin, from a little above
    // the whole logo (word and dot) is centred and framed, not the word alone
    let size = intro::logo_size(STUDIO);
    let back = intro::distance_to_fit(size.x as f32 * BLOCK);
    commands.spawn((Camera3d::default(), Transform::from_xyz(0.0, 1.5, back).looking_at(Vec3::new(0.0, 0.9, 0.0), Vec3::Y)));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(3.0, 8.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 600.0, ..default() });

    // the paper: one big flat block under everything
    commands.spawn((
        Mesh3d(kit.cube.clone()),
        MeshMaterial3d(kit.material(&mut materials, colours::PAPER)),
        Transform::from_xyz(0.0, -BLOCK * 0.5, 0.0).with_scale(Vec3::new(200.0, 1.0, 200.0)),
    ));

    for c in intro::wordmark(STUDIO) {
        // the word stands upright on the paper, centred left to right
        let cell = IVec3::new(c.x - size.x / 2, c.y, 0);
        let starts = 0.2 + c.x as f32 * 0.025;
        commands.spawn((kit.block(&mut materials, colours::INK, intro::cell_centre(cell)), Letter { rest: intro::cell_centre(cell), starts }));
    }
    for c in intro::logo_dot(STUDIO) {
        let cell = IVec3::new(c.x - size.x / 2, c.y, 0);
        commands.spawn((kit.block(&mut materials, colours::VERMILION, intro::cell_centre(cell)), Letter { rest: intro::cell_centre(cell), starts: 2.0 }));
    }
    // the first letter lands with a thud; a knock as the dot lands
    cues.at(0.2, "sounds/thud.wav");
    cues.at_volume(2.3, "sounds/knock.wav", 0.8);
}

fn drop_blocks(clock: Res<IntroClock>, mut letters: Query<(&Letter, &mut Transform)>) {
    for (l, mut t) in &mut letters {
        let p = clock.progress(l.starts, l.starts + 0.6);
        t.translation = l.rest + Vec3::Y * (1.0 - ease::out_bounce(p)) * 4.0;
    }
}
