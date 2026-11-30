//! Nebula: a reusable material for the Machine Ink intros (docs/design/studio-intro.md,
//! "Shaders"). It draws dim volumetric gas by ray marching layered 3D noise
//! (`shaders/intro_nebula.wesl`) on a big sphere seen from inside: a few wispy clouds in two
//! tints, black between them, lit by a flash at a point. The caller animates `params.y` (the
//! overall brightness) and `flash.w` (the flash's intensity); `NebulaPlugin` feeds the intro's
//! own clock into `params.x`, so a recording repeats exactly.

use bevy::{
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError},
    shader::ShaderRef,
};
use vox_client::intro::IntroClock;

/// Radius of the sphere the gas is drawn on, metres: it must hold the camera.
pub const SPHERE_RADIUS: f32 = 60.0;

/// The nebula's material.
#[derive(Asset, AsBindGroup, TypePath, Debug, Clone)]
pub struct NebulaMaterial {
    /// x: time (seconds, set from the intro clock), y: overall brightness 0..1, z: density
    /// scale, w: seed
    #[uniform(0)]
    pub params: Vec4,
    /// xyz: the flash's world position, w: its intensity (0 = off)
    #[uniform(1)]
    pub flash: Vec4,
    /// The first gas colour (linear)
    #[uniform(2)]
    pub tint: Vec4,
    /// The second gas colour (linear)
    #[uniform(3)]
    pub tint2: Vec4,
}

impl NebulaMaterial {
    /// A nebula in two colours, off (brightness 0) until the example raises `params.y`.
    pub fn new(tint: Color, tint2: Color, seed: f32) -> Self {
        let (a, b) = (tint.to_linear(), tint2.to_linear());
        Self {
            params: Vec4::new(0.0, 0.0, 1.0, seed),
            flash: Vec4::new(0.0, 0.0, 0.0, 0.0),
            tint: Vec4::new(a.red, a.green, a.blue, 1.0),
            tint2: Vec4::new(b.red, b.green, b.blue, 1.0),
        }
    }
}

impl Material for NebulaMaterial {
    fn fragment_shader() -> ShaderRef {
        "shaders/intro_nebula.wesl".into()
    }
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }
    fn enable_prepass() -> bool {
        false
    }
    fn enable_shadows() -> bool {
        false
    }
    /// The camera is inside the sphere, so its back faces are the ones to draw.
    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None::<Face>;
        Ok(())
    }
}

/// Registers the material and copies the intro's clock into every nebula's `params.x`.
pub struct NebulaPlugin;

impl Plugin for NebulaPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<NebulaMaterial>::default()).add_systems(Update, tick);
    }
}

fn tick(clock: Res<IntroClock>, mut materials: ResMut<Assets<NebulaMaterial>>) {
    for (_, m) in materials.iter_mut() {
        m.params.x = clock.t;
    }
}

/// Spawn the sphere centred on the origin; returns the material's handle to animate.
pub fn spawn_nebula(commands: &mut Commands, meshes: &mut Assets<Mesh>, materials: &mut Assets<NebulaMaterial>, material: NebulaMaterial) -> Handle<NebulaMaterial> {
    let handle = materials.add(material);
    commands.spawn((
        Mesh3d(meshes.add(Sphere::new(SPHERE_RADIUS).mesh().uv(48, 24))),
        MeshMaterial3d(handle.clone()),
        Transform::IDENTITY,
    ));
    handle
}
