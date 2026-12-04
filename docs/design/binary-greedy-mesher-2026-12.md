# Binary greedy mesher: measured, not adopted (2026-12)

Bead `vox-5b3.13`, after [render-followups-2026-11-29.md](render-followups-2026-11-29.md) (the greedy
rewrite gained little, and a binary-greedy version stays a candidate only if a benchmark shows 3x) and
[chunk-streaming.md](chunk-streaming.md) (binary greedy meshing). The harness is
`crates/vox-world/tests/mesh_bench.rs`; nothing in the client changed.

**Verdict: the prototype is 6.7x to 12.5x faster than the client's greedy mesher on the pure-cube chunks of
the three levels (17x to 20x on noise terrain and the checkerboard). On whole levels, with the chunks that
have water and shapes left on the client's path, it is only 1.5x (sea) to 4.6x (islands). It has no AO. The
rule is 3x on realistic chunks, and the sea fails it. Do not start the rewrite on this evidence.** The
follow-up in the last section is conditional and not filed.

## What was measured

- **The harness** (`tests/mesh_bench.rs`). Its timing test is `#[ignore]`d; run it with
  `cargo test --release -p vox-world --test mesh_bench -- --ignored --nocapture` (about 3 minutes on this
  machine when it is quiet, longer under load; run it in the background). The normal test run includes
  `binary_covers_each_visible_face_once`: the prototype's quads cover every visible face of random and
  checkerboard 32³ chunks exactly once, with the block's id.
- **Per chunk, three meshers on the same chunks**, each chunk alone in a world of its own (air outside):
  1. `blocks::mesh_world`, the function the bead names. It passes `merge = false` (`blocks.rs`, `mesh_world`,
     about line 998), so it does **no greedy merging**. The bead's "current greedy" is not this function.
  2. The client's path: copy the chunk into a padded grid, then `mesh_cells_with_tables(.., merge = true)`
     with the tables built once, as `spawn_chunk` does (`blocks.rs`, the merge pass about lines 1199 and
     1217). This is the greedy mesher to beat. Its merge key is the tile rectangle, the AO shade (merged only
     when all four corners agree) and the mood (char, sky, snow, wet).
  3. The prototype (`mod binary` in the harness): the chunk's ids are gathered, and each block that is an
     opaque full cube sets a bit in one `u64` per line along each axis. Open faces are `l & !(l >> 1)` and
     `l & !(l << 1)`; greedy merging widens a run of equal ids along a row and grows it down the rows. It
     writes 20-byte vertices (position, slot, face word, like the packed solid vertex) and indices. It has no
     AO, no normals or UVs and no winding.
- **Copy and gather are timed separately** for the client (padded grid) and the prototype (32³ ids), since
  both must read the chunk first. "Mesh only" is the total minus that copy.
- **Interleaved timing.** For each chunk, every mesher runs in turn; the table gives the median and minimum
  of 3 recorded passes after one warm-up pass.
- **Datasets:** the levels `yard`, `islands` and `sea` (from `data/levels`, loaded as `mesh_profile` does);
  noise terrain (16 surface chunks of `vox_core::terrain::height`, seed 1, over 128 by 128 blocks: stone,
  dirt and grass only, no water, no trees); and a 3D checkerboard of stone (the worst case: every face open,
  nothing merges; 8 copies).
- **Pure cube chunk:** every non-air block is an opaque full cube (no glass, liquid, flame, shape or
  connecting block). The prototype's numbers are for these chunks only. The rest of each level is in the
  whole-level estimate.

## Numbers

Run 5 (the final run, on the harness as written). Milliseconds per chunk, median of 3 recorded passes, pure
cube chunks. Machine: 24 hardware threads (as the bead states; I did not query the CPU model), shared with
other work. The load average was about 30 to 75 during this run (58 to 116 in the earlier runs), so the
absolute times are several times higher than an idle machine would give. (For scale,
[render-followups-2026-11-29.md](render-followups-2026-11-29.md) reports the sea's mean meshing time at 0.79 to
0.88 ms a chunk, on the machine it was measured on, whose load is not recorded there.) **Read the ratios**: they come from interleaved runs, so the load
drift falls on every mesher.

| set (pure chunks) | mesh_world (merge off) | client greedy: copy + mesh | copy only | binary: gather + mesh | gather only | binary vs client | mesh only: client vs binary |
| --- | --- | --- | --- | --- | --- | --- | --- |
| yard (18 of 20) | 1.480 | 0.982 | 0.236 | 0.148 | 0.096 | **6.7x** | 0.746 vs 0.052 (14x) |
| islands (619 of 716) | 1.804 | 1.063 | 0.235 | 0.133 | 0.097 | **8.0x** | 0.828 vs 0.036 (23x) |
| sea (1,145 of 2,179) | 3.820 | 2.098 | 0.307 | 0.168 | 0.126 | **12.5x** | 1.791 vs 0.042 (43x) |
| noise terrain (16 of 16) | 7.131 | 3.004 | 0.273 | 0.171 | 0.112 | **17.5x** | 2.731 vs 0.059 (46x) |
| checkerboard (8 of 8) | 54.18 | 41.61 | 0.261 | 2.038 | 0.108 | **20.4x** | 41.35 vs 1.93 (21x) |

