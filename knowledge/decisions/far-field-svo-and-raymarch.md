---
type: Decision
title: "Decision: Far Field as a Sparse Voxel Octree, Ray-Marched Through a 64-tree (Build Order and Tunables)"
description: "How the far-field octree, FarTile wire messages (protocol 11), mesh rings, 64-tree and the Bevy 0.20 ray-march pass are built, in what order, and which tunables differ per device profile."
tags: [decision, octree, ray-marching, lod, performance, wasm]
generated: { by: agent/mcp, at: "2026-11-29T03:33:48Z" }
status: stable
---

# Decision

Implements the far-field part of `architecture/chunk-streaming-design` (docs/design/chunk-streaming.md §5, §6) without the streaming of ordinary chunks (vox-cti.4, .7, .8 stay out of scope).

## Facts the plan rests on (read from the code, 2026-11-27)
- `vox_core::CHUNK = 32` blocks, `BLOCK_M = 0.25`, so a chunk is 8 m and a 256 m far tile is 1,024 blocks = 32 x 32 chunks wide. Chunks are dense `Vec<u16>` (64 KB) in `World { chunks: HashMap<ChunkKey, Chunk> }`.
- The client meshes chunk by chunk in `vox-world/client/chunks.rs::remesh` within `Detail::mesh_budget_ms` (nearest first, at least one chunk per frame), copying a 34^3 region and calling `blocks::mesh_cells(.., merge=true)` into `into_packed_mesh` (20-byte vertex, `BlockMaterial`).
- `vox_world::detail::{Profile, Detail}` (desktop / browser / mobile) already carries `view_m`, `lod_rings`, `echo_m`, `mesh_budget_ms`; the page sends the profile; `vox-client --detail` overrides.
- Fog is Bevy `DistanceFog` set in `outdoors.rs::update` from `SkyLook::visibility` (`FogFalloff::from_visibility` on earth, `from_visibility_squared` elsewhere); sky colours and sun come from `SkyLook`.
- Bevy 0.20.1 has no render graph nodes: rendering is the `Core3d` schedule with sets `Prepass, MainPass, EarlyPostProcess, PostProcess`; `main_opaque_pass_3d` then `main_transparent_pass_3d` are chained in `MainPass`. A custom pass is a system taking `ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, &ViewUniformOffset, ..)>`, `Res<PipelineCache>` and `RenderContext`, which begins its own render pass. `FullscreenMaterial` exists but is a colour-only post-process before tonemapping (no depth), so it cannot be used for a depth-writing far pass.

## Build order (each step compiles and tests alone)
1. **vox-cti.11 `vox-core::octree`**: far tile = octree of 256 m down to 0.5 m (9 levels); node = child byte + representative block; solid when at least 4 of 8 children, commonest solid block, ties lowest id, water and glass non-solid unless all 8; uniform solid subtrees pruned; edit touches one node per level; breadth-first encode to a depth with a per-tile palette; checked decode with caps (nodes, depth, palette). Pure, deterministic, wasm-safe.
2. **vox-cti.6 wire (protocol 11)**: `ToServer::View { centre: ChunkKey, radius: u16, rings: u8, budget_kbps: u32 }` and `ToClient::FarTile { key: [i32;3], depth: u8, bytes: Vec<u8> }` appended last; decode-side caps; watchers do not send View.
3. **vox-cti.12 server**: far trees built lazily from chunks, updated on edits, wire bytes rebuilt at most every few seconds per tile, sent coarse-first per View within the per-player budget; a far player gets tiles, not the chunks they have not asked for (ordinary chunk streaming stays as today: this goal does not change who gets which chunks).
4. **vox-cti.23 tunables** (below), added early so the later steps read them.
5. **vox-cti.13 client rings**: tiles stored under a memory cap; ring chunks filled from the octree at level L and meshed with `mesh_cells`; closed sides as skirts; coarse hidden where finer covers. This is the baseline and the fallback.
6. **vox-cti.18 `vox-core::tree64`**: 64-tree (4x4x4 children, 64-bit mask as two u32 halves, 512 m root, levels 128/32/8/2/0.5 m), flat u32 buffer, size cap, plus a CPU reference ray traversal tested against the octree.
7. **vox-cti.19 pass**: `vox-world/far_march.rs` + `assets/shaders/far_march.wesl`; a system added to `Core3d` after `main_opaque_pass_3d` (before the transparent pass) that begins a pass with colour and depth attachments both `LoadOp::Load`, depth test on, and a fragment shader that writes colour and `@builtin(frag_depth)`; the fullscreen triangle vertex shader comes from `bevy_core_pipeline`. Storage buffer read-only, one bind group, bounded loops, no 64-bit integers, no limits beyond WebGPU defaults.
8. **vox-cti.24 harness, vox-cti.21 decision**: timed binaries/tests plus a documented capture recipe; GPU numbers that cannot be taken here are recorded as unmeasured with owner steps.

