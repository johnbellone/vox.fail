# Block catalogue: texture memory and frame time

Step P9.3 of [block-catalogue.md](block-catalogue.md). Measured on 2026-12-02 by the lead, on one
machine: an AMD Radeon 890M (integrated, RADV, Mesa 26.3.1, Vulkan), 24 threads, Linux 7.3. One
integrated GPU says little about a phone or a discrete card; the browser was not measured.

## Texture memory

The catalogue's materials fill 79 array layers (148 materials: variants share their base's layer).
Each size has three arrays (colour, normal, data), each with 8 mip levels. The files are KTX2 with
zstd supercompression, so a file's size is what is downloaded, not what the GPU holds. On the GPU,
BC7, BC5 and ASTC 4×4 take one byte a texel; raw takes four (colour and data, RGBA8) or two
(normal, RG8). From those rules:

| Size | GPU memory, compressed (BC or ASTC) | GPU memory, raw | Download, BC | Download, ASTC | Download, raw |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 128 px | 4.9 MiB | 16.5 MiB | 4.0 MiB | 4.1 MiB | 8.0 MiB |
| 256 px | 19.8 MiB | 65.8 MiB | 15.4 MiB | 16.1 MiB | 31.2 MiB |
| 512 px | 79.0 MiB | (not built) | 60.7 MiB | 63.5 MiB | (not built) |
| 1024 px | 316.0 MiB | (not built) | 246.0 MiB | 257.8 MiB | (not built) |

Downloads are the sums of `bytes` in `build/materials/packs/packs.json` and
`build/materials/packs-raw/packs.json`. The device defaults (`crates/vox-world/src/detail.rs`) are
512 px on the desktop, 256 in the browser and 128 on a phone; raw is built at 256 and 128 only.

The largest single file is the 1024 px ASTC data array, 90,284,975 bytes. The local pack list's
size limit was 64 MiB, which refused the desktop's whole list (every size fell back to the atlas).
It now uses the pack format's own limit, 256 MiB natively and 128 MiB in the browser
(`vox_core::signed_pack::max_file_bytes`). That file is also over Cloudflare's 25 MiB Workers asset
limit, which does not apply: packs are served from R2.

## Frame time

The real client in measurement mode (`VOX_FRAME_LOG`, vsync off, 6 warm-up frames, then 600),
with the texture size set by `--far-tex <px>`, BC arrays, against a local server with the level
seeded fresh. "Opaque" is the GPU time of the main opaque pass (timestamp queries).

| View | Size | Frame median (ms) | Frame p95 (ms) | Opaque pass median (ms) |
| --- | ---: | ---: | ---: | ---: |
| yard, `goto:0:2:-10;look:0:-10` | 128 | 9.7 | 17.5 | 0.96 |
| | 256 | 16.7 | 17.4 | 1.13 |
| | 512 | 8.9 | 10.2 | 1.00 |
| | 1024 | 9.0 | 9.9 | 0.98 |
| Void, `goto:0:0:-22;look:0:-3` | 128 | 22.7 | 26.9 | 0.73 |
| | 256 | 22.9 | 26.7 | 0.74 |
| | 512 | 23.2 | 28.7 | 0.95 |
| | 1024 | 22.3 | 25.3 | 0.72 |

What this shows: the texture size does not set the frame time here. The opaque pass takes about
1 ms at every size, and the frame is spent elsewhere (the Void's 22 ms is the same at 128 and
1024). The yard's 256 px run (16.7 ms median) is an outlier of that one run, not a trend: 128,
512 and 1024 are all near 9 ms. A run of each view at each size is one sample; repeat runs vary by
a few milliseconds.

Not measured: remeshing cost with shapes (the `shapes` scene of `tools/dev/state_shots.sh` draws
without problems, but no timing was taken); the browser's 256 and 128 px; a discrete GPU; a phone.
