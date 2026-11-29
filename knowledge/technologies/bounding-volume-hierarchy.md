---
type: Analysis
title: "Bounding Volume Hierarchies: Where They Would and Would Not Help"
description: "A BVH is mostly the wrong tool for a voxel grid that already has a DDA walk and an octree/64-tree; worth considering only for instanced far-field structures, editor picking at scale, and desktop hardware ray tracing."
tags: [technologies, analysis, bvh, spatial-index, ray-marching, octree, performance]
generated: { by: agent/mcp, at: "2026-11-29T03:33:48Z" }
status: draft
stale_after: 2027-02-27
---

# Bounding Volume Hierarchies: Where They Would and Would Not Help

Checked 2026-11-28 against the code. Recommendations only; nothing adopted.

A BVH groups irregular objects (triangles, meshes, boxes of any size) into nested boxes so a ray or range query skips whole groups. Vox's world is a regular grid, and for a grid, dividing space beats grouping objects.

## Already covered, better than a BVH would
- **Block rays:** `vox-core/src/ray.rs` is an Amanatides & Woo grid walk; it touches only the cells the ray crosses.
- **Far field:** `vox-core/src/octree.rs` and `tree64.rs` (marched by `assets/shaders/far_march.wgsl`) are already a sparse hierarchy. The 64-tree is in effect a voxel BVH: 4 × 4 × 4 nodes, children found by popcount (see `decisions/far-field-svo-and-raymarch`).
- **Walking physics:** `vox-core/src/body.rs` tests `solid(cell)` directly.
- **Server prop collision:** `PropIndex` in `bins/vox-server/src/props.rs` buckets colliding props by chunk.

## Where a BVH could earn its keep
1. **Instanced structures in the far field (the interesting one).** Today everything is baked into one octree. A two-level scheme would keep one 64-tree per repeated structure or prop and a small BVH of placements on top (the TLAS/BLAS split of hardware ray tracing); the shader walks the BVH, then marches the shared 64-tree in local coordinates. Gains: memory, smaller `FarTile` traffic, cheap moving or rotated instances. Cost: a second traversal stage in `far_march.wgsl`. Worth a design document if structures are reused a lot.
2. **Editor picking at scale.** `crates/vox-world/src/editor/pick.rs` `pick()` tests every portal and prop box per click. Fine at tens or hundreds; a BVH sorted by box position would help at thousands of mixed-size boxes. Small and self-contained; do it only when it shows in a profile.
3. **Desktop hardware ray tracing.** wgpu ray queries or Bevy Solari build and walk the BVH on the GPU. WebGPU has no ray tracing, so this could only ever be a desktop extra.

## Where a BVH is the wrong tool
- **Voice proximity:** `voice_audience` in `bins/vox-server/src/world.rs` scans every player for each 20 ms packet. If crowds make that hot, use a uniform grid of player positions (the chunk grid); players move every tick, and a grid handles moving points better than a BVH that must be refit or rebuilt.
- **Streaming interest** (`bins/vox-server/src/interest.rs`): already a chunk-radius set; a grid fits.

## Recommendation
Do not build a general BVH. Keep the instanced far field as a future design option; do editor picking only if it is ever measured as slow.

Related: `decisions/far-field-svo-and-raymarch`, `architecture/chunk-streaming-design`, `decisions/props-third-kind-of-thing`.

# Related Concepts
- [Decision: Far Field as a Sparse Voxel Octree, Ray-Marched Through a 64-tree (Build Order and Tunables)](../decisions/far-field-svo-and-raymarch.md): The 64-tree already does a BVH's job for voxels; an instanced far field would add a BVH of placements above it.
- [Chunks, streaming and draw distance](../architecture/chunk-streaming-design.md): Streaming interest and chunk grids are the uniform-grid alternative to a BVH for moving players.
