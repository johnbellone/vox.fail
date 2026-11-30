---
type: Decision
title: "Decision: Block State, Plant Collision, Fire, Snow and Icicles for Release 0.2"
description: "Per-block state kept at world level with protocol 13, a deterministic fire scheduler, grown-plant trunk collision, a snow field plus leaf snow state, and client-derived icicles; settled by an opus review of docs/design/block-state.md."
tags: [decision, simulation, collision, fire, snow, protocol]
generated: { by: agent/cli, at: "2026-11-30T16:23:36Z" }
status: stable
---

# Decision (shipped in 0.2.0)

Full design: `docs/design/block-state.md`; release notes `docs/releases/0.2.0.md`; sweep `docs/design/bug-sweep-0.2.md`; beads epic `vox-q6h`; builds ADR 0001 (`decisions/simulation-in-the-voxel-octree`, accepted in part).

- **Collision:** the server needs no change (`Moves::check` is a distance budget, pinned by a test). `vox_core::plants` is the one source of which grown plant stands where (client and server share `place_cell` and `natural_root`); trunk cells (and crystal spires) are solid through `body::Occupancy`, crown and cover only slow you (`Body::slow`), an escape rule frees a body inside a trunk, players push apart softly on the client (`push_apart`), `vox_core::sweep::sweep_box` exists for later. Leaf blocks stay solid. A charred plant keeps its trunk collision.
- **State:** `vox_core::state` kinds Burning (end tick mod 2^16, wrapping compare, never 0), Char, Snow, PlantChar, in a world-level table (not inside `Chunk`), capped at 4096 per chunk; states live only on non-air blocks (plant states sit on the ground block under the root); any block change at a cell clears its states in `World::set`. Protocol 13: `ChunkState` follows every `Chunk`, `State` deltas are coalesced by (cell, kind), sent at the current value, budgeted 2048 per tick; fire's own edits use the reserved player id `u32::MAX - 1`; `chunk_state` SQLite table; a snapshot restore clears it.
- **Fire:** deterministic sim tick (500 ms, `sim_tick` persisted) with integer Env and hash rolls; double-buffered, spread capped by `--fire-cap` (1..4096, default 256), `MAX_BURNING` 16384, catch-up at most 4 ticks; `fire` blocks are inert hearths and the only ignition (needs build rights; fire never spreads into a plot its igniter cannot build in); burnt blocks do not catch again; grown plants burn too (server `flora` derives them) ending as PlantChar. Byte-determinism is pinned by 600-tick golden tests (blocks only, with plants).
- **Snow, wetness and icicles:** ground snow is a per-column field in the weather keyframe (SNOW_RAIN 0.5 mm/h fills in 20 minutes; a per-block state would not scale and the Void floor has no blocks); `Snow` state only on leaf blocks and tree roots (`--snow on|off`); icicles are derived on the client (`vox_core::icicle`), no server state. 0.2.0 shipped without a wetness state; **0.2.1 adds `Kind::Wet` (5)**: top blocks with a `soak` value in `blocks.json` get wet in rain and dry out (`--wet on|off`), drawn darker on tops, and wet ground resists fire. No protocol bump: older readers skip unknown kinds.
- **Drawing:** mood bits 28-31 of the packed vertex word (char, sky-exposed top, snow), carried in `color.gba`; fire overlay and `LightKind::Fire` lights; charred and snowy plant looks; icicle meshes. Judged on the real GPU by pictures.
- **Deferred to 0.3:** state in far tiles, char decay, damage to players, binary-greedy mesher, octree summaries (`vox-1lp.1/.6/.10`).

# Related Concepts
- [Decision (proposed): Simulation State in the Sparse Voxel Octree](simulation-in-the-voxel-octree.md): ADR 0001
- [Weather Simulation](../architecture/weather-simulation.md): the field the snow joins
