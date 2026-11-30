//! Demo of the Nebula shader (`intro_fx/nebula.rs`, docs/design/studio-intro.md), as the Big bang
//! intro would use it: black for 0.4 s, then a flash at the origin (an emissive block that swells
//! and fades, and the shader's flash light that spikes and decays) lights dim gas that rises to a
//! backdrop and fades back for the word. The camera pushes in slowly like Big bang's.
//!
//! `tools/dev/intro_lab.sh fx_nebula`

#[path = "intro_fx/nebula.rs"]
mod nebula;

use bevy::{camera::Hdr, post_process::bloom::Bloom, prelude::*};
use nebula::{NebulaMaterial, NebulaPlugin};
use vox_client::intro::{self, Intro, IntroClock, colours, ease};

const SECONDS: f32 = 5.0;
const FLASH_AT: f32 = 0.4;

#[derive(Resource)]
struct Handles(Handle<NebulaMaterial>);

#[derive(Component)]
struct FlashBlock;

fn main() {
    intro::run(Intro { name: "fx-nebula", seconds: SECONDS, background: Color::BLACK, build });
}

fn build(app: &mut App) {
    app.add_plugins(NebulaPlugin).add_systems(Startup, setup).add_systems(Update, (animate, move_camera));
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut nebulas: ResMut<Assets<NebulaMaterial>>, mut std: ResMut<Assets<StandardMaterial>>) {
    commands.spawn((Camera3d::default(), Hdr, Bloom::NATURAL, Transform::from_xyz(0.0, 0.0, 24.0).looking_at(Vec3::ZERO, Vec3::Y)));
    let mut m = NebulaMaterial::new(colours::VERMILION, colours::STEEL, 0.37);
    m.params.z = 1.0;
    let handle = nebula::spawn_nebula(&mut commands, &mut meshes, &mut nebulas, m);
    commands.insert_resource(Handles(handle));
    let c = colours::PAPER.to_linear();
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(std.add(StandardMaterial {
            base_color: colours::PAPER,
            emissive: LinearRgba::new(c.red * 8.0, c.green * 8.0, c.blue * 8.0, 1.0),
            unlit: true,
            ..default()
        })),
        Transform::from_scale(Vec3::ZERO),
        FlashBlock,
    ));
}

fn animate(clock: Res<IntroClock>, handles: Res<Handles>, mut nebulas: ResMut<Assets<NebulaMaterial>>, mut flash: Query<&mut Transform, With<FlashBlock>>) {
    let t = clock.t;
    // the flash: swells then fades over about 0.8 s
    let since = (t - FLASH_AT).max(0.0);
    let on = if t >= FLASH_AT { 1.0 } else { 0.0 };
    let spike = on * (-since * 1.6).exp();
    let size = on * ease::out_cubic((since / 0.25).min(1.0)) * (1.0 - ease::smooth(((since - 0.2) / 0.7).clamp(0.0, 1.0)));
    for mut tr in &mut flash {
        tr.scale = Vec3::splat(size * 1.2);
    }
    let rise = ease::smooth(clock.progress(FLASH_AT, 3.0));
    let fade = ease::smooth(clock.progress(3.0, 5.0));
    let brightness = 0.35 * rise * (1.0 - fade) + 0.15 * rise * fade;
    if let Some(mut m) = nebulas.get_mut(&handles.0) {
        m.params.y = brightness;
        // stronger than Big bang uses (1.5): the demo shows off how the flash lights the gas
        m.flash = Vec4::new(0.0, 0.0, 0.0, spike * 6.0);
    }
}

fn move_camera(clock: Res<IntroClock>, mut camera: Query<&mut Transform, With<Camera3d>>) {
    let z = 24.0 + (12.0 - 24.0) * ease::smooth(clock.progress(0.0, 4.2));
    for mut tr in &mut camera {
        *tr = Transform::from_xyz(0.0, 0.0, z).looking_at(Vec3::ZERO, Vec3::Y);
    }
}
