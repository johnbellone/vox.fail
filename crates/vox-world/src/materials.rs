//! Block material arrays and the material index. A block pack's maps (colour, normal, height,
//! roughness, glow) are one texture array each, one layer per material, read from the KTX2 files
//! `ctt` writes (`docs/design/block-catalogue.md` section 5, `block-catalogue-spike-encoder.md`).
//! `decode_array` decodes one such file. `MaterialIndex` reads `data/materials.json`: one row per
//! material slot, with its array layer and how it looks. The pack names, the format choice and
//! the rendering follow in P2.

use bevy::{
    asset::RenderAssetUsages,
    image::{CompressedImageFormats, Image, ImageAddressMode, ImageSampler, ImageSamplerDescriptor, ImageType},
    render::render_resource::{TextureViewDescriptor, TextureViewDimension},
};
use serde::Deserialize;

/// The most material slots one array holds: wgpu's default `max_texture_array_layers`.
pub const MAX_ROWS: usize = 256;

fn one() -> f32 {
    1.0
}
fn white() -> [f32; 3] {
    [1.0; 3]
}

/// One row of `data/materials.json`: a material slot, its array layer and its look. A missing
/// field takes the default of `blocks::BlockDef`: bump 1, tint white, the rest 0.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct MaterialRow {
    pub name: String,
    pub layer: u32,
    #[serde(default = "white")]
    pub tint: [f32; 3],
    #[serde(default = "one")]
    pub bump: f32,
    #[serde(default)]
    pub relief: f32,
    #[serde(default)]
    pub soak: f32,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default)]
    pub glow: f32,
    /// the average colour in linear light (the far field's colour)
    #[serde(default)]
    pub average: [f32; 3],
}

impl MaterialRow {
    fn is_finite(&self) -> bool {
        [self.bump, self.relief, self.soak, self.metallic, self.glow].iter().all(|v| v.is_finite())
            && self.tint.iter().chain(&self.average).all(|v| v.is_finite())
    }
}

#[derive(Deserialize)]
struct IndexFile {
    version: u32,
    materials: Vec<MaterialRow>,
}

/// The material index: row `n` is the material in layer `n` of every array in the pack.
#[derive(Clone, Debug)]
pub struct MaterialIndex {
    rows: Vec<MaterialRow>,
}

impl MaterialIndex {
    /// Reads an index. Refuses anything it cannot use: another version, more than `MAX_ROWS`
    /// rows, a layer that is not its position, a name twice, or a value that is not finite. The
    /// file comes from a pack, which is untrusted, so each check is needed.
    pub fn parse(text: &str) -> Result<MaterialIndex, String> {
        let f: IndexFile = serde_json::from_str(text).map_err(|e| format!("materials: {e}"))?;
        if f.version != 1 {
            return Err(format!("materials: version {} (this reader reads 1)", f.version));
        }
        if f.materials.len() > MAX_ROWS {
            return Err(format!("materials: {} rows, at most {MAX_ROWS}", f.materials.len()));
        }
        for (i, row) in f.materials.iter().enumerate() {
            if row.layer as usize != i {
                return Err(format!("materials: {} is row {i} but its layer is {}", row.name, row.layer));
            }
            if f.materials[..i].iter().any(|o| o.name == row.name) {
                return Err(format!("materials: the name {} is used twice", row.name));
            }
            if !row.is_finite() {
                return Err(format!("materials: {} has a value that is not finite", row.name));
            }
        }
        Ok(MaterialIndex { rows: f.materials })
    }

    pub fn rows(&self) -> &[MaterialRow] {
        &self.rows
    }

    /// The slot (array layer) of a material, by name.
    pub fn slot(&self, name: &str) -> Option<u32> {
        self.rows.iter().position(|r| r.name == name).map(|i| i as u32)
    }

    pub fn row(&self, slot: u32) -> Option<&MaterialRow> {
        self.rows.get(slot as usize)
    }
}

/// Decodes a KTX2 file as a texture array for a `2d_array` binding (`BlockExt`).
///
/// `supported` is the GPU's compressed formats (`CompressedImageFormatSupport` in the main world,
/// set by the render plugin). `srgb` is passed to Bevy's loader, which uses it for ASTC only
/// (the spike's notes); BC and raw formats take their format from the file.
pub fn decode_array(bytes: &[u8], supported: CompressedImageFormats, srgb: bool) -> Result<Image, String> {
    // Repeat addressing: a face's texture continues across the block, and merged faces rely on
    // it (the UV is a function of position, not of the face's corner).
    let sampler = ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    };
    let mut image = Image::from_buffer(
        bytes,
        ImageType::Extension("ktx2"),
        supported,
        srgb,
        ImageSampler::Descriptor(sampler),
        RenderAssetUsages::default(),
    )
    .map_err(|e| format!("ktx2 array: {e}"))?;
    // A file with layerCount 0 is one layer (Bevy reads it as `max(1)`), and Bevy then leaves the
    // view's dimension unset, so the view is a plain 2D one. A `2d_array` binding needs a
    // `2d_array` view, so set it for one layer as well as for several (Bevy sets it for two or
    // more by itself).
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    Ok(image)
}

