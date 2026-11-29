---
type: Decision
title: "Decision: Block State, Plant Collision, Fire, Snow and Icicles for Release 0.2"
description: "Per-block state kept at world level with protocol 13, a deterministic fire scheduler, grown-plant trunk collision, a snow field plus leaf snow state, and client-derived icicles; settled by an opus review of docs/design/block-state.md."
tags: [decision, simulation, collision, fire, snow, protocol]
generated: { by: agent/mcp, at: "2026-11-29T03:18:11Z" }
status: draft
---

# Decision (draft)

Full design: `docs/design/block-state.md`; beads epic `vox-q6h`; builds ADR 0001 (`decisions/simulation-in-the-voxel-octree`).

- **Collision:** the server needs no change (`Moves::check` is a distance budget). Grown plants (biomes) get solid trunk cells through `body::Occupancy`; crown and cover only slow you; leaf blocks stay solid and standable; players push each other softly on the client (dead zone 0.1 m, at most 1 m/s). An escape rule frees a body that starts inside a plant cell.
- **State:** `vox_core::state` kinds Burning (absolute end tick), Char, Snow, PlantChar in a world-level table (not inside `Chunk`), capped per chunk; any block change at a cell clears its states in `World::set`. Protocol 13 adds `ChunkState` (after every `Chunk`), `State` updates, and a per-column snow field in the weather keyframe; persisted in a `chunk_state` table; snapshot restore clears it.
- **Fire:** deterministic sim tick (500 ms) with integer Env and hash rolls; all Burning cells stepped each tick, double-buffered, capped (`--fire-cap`, default 256); `fire` blocks are inert hearths; ignition only by an explicit act with build rights; never into plots the igniter cannot build in; leaves become air, logs and planks gain Char, plants gain PlantChar.
- **Snow and icicles (owner veto of the goal's wording):** ground snow is a per-column field (a per-block state would not scale and the Void floor has no blocks); `Snow` state only on leaf blocks and plant roots so it can fall off; icicles are derived on the client from roof edges, column snow and temperature. No `Wet` kind.
- **Drawing:** mood bits 28-31 of the packed vertex word (char, sky-exposed top), carried in `color.gba`; a per-chunk fire overlay; icicle mesh per chunk.
- **Deferred:** state in far tiles, char decay, swept-box beyond tests, damage to players, octree summaries (`vox-1lp.1/.6/.10`).

# Related Concepts
- [Decision (proposed): Simulation State in the Sparse Voxel Octree](simulation-in-the-voxel-octree.md): ADR 0001
- [Weather Simulation](../architecture/weather-simulation.md): the field the snow joins
