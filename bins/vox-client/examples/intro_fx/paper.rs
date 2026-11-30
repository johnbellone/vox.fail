//! Paper and ink for the studio intros (docs/design/studio-intro.md, "Shaders"): a material that
//! makes a flat colour read as paper (a fibre grain, a faint tooth) or as wet ink (a glossy skin
//! with fine ripples that drift), and lets a print be pressed into the paper (a deboss, from a
//! small height image of the logo's cells). Everything is made in the shader from the world
//! position, so there are no texture files; the only image is the deboss height map, built in
//! code ([`deboss_texture`]).
//!
//! The shader (`assets/shaders/intro_paper.wesl`) animates only from [`PaperExt::time`], which the
//! example sets from `IntroClock::t` each frame ([`set_time`]), never from Bevy's own clock, so
//! a recording repeats exactly.
//!
//! Use: add [`PaperPlugin`], make materials with [`paper`] and [`ink`] (a `MeshMaterial3d`), and
//! for a print give the paper [`PaperExt::with_deboss`].

use bevy::{
    asset::RenderAssetUsages,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialPlugin},
    prelude::*,
    reflect::Reflect,
    render::render_resource::{AsBindGroup, Extent3d, TextureDimension, TextureFormat},
    shader::ShaderRef,
};
use vox_client::intro::BLOCK;

/// Pixels of the deboss image per cell.
pub const DEBOSS_PX: i32 = 8;
/// Empty pixels around the cells in the deboss image, so the soft edges fit.
pub const DEBOSS_PAD: i32 = 3;

pub type PaperMaterial = ExtendedMaterial<StandardMaterial, PaperExt>;

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct PaperExt {
    /// x: mode (0 paper, 1 ink), y: grain scale (features a metre divides into), z: grain
    /// strength (how far the normal tilts), w: ripple strength (ink)
    #[uniform(100)]
    pub params: Vec4,
    /// x: seconds from `IntroClock::t` (the shader's only clock)
    #[uniform(101)]
    pub time: Vec4,
    /// the deboss rectangle on the ground, in metres: x0, z0, x1, z1 (z0 is the print's top edge)
    #[uniform(102)]
    pub deboss_rect: Vec4,
    /// x: depth in metres (0: no deboss), y: 1 when `deboss` is a real height image
    #[uniform(103)]
    pub deboss_params: Vec4,
    /// height of the print, 0 flat to 1 pressed deepest (R8, linear, clamped)
    #[texture(104)]
    #[sampler(105)]
    pub deboss: Handle<Image>,
}

impl MaterialExtension for PaperExt {
    fn fragment_shader() -> ShaderRef {
        "shaders/intro_paper.wesl".into()
    }
}

impl PaperExt {
    /// Presses a print into this surface: `rect` is where it lies (see [`deboss_rect`]), `depth`
    /// how deep in metres, `height` from [`deboss_texture`].
    #[allow(dead_code)] // a library for the other intros; the demo uses set_deboss
    pub fn with_deboss(mut self, rect: Vec4, depth: f32, height: Handle<Image>) -> Self {
        self.set_deboss(rect, depth, height);
        self
    }

    /// As [`PaperExt::with_deboss`], on an existing material.
    pub fn set_deboss(&mut self, rect: Vec4, depth: f32, height: Handle<Image>) {
        self.deboss_rect = rect;
        self.deboss_params = Vec4::new(depth, 1.0, 0.0, 0.0);
        self.deboss = height;
    }
}

/// Adds the material to the app.
pub struct PaperPlugin;

impl Plugin for PaperPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<PaperMaterial>::default());
    }
}

fn ext(mode: f32, scale: f32, strength: f32, ripple: f32) -> PaperExt {
    PaperExt {
        params: Vec4::new(mode, scale, strength, ripple),
        time: Vec4::ZERO,
        deboss_rect: Vec4::ZERO,
        deboss_params: Vec4::ZERO,
        deboss: Handle::default(),
    }
}

