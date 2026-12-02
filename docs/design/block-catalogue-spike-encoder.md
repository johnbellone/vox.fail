# Spike: the KTX2 encoder for block packs (step P1.6)

Status: run by the lead on 2026-12-01 (x86_64 Linux). Part of
[block-catalogue.md](block-catalogue.md), section 4 "Packs".

## Decision

**`ctt` 0.6.1** (Compressed Texture Tool, <https://github.com/cwfitzgerald/ctt>, MIT or Apache-2.0;
the same library behind Bevy 0.20.1's `compressed_image_saver`) encodes every pack. One tool does
BC7, BC5, BC4, ASTC 4x4 and the uncompressed formats; takes several inputs as the layers of one
array texture (argv order = layer order); generates mips; and writes KTX2 with Zstandard
supercompression. Prebuilt command-line binaries exist for Linux, macOS and Windows (x86_64 and
aarch64). **KTX-Software 4.4.2** (`ktx`, Apache-2.0) is used only to check what `ctt` wrote
(`ktx validate`, `ktx info`): its `ktx create` encodes ASTC and Basis but not BCn, so it cannot be
the one encoder.

`basisu` is not used: Basis Universal cannot be transcoded in our wasm32 build (bevy issue
#17657; see block-catalogue.md section 2).

## Install (not in the repository; the build looks for `ctt` on the `PATH` or `$CTT`)

```bash
curl -LO https://github.com/cwfitzgerald/ctt/releases/download/v0.6.1/ctt-cli-x86_64-unknown-linux-gnu-v0.6.1.tar.gz
tar xzf ctt-cli-x86_64-unknown-linux-gnu-v0.6.1.tar.gz && chmod +x ctt-cli-*/ctt
```

## Commands and sizes

Input: the 512 px maps of ambientCG `Rock030` (CC0), made by `build_materials.py maps`. Every
output has 10 mip levels and Zstandard (`--zstd`, level 3). `ktx validate` passed on every file.

command: ctt -f bc7 --output-color-space srgb --mipmap --zstd -o c_bc7.ktx2 512/colour.png
bytes: 320512 (BC7 sRGB colour, one layer)
command: ctt -f bc5 --input-color-space linear --mipmap --zstd -o n_bc5.ktx2 512/normal.png
bytes: 350077 (BC5 normal, one layer)
command: ctt -f bc4 --input-color-space linear --mipmap --zstd -o h_bc4.ktx2 512/height.png
bytes: 165661 (BC4 height, one layer)
command: ctt -f astc_4x4 --output-color-space srgb --mipmap --zstd -o c_astc.ktx2 512/colour.png
bytes: 340343 (ASTC 4x4 sRGB colour, one layer)
command: ctt -f bc7 --output-color-space srgb --mipmap --zstd -o arr_bc7.ktx2 512/colour.png 512/colour.png
bytes: 329151 (BC7 two-layer array, all mips; the same layer twice, so Zstandard shares most of it)
command: ctt -f r8g8b8a8_unorm --output-color-space srgb --mipmap --zstd -o c_raw.ktx2 512/colour.png
bytes: 787832 (raw RGBA8 sRGB colour)
command: ctt -f r8g8_unorm --mipmap --zstd -o n_raw.ktx2 512/normal.png
bytes: 649734 (raw RG8 normal)
command: ctt -f r8_unorm --mipmap --zstd -o h_raw.ktx2 512/height.png
bytes: 248569 (raw R8 height)

Notes: the sRGB raw format is asked for as `r8g8b8a8_unorm` with `--output-color-space srgb`
(`ctt` refuses `rgba8unorm-srgb` and `r8g8b8a8_srgb` as names); `ktx info` shows
`VK_FORMAT_R8G8B8A8_SRGB`. Maps that are data, not colour (normal, height, roughness), are encoded
with `--input-color-space linear`.

## Does Bevy read them?

A scratch program on `bevy_image` 0.20.1 (features `ktx2`, `zstd_rust`: the pure-Rust Zstandard
decoder our wasm32 build uses) loaded every file above with `Image::from_buffer`:

| file | Bevy format | layers | mips |
| --- | --- | --- | --- |
| arr_bc7 | Bc7RgbaUnormSrgb | 2 | 10 |
| c_astc | Astc 4x4 UnormSrgb | 1 | 10 |
| c_bc7 | Bc7RgbaUnormSrgb | 1 | 10 |
| c_raw | Rgba8UnormSrgb | 1 | 10 |
| h_bc4 | Bc4RUnorm | 1 | 10 |
| h_raw | R8Unorm | 1 | 10 |
| n_bc5 | Bc5RgUnorm | 1 | 10 |
| n_raw | Rg8Unorm | 1 | 10 |

bevy-reads: yes

Not yet shown (P2.1 does it on the GPU): binding such an array to `BlockExt` and sampling it in
WebGPU.

## Notes for P2 (checked after P1.7's review)

- A pack with **one** input (a single glowing material, or a one-material fixture) is written as a
  plain 2D texture: `ktx info` shows `layerCount: 0`. Two or more inputs give an array
  (`layerCount: 2`). The engine treats 0 as one layer and always binds a `D2Array` view (a 2D
  texture with one layer can be viewed as an array).
- ASTC for data maps works: command: ctt -f astc_4x4 --input-color-space linear --mipmap --zstd
  -o n_astc.ktx2 512/normal.png gives `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` and passes `ktx validate`.
  But Bevy's `Image::from_buffer(.., is_srgb, ..)` picks the ASTC channel from its `is_srgb`
  argument (it read this file as `UnormSrgb` when passed `true`; BC4/BC5 ignore it). The engine
  must load the `normal` and `data` packs with `is_srgb = false` and only `colour` with `true`.
- The `data` map (R height, G roughness, B glow mask, A unused; block-catalogue.md, section 4) is
  one RGBA image, so it is encoded as BC7 with `--input-color-space linear` for `bc`, as
  `astc_4x4` with `--input-color-space linear` for `astc`, and as RGBA8 linear for `raw`. The spike
  ran BC7 on a colour map and ASTC, BC4, BC5 and raw with linear input; it did not encode a BC7
  linear or a `data` image itself.