## Tunables (extend `vox_world::detail::Detail`, values in metres or counts, clamped)
| | Desktop | Browser | Mobile |
| --- | --- | --- | --- |
| far field on | yes | yes | yes |
| ray-march on | yes (after measuring; flag) | no until measured | no |
| ray-march max distance | 2048 m | 1024 m | n/a |
| max steps per ray | 160 | 96 | n/a |
| footprint threshold (px per node) | 1.0 | 1.5 | n/a |
| tree buffer cap | 64 MB | 16 MB | n/a |
| far tile depth (finest level fetched) | 0.5 m | 1 m | 2 m |
| far byte budget | 512 KB/s | 192 KB/s | 96 KB/s |
| far octree memory cap | 64 MB | 16 MB | 8 MB |

Overridable by `--far-*` flags and `VOX_FAR_*` environment variables for measurement. The starting numbers are guesses to be replaced by vox-cti.21; the browser stays under WebGPU's 128 MiB default storage binding.

## Risks
- The custom pass and depth handover is the main risk (see the oracle review bead). Mitigation: rings stay the working renderer; the pass sits behind a setting, and the shader is validated by naga in a test even without a GPU.
- Chrome and phone numbers stay unmeasured until the owner runs the recipe.

## Oracle review (opus, 2026-11-27): GO WITH CHANGES, all adopted
1. **A GPU and display exist here** (AMD Radeon 890M, RADV; `DISPLAY=:0`, Xvfb available). Screenshots (`VOX_SCREENSHOT`) and GPU frame times (Bevy `RenderDiagnosticsPlugin`) are measured here; only Chrome and mobile stay unmeasured.
2. **Spike first** (vox-cti.25): a trivial `Core3d` pass after `main_opaque_pass_3d` and before `main_transparent_pass_3d`, registered from a plugin on the `RenderApp` sub-app, colour and depth via `target.get_color_attachment()` / `depth.get_attachment(StoreOp::Store)`, gated by an extracted `FarMarch` component only on `WorldCamera` (portal echo cameras are also Camera3d), MSAA 4x aware (`Msaa` from the view), colour format from `ViewTarget::main_texture_format()`, depth `Greater` (reverse-Z, infinite far), `frag_depth = clip_from_view[3][2] / dot(hit_rel, cam_fwd)` with near read from the view uniform (portals change it). The **sky dome** (opaque sphere, radius 450 m) must output clip z = 0 or nothing shows past 450 m.
3. **Full-detail cutoff** (vox-cti.26, taken from .9 as a blocker): the client meshes only chunk columns within a square of R chunks round the camera (hysteresis) and no ring or march covers that square. Without it rings and the march z-fight over meshes the client already holds.
4. **Client builds far tiles locally** from the chunks it already has (the server still sends every chunk today) with the shared `vox-core` octree, on chunk arrival and on edits (vox-cti.27). Server `FarTile` and `View` (.6, .12) are built and tested as designed, ready for streaming, but the client renders from its locally built tiles. The server ignores the client's `View.centre` and uses `Player::at`; caps: radius <= 32 chunks, rings <= 4, budget between 16 kbps and the server maximum, View at most 4 per second, never from watchers; `FarTile` decode: key inside the world, depth <= 9, bytes <= 2 MB, node counts equal the popcount of the previous level's child bytes (checked), palette ids below the palette length, no trailing bytes; sending is paced by the budget, never bulk-queued.
5. **Octree rules**: one shared classification function in `vox-core` (solid / water / glass from palette names) used by both sides; trees are built in **server block ids** and mapped to local ids only for shading; "commonest" = commonest among the solid children's representative blocks, unweighted by volume, ties to the lowest id; a **node free-list** because an edit inside a pruned solid node expands up to 8 nodes per level; the edit-equals-rebuild test compares canonical breadth-first encodings; skip empty chunks and build lazily. Known and accepted: majority voting erodes thin features (a 1-block pillar disappears at 0.5 m).
6. **Pass details**: camera-relative ray directions (`dir = mat3(world_from_view) * normalize(view_from_clip * ndc).xyz`), integer root-local frames (`cam_cell: vec3<i32>` computed in f64, `cam_frac: vec3<f32>`) so 25 km worlds stay exact; fog reproduced from the camera's `DistanceFog` (falloff, colour, directional colour and exponent) in the pass uniform; shading follows PBR brightness (key lux x exposure x N.L / pi + ambient); compile-time loop cap (256) with a runtime `max_steps`; running out of steps shows sky.
7. **Node layout (16 bytes)**: `[mask_lo, mask_hi, child_base, block]`; child i at `child_base + popcount(bits below i)`; 2 m nodes point into packed u16 leaf blocks; a header grid of roots covering the march distance holds `root_index | EMPTY`.
8. **Tunables**: `render_scale` removed (a half-res march cannot write full-res depth without an upsample pass); levers are max steps and footprint pixels. Follow-ups to file: depth-read early-out, render scale with depth upsample, per-root slab uploads with dirty ranges.
9. Shader is also validated by naga in a unit test so machines without a GPU catch WGSL errors.