/// Paper of this colour: matte, with fibres and a little tooth.
pub fn paper(base: Color) -> PaperMaterial {
    ExtendedMaterial {
        base: StandardMaterial { base_color: base, perceptual_roughness: 0.85, reflectance: 0.2, ..default() },
        extension: ext(0.0, 14.0, 0.12, 0.0),
    }
}

/// Wet ink of this colour: glossy, with fine ripples. Vertex colours (a [`cells_mesh`]) tint it
/// like any standard material, so give it white to colour by vertex.
///
/// [`cells_mesh`]: vox_client::intro::cells_mesh
pub fn ink(base: Color) -> PaperMaterial {
    ExtendedMaterial {
        base: StandardMaterial { base_color: base, perceptual_roughness: 0.14, reflectance: 0.25, ..default() },
        extension: ext(1.0, 22.0, 0.0, 0.12),
    }
}

/// Sets the shader's clock (seconds, `IntroClock::t`).
pub fn set_time(material: &mut PaperMaterial, t: f32) {
    material.extension.time.x = t;
}

/// The rectangle, in metres on the ground (x0, z0, x1, z1), that a [`deboss_texture`] of `size`
/// cells covers when the print's centre is at `centre` (x, z). The cell row at the top of the
/// image (the highest y) lies at the smaller z, so the print reads upright from a camera at +z.
pub fn deboss_rect(size: IVec2, centre: Vec2) -> Vec4 {
    let w = (size.x * DEBOSS_PX + 2 * DEBOSS_PAD) as f32 / DEBOSS_PX as f32 * BLOCK;
    let h = (size.y * DEBOSS_PX + 2 * DEBOSS_PAD) as f32 / DEBOSS_PX as f32 * BLOCK;
    Vec4::new(centre.x - w * 0.5, centre.y - h * 0.5, centre.x + w * 0.5, centre.y + h * 0.5)
}

/// A height image of `cells` (x right, y up, inside `size`): each cell [`DEBOSS_PX`] pixels
/// square with [`DEBOSS_PAD`] empty pixels around, softened by about two pixels so the edges
/// bevel. R8, linear filtering, clamp to edge.
pub fn deboss_texture(images: &mut Assets<Image>, cells: &[IVec2], size: IVec2) -> Handle<Image> {
    let w = (size.x * DEBOSS_PX + 2 * DEBOSS_PAD) as usize;
    let h = (size.y * DEBOSS_PX + 2 * DEBOSS_PAD) as usize;
    let mut a = vec![0.0f32; w * h];
    for c in cells {
        if c.x < 0 || c.y < 0 || c.x >= size.x || c.y >= size.y {
            continue;
        }
        let x0 = (c.x * DEBOSS_PX + DEBOSS_PAD) as usize;
        // image row 0 is the top of the print
        let y0 = ((size.y - 1 - c.y) * DEBOSS_PX + DEBOSS_PAD) as usize;
        for y in y0..y0 + DEBOSS_PX as usize {
            for x in x0..x0 + DEBOSS_PX as usize {
                a[y * w + x] = 1.0;
            }
        }
    }
    // two box blurs of radius 1 (three taps, separable): a soft edge about two pixels wide
    for _ in 0..2 {
        let mut b = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let l = a[y * w + x.saturating_sub(1)];
                let r = a[y * w + (x + 1).min(w - 1)];
                b[y * w + x] = (l + a[y * w + x] + r) / 3.0;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let u = b[y.saturating_sub(1) * w + x];
                let d = b[(y + 1).min(h - 1) * w + x];
                a[y * w + x] = (u + b[y * w + x] + d) / 3.0;
            }
        }
    }
    let data: Vec<u8> = a.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    let mut image = Image::new(
        Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    // linear filtering, clamped (the sampler's defaults are explicit here so they stay so)
    image.sampler = bevy::image::ImageSampler::linear();
    images.add(image)
}