/// The format a pack's files are built in, as the name in their file names (`colour.256.bc.ktx2`).
/// `Raw` is the uncompressed fallback that every GPU reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackFormat {
    /// BCn: BC7 for colour and data, BC5 for normals
    Bc,
    /// ASTC 4x4
    Astc,
    /// uncompressed RGBA8 (RG8 for normals)
    Raw,
}

impl PackFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PackFormat::Bc => "bc",
            PackFormat::Astc => "astc",
            PackFormat::Raw => "raw",
        }
    }
}

/// The best format the GPU reads: `bc`, then `astc`, else `raw`. The design also lists `etc2`
/// (`block-catalogue.md`, section 5), but no ETC2 pack is built, so a GPU that reads only ETC2
/// takes `raw`. Only the flags for BC and ASTC are checked; the rest of the support set is not
/// used here.
pub fn pick_format(s: CompressedImageFormats) -> PackFormat {
    if s.contains(CompressedImageFormats::BC) {
        PackFormat::Bc
    } else if s.contains(CompressedImageFormats::ASTC_LDR) {
        PackFormat::Astc
    } else {
        PackFormat::Raw
    }
}

/// The texture sizes a pack comes in, in pixels. 128 is the fallback that is always in git.
pub const SIZES: [u32; 4] = [128, 256, 512, 1024];

/// The nearest size in [`SIZES`] not above `px`, and never below 128.
pub fn clamp_px(px: u32) -> u32 {
    SIZES.iter().rev().copied().find(|&s| s <= px).unwrap_or(SIZES[0])
}

/// The size a pack is drawn at in `fmt`. Raw (a GPU without BC or ASTC, such as Firefox's WebGPU)
/// stores three to four bytes a texel where BC and ASTC store about one, so raw packs are built only
/// at 128 and 256 (block-catalogue.md section 4; the raw set is about 131 MB at 256 and 33 MB at
/// 128, section 2): the browser draws raw at 128 ("Firefox and mobile 128", section 5), and a
/// native GPU without BC, which is rare, at most 256.
pub fn effective_px(px: u32, fmt: PackFormat) -> u32 {
    effective_px_on(px, fmt, cfg!(target_arch = "wasm32"))
}