Faces and quads per chunk (client faces, after AO-split merging; prototype quads): yard 86 vs 35, islands
494 vs 142, sea 78 vs 36, terrain 330 vs 147, checkerboard 98,304 vs 98,304 (no merging on either).

Whole levels, from the same run (all non-empty chunks; the estimate puts the pure chunks on the prototype
and the rest on the client's path, timed on those chunks):

| level | non-empty chunks | with water or shapes | client greedy, all chunks (ms/chunk) | mesh_world, all chunks (ms/chunk) | estimated whole-level speedup |
| --- | --- | --- | --- | --- | --- |
| yard | 20 | 2 | 1.082 | 1.772 | 3.3x |
| islands | 716 | 97 | 1.029 | 1.758 | 4.6x |
| sea | 2,179 | 1,034 | 3.200 | 7.494 | **1.5x** |

**Spread across runs.** Run 4 (same code except the loop form that run 5 uses) gave whole-level estimates of
4.0x (yard), 4.4x (islands) and 1.9x (sea), and pure-chunk ratios of 7.9x, 8.1x and 12.4x. Run 3 (earlier, no
all-chunks step) gave pure-chunk ratios of 7.9x, 7.5x and 12.0x. The pure-chunk ratios moved by about 15 %
between runs; the whole-level estimate moves more, because it takes the difference of two timed totals. In
runs 4 and 5 the sea's estimate stayed below 3x (run 3 did not compute one).

## Reading the numbers

- **The win is real on cube-only chunks.** The prototype's mesh-only time is 14 to 46x less, and its input
  copy is cheaper too (a gather of 32,768 ids, against the client's copy of 39,304 with border reads).
  With copy and gather included, the ratio on the level chunks is 6.7 to 12.5x.
- **Whole levels do not clear 3x on the sea.** The sea is 53 % pure cubes. The other chunks have water (the
  sea's unmerged water faces, [render-followups-2026-11-29.md](render-followups-2026-11-29.md)) and shapes,
  which the prototype does not draw; they stay on the client's path and cap the gain near 1.5x to 2x.
- **The prototype is generous.** It has no AO. The client merges a face only when all four corners agree, so
  it emits 2.2 to 3.5x the prototype's quads on these chunks. An AO-faithful binary mesher emits more quads and
  spends time computing AO. [render-followups-2026-11-29.md](render-followups-2026-11-29.md) says the client's
  `mesh_cells` cost is "mostly per-face corner shading", so AO is the cost that matters here. Its size is not
  measured in this prototype.
- **Single-chunk worlds.** Each chunk is meshed alone, so every mesher sees air beyond the chunk. In the live
  client the chunk has its real neighbours.
- **Terrain and the checkerboard are not a level.** They show where the binary form wins most (open faces and
  long runs), not what a level costs.

## Decision

Rule (bead): rewrite only if the binary mesher is at least 3x faster on realistic chunks.

- Pure-cube chunks of the levels: 6.7x (yard), 8.0x (islands), 12.5x (sea), with copy and gather. Noise terrain
  17.5x. **These pass.**
- Whole levels, with the non-cube chunks left on the client's path: 3.3x (yard), 4.6x (islands), **1.5x (sea)**,
  with no AO. **The sea, the largest and most typical level, fails.**

So the mesher is **not rewritten**. The real mesher is unchanged (`blocks.rs`, `client/chunks.rs`). If the
owner wants to continue, the next step is a prototype with AO and shapes, measured by the whole-level
estimate on the sea. That is the number to compare with 3x.

## Conditional follow-up (not filed; only if the owner wants to continue)

Title: Binary greedy mesher, AO-faithful prototype and whole-level measurement (vox-5b3.13 follow-up).
Files to change: `crates/vox-world/tests/mesh_bench.rs` only; a new section in this file.

1. **Shapes and liquids.** Keep them on `mesh_cells_with_tables` (their faces are not opaque cubes). Cubes stay
   on the binary path. Measure the split of each level's chunks.
2. **Materials and moods.** Merge key = tile rectangle, shade, mood (char, sky, snow, wet), as the client's
   merge pass does (`blocks.rs`, about line 1226). Pack the key into the row's bits per plane, or key a small
   table by id; measure the cost.
3. **AO interaction.** Four corner shades per face from the two side neighbours and the corner, as bit
   operations on the neighbouring plane. A face merges only when its four corners agree, as the client does.
   Count quads: the target is the client's quad count, not the prototype's.
4. **Gate.** Whole-level estimate on the sea at least 3x, with AO and copy included, timed on an idle machine
   (or with the load average reported). Only then write a rewrite bead.

## Open items (not verified)

- Absolute times are inflated by the shared load (load average 30 to 116 across the runs). Re-run on an idle
  machine before quoting an absolute time; the ratios held across runs 3 to 5.
- The GPU upload, the draw, memory per chunk, and the water, glass and flame meshes are not measured.
- `docs/design/chunk-streaming.md` (binary greedy section) says chunks are 62³ with a one-block border. The
  code has `vox_core::CHUNK = 32` (`crates/vox-core/src/world.rs`), which is what this harness uses. That
  section is out of date; it was not changed here.
- The prototype is not in the client. It was not checked for winding, normals, or the packed vertex's exact
  layout.