# As built (2026-11-28)
- **Octree** `vox_core::octree` (docs/design/far-field-octree.md): build, edit, canonical encode/decode with caps; bench `crates/vox-core/examples/octree_bench.rs` (sea 8 tiles: 268 ms build, 1.0 MB at depth 9, one-cell edit under 0.002 ms).
- **Wire** came upstream as protocol 12 (`View`, `FarTile`); the server (`bins/vox-server/src/far.rs`) builds tiles lazily (one per tick, 8 ms guard), keeps them current on edits, and sends them coarse-first at a quarter of the view budget. The client does NOT build tiles locally: after streaming by view it no longer holds every chunk, so beads .26 and .27 were superseded.
- **Client**: `client::far` store (memory cap), `client::rings` (the level rule; the inner edge is the server's chunk sphere; levels sink 0.1 m each), `client::far_rings` (meshing, replan), `hide_far_chunks` (held chunks past the sphere are hidden so rings do not double-draw).
- **64-tree** `vox_core::tree64` (docs/design/tree64.md) with the f64 reference `cast` and the shader twin `cast_view`; **pass** `far_march.rs` + `assets/shaders/far_march.wgsl` (docs/design/far-march-pass.md); the sky dome now has depth 0.
- **Tunables** on `vox_world::detail::Detail` with `--far-<key>` / `VOX_FAR_<KEY>`.
- **Measured** on a Radeon 890M (docs/design/far-bench-2026-11-28.md): the march costs 5.6 to 9.1 ms of GPU a frame (no early-Z), so **rings are the default and the march is off for every profile**. Chrome, discrete GPUs, 1080p and quiet-machine CPU times are unmeasured.
- **Render hot path** profile: status/render-hot-path; follow-ups `vox-cti.28` to `.34` and `.35` to `.42`.

# Related Concepts
- [Bounding Volume Hierarchies: Where They Would and Would Not Help](../technologies/bounding-volume-hierarchy.md): Why a BVH is not used for the far field, and the instancing option that would use one.
