//! Liquid ink for the Machine Ink intros (docs/design/studio-intro.md, "Liquid ink"): a material
//! that ray marches up to 32 spheres joined smoothly (metaballs) inside a proxy box and shades
//! them as wet black ink (`assets/shaders/intro_liquid.wesl`).
//!
//! Use: add [`LiquidPlugin`], make a [`LiquidMaterial`], spawn its box with [`spawn_proxy`], and
//! each frame call [`LiquidMaterial::set_balls`] (through `Assets::get_mut`) with the balls and
//! [`fit_proxy`] on the box's transform with the AABB it returns. Time comes in as an argument
//! (the intro clock), never from the engine, so recordings repeat.

use bevy::{
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::render_resource::{AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError},
    mesh::MeshVertexBufferLayoutRef,
    shader::ShaderRef,
};

/// The most balls the shader joins.
pub const MAX_BALLS: usize = 32;

/// How far past the balls the box reaches, metres: the blend of two balls bulges a little
/// outside both.
const MARGIN: f32 = 0.1;

/// Liquid ink: metaballs ray marched inside a box.
#[derive(Asset, AsBindGroup, TypePath, Debug, Clone)]
pub struct LiquidMaterial {
    /// world-space centre (xyz) and radius (w) of each ball; radius 0 is unused
    #[uniform(0)]
    pub balls: [Vec4; MAX_BALLS],
    /// x: how many balls, y: smoothness k (metres), z: the intro clock (seconds)
    #[uniform(1)]
    pub params: Vec4,
    /// xyz: the direction towards the light
    #[uniform(2)]
    pub light: Vec4,
    /// the box's corners, world space (set by `set_balls`)
    #[uniform(3)]
    pub box_min: Vec4,
    #[uniform(4)]
    pub box_max: Vec4,
    /// xyz: body colour in linear light, w: blue-black translucency (see [`LiquidMaterial::INK`])
    #[uniform(5)]
    pub tint: Vec4,
}

impl LiquidMaterial {
    /// The default tint: wet black ink, a little blue showing through where it is thin.
    pub const INK: Vec4 = Vec4::new(0.0044, 0.0056, 0.0080, 1.0);

    /// This liquid in a body colour instead of ink (no blue-black showing through).
    #[allow(dead_code)] // used by the intros that pour coloured liquid, not the demo
    pub fn coloured(mut self, colour: Color) -> Self {
        let c = colour.to_linear();
        self.tint = Vec4::new(c.red, c.green, c.blue, 0.0);
        self
    }

    /// No balls yet; `toward_light` is the direction from the liquid to the light.
    pub fn new(toward_light: Vec3) -> Self {
        LiquidMaterial {
            balls: [Vec4::ZERO; MAX_BALLS],
            params: Vec4::new(0.0, 0.1, 0.0, 0.0),
            light: toward_light.normalize_or_zero().extend(0.0),
            box_min: Vec4::ZERO,
            box_max: Vec4::ZERO,
            tint: Self::INK,
        }
    }

    /// Sets the balls (at most [`MAX_BALLS`]; xyz centre, w radius), the blend `k` in metres and
    /// the clock `t`. Returns the box that encloses them (min, max), or `None` when none is left.
    pub fn set_balls(&mut self, balls: &[Vec4], k: f32, t: f32) -> Option<(Vec3, Vec3)> {
        self.balls = [Vec4::ZERO; MAX_BALLS];
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut n = 0;
        for b in balls.iter().filter(|b| b.w > 0.0).take(MAX_BALLS) {
            self.balls[n] = *b;
            n += 1;
            lo = lo.min(b.truncate() - Vec3::splat(b.w));
            hi = hi.max(b.truncate() + Vec3::splat(b.w));
        }
        self.params = Vec4::new(n as f32, k, t, 0.0);
        if n == 0 {
            return None;
        }
        let m = Vec3::splat(MARGIN.max(k * 0.3));
        self.box_min = (lo - m).extend(0.0);
        self.box_max = (hi + m).extend(0.0);
        Some((lo - m, hi + m))
    }
}

impl Material for LiquidMaterial {
    fn fragment_shader() -> ShaderRef {
        "shaders/intro_liquid.wesl".into()
    }
    // misses are discarded in the shader; hits are opaque
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Mask(0.5)
    }
    fn enable_prepass() -> bool {
        false
    }
    fn enable_shadows() -> bool {
        false
    }
    // both faces of the box are drawn, so the ray starts right with the camera inside it too
    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// Registers [`LiquidMaterial`].
pub struct LiquidPlugin;

impl Plugin for LiquidPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<LiquidMaterial>::default());
    }
}

/// Spawns the proxy box for `material` (hidden until [`fit_proxy`] is given a box). Returns the
/// box's entity and the material's handle.
pub fn spawn_proxy(commands: &mut Commands, meshes: &mut Assets<Mesh>, materials: &mut Assets<LiquidMaterial>, material: LiquidMaterial) -> (Entity, Handle<LiquidMaterial>) {
    let handle = materials.add(material);
    let entity = commands
        .spawn((Mesh3d(meshes.add(Cuboid::from_length(1.0))), MeshMaterial3d(handle.clone()), Transform::default(), Visibility::Hidden))
        .id();
    (entity, handle)
}

/// Fits the proxy box to `aabb` (from [`LiquidMaterial::set_balls`]); `None` hides it.
pub fn fit_proxy(transform: &mut Transform, visibility: &mut Visibility, aabb: Option<(Vec3, Vec3)>) {
    match aabb {
        Some((lo, hi)) => {
            transform.translation = (lo + hi) * 0.5;
            transform.scale = hi - lo;
            *visibility = Visibility::Inherited;
        }
        None => *visibility = Visibility::Hidden,
    }
}