/// [`effective_px`] with the platform given, so both cases are tested on any target.
fn effective_px_on(px: u32, fmt: PackFormat, browser: bool) -> u32 {
    let px = clamp_px(px);
    match fmt {
        PackFormat::Raw if browser => SIZES[0],
        PackFormat::Raw => px.min(SIZES[1]),
        PackFormat::Bc | PackFormat::Astc => px,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by `ctt`: R8G8B8A8 sRGB, two layers, four mip levels, 8 by 8, Zstandard.
    const ARRAY2: &[u8] = include_bytes!("../testdata/array2.ktx2");

    /// Made by `tools/assets/build_materials.py` from the P1.9 fixture: three rows.
    const FIXTURE: &str = include_str!("../testdata/materials/materials.json");

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn reads_the_fixture_index() {
        let idx = MaterialIndex::parse(FIXTURE).expect("fixture parses");
        assert_eq!(idx.rows().len(), 3);
        assert_eq!(idx.slot("fix_stone"), Some(0));
        assert_eq!(idx.slot("fix_wood"), Some(1));
        assert_eq!(idx.slot("fix_glow"), Some(2));
        assert_eq!(idx.slot("fix_missing"), None);
        let wood = idx.row(1).expect("slot 1");
        assert_eq!(wood.name, "fix_wood");
        assert!(wood.tint.iter().zip([0.8, 0.6, 0.4]).all(|(a, b)| approx(*a, b)), "{:?}", wood.tint);
        assert!(approx(wood.metallic, 0.1));
        assert!(approx(idx.row(2).expect("slot 2").glow, 2.0));
        assert!(idx.row(3).is_none());
    }

    #[test]
    fn missing_fields_take_block_defaults() {
        let text = r#"{"version": 1, "materials": [{"name": "plain", "layer": 0}]}"#;
        let idx = MaterialIndex::parse(text).expect("parses");
        let row = idx.row(0).expect("slot 0");
        assert_eq!(row.tint, [1.0; 3]);
        assert_eq!(row.bump, 1.0);
        assert_eq!((row.relief, row.soak, row.metallic, row.glow), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn refuses_another_version() {
        let text = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        let err = MaterialIndex::parse(&text).unwrap_err();
        assert!(err.contains("version 2"), "{err}");
    }

    #[test]
    fn refuses_a_value_that_is_not_finite() {
        // 1e39 is a finite f64 but overflows the f32 field to infinity
        let text = FIXTURE.replace("\"glow\": 2.0", "\"glow\": 1e39");
        let err = MaterialIndex::parse(&text).unwrap_err();
        assert!(err.contains("not finite"), "{err}");
        // 1e999 is out of range for the number reader itself
        let text = FIXTURE.replace("\"glow\": 2.0", "\"glow\": 1e999");
        assert!(MaterialIndex::parse(&text).is_err());
    }

    #[test]
    fn refuses_a_duplicate_name() {
        let text = FIXTURE.replace("\"name\": \"fix_wood\"", "\"name\": \"fix_stone\"");
        let err = MaterialIndex::parse(&text).unwrap_err();
        assert!(err.contains("used twice"), "{err}");
    }

    #[test]
    fn refuses_a_layer_gap() {
        let text = FIXTURE.replace("\"layer\": 2", "\"layer\": 3");
        let err = MaterialIndex::parse(&text).unwrap_err();
        assert!(err.contains("layer is 3"), "{err}");
    }

    #[test]
    fn caps_the_rows_at_256() {
        let rows = |n: usize| -> String {
            let r: Vec<String> = (0..n).map(|i| format!(r#"{{"name": "m{i}", "layer": {i}}}"#)).collect();
            format!(r#"{{"version": 1, "materials": [{}]}}"#, r.join(","))
        };
        assert_eq!(MaterialIndex::parse(&rows(MAX_ROWS)).expect("256 rows").rows().len(), MAX_ROWS);
        assert!(MaterialIndex::parse(&rows(MAX_ROWS + 1)).is_err());
    }

    #[test]
    fn decodes_two_layer_array() {
        let image = decode_array(ARRAY2, CompressedImageFormats::NONE, true).expect("array2.ktx2 decodes");
        let size = image.texture_descriptor.size;
        assert_eq!((size.width, size.height, size.depth_or_array_layers), (8, 8, 2));
        assert_eq!(image.texture_descriptor.mip_level_count, 4);
        let view = image.texture_view_descriptor.as_ref().and_then(|v| v.dimension);
        assert_eq!(view, Some(TextureViewDimension::D2Array));
    }

    #[test]
    fn format_order_is_bc_then_astc_then_raw() {
        let bc = CompressedImageFormats::BC;
        let astc = CompressedImageFormats::ASTC_LDR;
        let etc2 = CompressedImageFormats::ETC2;
        assert_eq!(pick_format(bc | astc | etc2), PackFormat::Bc);
        assert_eq!(pick_format(bc), PackFormat::Bc);
        assert_eq!(pick_format(astc | etc2), PackFormat::Astc);
        assert_eq!(pick_format(astc), PackFormat::Astc);
        // no ETC2 pack is built, so an ETC2-only GPU reads the raw set
        assert_eq!(pick_format(etc2), PackFormat::Raw);
        assert_eq!(pick_format(CompressedImageFormats::NONE), PackFormat::Raw);
    }

    #[test]
    fn format_names_are_the_file_name_tags() {
        assert_eq!(PackFormat::Bc.as_str(), "bc");
        assert_eq!(PackFormat::Astc.as_str(), "astc");
        assert_eq!(PackFormat::Raw.as_str(), "raw");
    }

    #[test]
    fn size_clamps_to_the_nearest_size_not_above() {
        assert_eq!(SIZES, [128, 256, 512, 1024]);
        assert_eq!(clamp_px(700), 512);
        assert_eq!(clamp_px(512), 512);
        assert_eq!(clamp_px(511), 256);
        assert_eq!(clamp_px(256), 256);
        assert_eq!(clamp_px(255), 128);
        assert_eq!(clamp_px(5000), 1024);
        assert_eq!(clamp_px(1024), 1024);
        assert_eq!(clamp_px(50), 128, "never below 128");
        assert_eq!(clamp_px(0), 128);
    }

    #[test]
    fn raw_is_128_in_the_browser_and_at_most_256_natively() {
        assert_eq!(effective_px_on(1024, PackFormat::Raw, true), 128);
        assert_eq!(effective_px_on(256, PackFormat::Raw, true), 128);
        assert_eq!(effective_px_on(512, PackFormat::Raw, false), 256);
        assert_eq!(effective_px_on(256, PackFormat::Raw, false), 256);
        assert_eq!(effective_px_on(50, PackFormat::Raw, false), 128);
        assert_eq!(effective_px_on(512, PackFormat::Bc, true), 512);
        assert_eq!(effective_px_on(1024, PackFormat::Astc, false), 1024);
        assert_eq!(effective_px_on(700, PackFormat::Astc, true), 512);
    }

    #[test]
    fn garbage_is_an_error() {
        let junk = b"this is not a KTX2 file, only some bytes";
        assert!(decode_array(junk, CompressedImageFormats::NONE, true).is_err());
    }
}
