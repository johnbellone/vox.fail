//! Toon: a reusable cel-shaded material for the Machine Ink intros (docs/design/studio-intro.md,
//! "Shaders"). It quantises the light on a face into two or three flat tone bands and prints
//! halftone (Ben-Day) dots in the ink colour in the darker bands, in screen space
//! (`shaders/intro_toon.wesl`), so a block landscape reads as a printed comic panel. The caller
//! eases `base` and `params.z` (the halftone strength; 0 is plain flat colour); the shader never
//! reads the engine's clock, so a recording repeats exactly. Nothing in it moves by itself, so no
//! clock is passed in: a material changes only when the caller eases it, and a finished block's
//! material is never touched (with a thousand of them, re-sending each every frame would cost).

use bevy::{prelude::*, render::render_resource::AsBindGroup, shader::ShaderRef};
use vox_client::intro::colours;

/// The toon material: opaque, no specular.
#[derive(Asset, AsBindGroup, TypePath, Debug, Clone)]
pub struct ToonMaterial {
    /// The lit colour (linear)
    #[uniform(0)]
    pub base: Vec4,
    /// The dot colour (linear)
    #[uniform(1)]
    pub ink: Vec4,
    /// xyz: the direction towards the light (world space), w: unused
    #[uniform(2)]
    pub light: Vec4,
    /// x: dot cell size in pixels, y: tone bands (2 or 3), z: halftone strength 0..1, w: unused
    #[uniform(3)]
    pub params: Vec4,
}

/// The direction towards the light, shared by the example's sun and the material.
pub const LIGHT_DIR: Vec3 = Vec3::new(-0.45, 0.8, 0.5);

/// A toon material in `base`, with the halftone off (strength 0) until the caller raises it.
pub fn toon(base: Color) -> ToonMaterial {
    let b = base.to_linear();
    let i = colours::INK.to_linear();
    let l = LIGHT_DIR.normalize();
    ToonMaterial {
        base: Vec4::new(b.red, b.green, b.blue, 1.0),
        ink: Vec4::new(i.red, i.green, i.blue, 1.0),
        light: Vec4::new(l.x, l.y, l.z, 0.0),
        params: Vec4::new(5.0, 3.0, 0.0, 0.0),
    }
}

impl ToonMaterial {
    /// Sets `base` from a colour.
    pub fn set_base(&mut self, c: Color) {
        let l = c.to_linear();
        self.base = Vec4::new(l.red, l.green, l.blue, 1.0);
    }
}

impl Material for ToonMaterial {
    fn fragment_shader() -> ShaderRef {
        "shaders/intro_toon.wesl".into()
    }
    fn enable_shadows() -> bool {
        false
    }
}

/// Registers the material.
pub struct ToonPlugin;

impl Plugin for ToonPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<ToonMaterial>::default());
    }
}
