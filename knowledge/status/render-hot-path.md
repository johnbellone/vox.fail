---
type: Status
title: "Render Hot Path: Measured Meshing Costs and Follow-ups (2026-11-27)"
description: "Where chunk meshing time, memory and entities go on the sea, islands and Void; what was read in the render path; and the follow-up beads filed (vox-cti.28 to .34)."
tags: [status, performance, rendering, meshing]
generated: { by: agent/mcp, at: "2026-11-28T06:33:37Z" }
status: stable
---

# Render hot path

Full write-up: `docs/design/render-hot-path.md`. Reproduce: `MESH_PROFILE_LEVELS=sea,islands,void cargo run --release -p vox-world --example mesh_profile`.

## Measured (3 runs agree within 3 %)
- Per chunk (32^3 blocks of 0.25 m): sea 0.80 ms mean (2,179 non-empty chunks, 34 M blocks, 1.75 s total), islands 0.47 ms, Void 0.20 ms.
- `mesh_cells` is 64 to 87 % of the time; copy + remap + gather is 12 to 35 %; converting to Bevy meshes under 6 %.
- The sea holds 1.1 M water faces (4.8 times the opaque faces) at 256 bytes a face: 288 MB of vertices; the cell list alone is 519 MB summed over the sea.
- Nothing cuts chunks off beyond a view radius: the sea keeps 2,179 chunk entities and 3,215 mesh parts. Draw calls are frustum-culled; memory and entity work are not.

## Read
- `remesh` sorts all dirty keys each frame; `spawn_chunk` loops 39,304 cells twice; the opaque sky dome (450 m, depth-writing) hides anything beyond 450 m from a depth-tested pass; `DistanceFog` is evaluated inside each material shader.

## Follow-ups (open beads under `vox-cti`)
.28 water faces and CPU copies; .29 mesh_cells data structures (binary greedy); .30 fewer entities and parts for far chunks; .31 remesh priority queue; .32 fold remap and gather into the copy; .33 far pass early-out and half-res march; .34 far pass slab uploads.

GPU frame times are taken by the harness bead vox-cti.24; wasm timings are unmeasured.

# Related Concepts
- [Decision: Far Field as a Sparse Voxel Octree, Ray-Marched Through a 64-tree](../decisions/far-field-svo-and-raymarch.md): why this was measured
- [Chunks, streaming and draw distance (proposed)](../architecture/chunk-streaming-design.md): the plan it feeds
