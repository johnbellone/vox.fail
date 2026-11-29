# Render follow-ups for release 0.2: what changed and what it measured

Beads `vox-cti.9`, `.28` to `.33`, `.35` to `.42` (epic `vox-q6h`). Measured on the same Radeon
890M as [far-bench-2026-11-28.md](far-bench-2026-11-28.md), with `mesh_profile` (3 runs, release)
and `tools/dev/far_bench.sh`. Frame times on this shared machine are noisy; GPU pass times and
counts are not.

## Meshing (`mesh_profile`, mean ms per chunk, before then after)

| level | before | after | change |
| --- | --- | --- | --- |
| sea | 0.879 | 0.794 | 10 % less |
| islands | 0.502 | 0.492 | 2 % less |
| void | 0.265 | 0.263 | 1 % less |

`mesh_cells` now merges faces through dense 32 x 32 patches (not nested hash maps), reads block
flags and tiles from per-call tables, and `spawn_chunk` remaps and checks emptiness in one pass and
feeds a lazy iterator (no cell list). Output is identical to the old mesher, checked element by
element on a seeded 40 x 40 x 40 field (`patch_mesher_equals_the_reference`); only the order of the
merged quads is now fixed (sorted) instead of hash-map order. The gain is small: `mesh_cells` is still
about 80 % of meshing, mostly per-face corner shading and the unmerged water faces. **The `vox-cti.29`
goal of "several times faster" was not reached; a binary-greedy rewrite stays a 0.3 candidate**
(`vox-cti.15`, benchmark first).

## Memory and entities

- **Water, glass and flame meshes are GPU-only** (`RENDER_WORLD`, hand-set `Aabb`), so the client no
  longer keeps a main-world copy of the sea's water vertices (about 270 MiB) and indices
  (about 25 MiB). The water vertex also lost its unused tangent: 64 to 48 bytes, so the sea's
  water GPU bytes fell from 270 to 203 MiB (total vertex MB 288 to 221).
- Water faces are still not merged (the water shader samples one atlas tile per face); merging or a
  20-byte packed water vertex needs a shader change: left as a follow-up bead.
- **Far rings**: a ring with one mesh part is that part's own entity (no parent), and a ring with
  nothing to draw has no entity. Levels 2 and up drop glass and flame (water stays). `FarStats` now
  reports `parts` and `entities`.
- **Remeshing** keeps a nearest-first queue (`RemeshQueue`) instead of sorting every dirty key each
  frame.

## Far march (`far_bench.sh`, sea view)

- The march pass now reads the opaque pass's depth (read-only depth attachment, `sample_mask`,
  no `frag_depth`) and stops each ray at the mesh in front of it: **5.8 to 4.9 ms** of GPU on the
  sea view (a view that is mostly far field; scenes with more near geometry should gain more).
  Cameras must be HDR and multisampled for the march; others keep the rings.
- The 64-tree is built off the main thread and only while a camera marches; its reach is padded by
  the rebuild distance and clamped to the rings the world granted (`view_rings` is now in the
  welcome); `far_depth` cuts the tree's tiles.
- Fog sums the key, fill and rim lights; shading adds the fill and rim diffuse and a sky/ground
  hemisphere ambient; `far_ambient` (default 0.5) scales it. **Calibration:** with the flat ambient,
  0.5 matched the mesh rings within 2 % on the sea at noon; the hemisphere split was added after
  and **has not been re-calibrated**: re-check with screenshots before turning the march on by default.
- The march is still **off by default** (5 ms of GPU is still more than the rings cost).

## Draw distance

`--far-view_m <16-256>` sets the full-detail radius, and the haze now ends where the last ring ends
(`fog_visibility`): the Void keeps its 450 m on the desktop, a phone's fog closes in at 128 m.

## Not measured, or still open

- Chrome and other GPUs (owner steps in far-bench-2026-11-28.md).
- Water at coarse ring levels was **kept** after review (a sea needs a surface to the horizon).
- Filed: `vox-cti.43` (ask the server for no deeper than `far_depth`), `vox-cti.44` (a GPU-less
  regression test for the uniform binding size), and the water-merge / packed-water-vertex work.
