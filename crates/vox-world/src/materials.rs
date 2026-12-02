//! Block material arrays: a block pack's maps (colour, normal, height, roughness, glow) as one
//! texture array each, one layer per material, read from the KTX2 files `ctt` writes
//! (`docs/design/block-catalogue.md` section 5, `block-catalogue-spike-encoder.md`). This module
//! decodes one such file. The pack names, the layer index and the format choice follow in P2.

use bevy::{
    asset::RenderAssetUsages,
    image::{CompressedImageFormats, Image, ImageAddressMode, ImageSampler, ImageSamplerDescriptor, ImageType},
    render::render_resource::{TextureViewDescriptor, TextureViewDimension},
};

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by `ctt`: R8G8B8A8 sRGB, two layers, four mip levels, 8 by 8, Zstandard.
    const ARRAY2: &[u8] = include_bytes!("../testdata/array2.ktx2");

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
    fn garbage_is_an_error() {
        let junk = b"this is not a KTX2 file, only some bytes";
        assert!(decode_array(junk, CompressedImageFormats::NONE, true).is_err());
    }
}
