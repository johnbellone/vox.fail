---
type: Fact
title: "Worlds, Levels and Blocks"
description: "The level file format, the block palette, the three shipped worlds and how portals connect them."
tags: [worlds, levels, blocks, portals]
generated: { by: agent/mcp, at: "2026-12-02T11:46:49Z" }
status: stable
code_refs: [data/levels/, data/blocks.json, assets/blocks/tiles/, tools/assets/build_void.py, tools/assets/build_islands.py, tools/assets/build_blocks.py]
---

# Worlds, Levels and Blocks

## Level file (`data/levels/*.json`, reader in `vox-core/level.rs`)
The shape: `{ "name", "about", "bounds"?, "world": {...}, "boxes": [{block, from, to, hollow?, thick?, round?}], "blocks": [[x,y,z,"name"]] }`.
- **Coordinates** are in blocks, which are **0.25 m** (`vox_core::BLOCK_M`; see [quarter-metre-blocks-decision](quarter-metre-blocks-decision.md)). (0,0,0) is where the character stands, the floor's top is `y = 0`, and `-z` is away from the camera.
- **Boxes**: later boxes overwrite earlier ones, and `"air"` cuts holes. `thick` sets how many blocks thick a hollow box's walls are.
- **Bounds**: `"bounds": {"lo", "hi"}` gives the world's size. The Void uses ±51,200 blocks; without it a world takes `Bounds::default()`, 1,024 × 256 × 1,024 blocks.
- **The `"world"` object** chooses:
  - the sky (`earth|void|islands`), time, weather and clouds
  - the camera, and fixed-shot "cameras" with zones
  - the hotbar
  - `"portals"`: where, which way, how big, which level, which server, and the matching point on the far side. `":7781"` means another port on the same host.
- **Loading**: `vox_core::level::apply` writes blocks straight into chunks and can be clipped to a region. Nothing builds a map of every block; the sea is 34 million blocks.
- **Builders** (`tools/assets/build_*.py`) draw in half-metre units and write through `tools/assets/rescale_level.py`, which doubles everything. The yard, the Crypt and the block showcase were converted once.

User levels go in `levels/` in the user folder (`set:<file>` in the avatar app).

## Blocks (`data/blocks.json`, tiles in `assets/blocks/tiles/`)
- **Original 16**: grass, dirt, stone, cobblestone, bricks, planks, log, sand, gravel, snow, leaves, glass, concrete, metal, tile, lamp (glows).
- **Added for worlds**: water, obsidian, basalt, magma, ash, crystal, fire, pearl, lumen.
- Each names tiles for top, side and bottom, plus roughness, metal, bump depth, glass or glow. Textures are 128x128, original, seamless, drawn by `tools/assets/build_blocks.py`.
- `block_size` is 0.25. A palette that says otherwise is refused.

## Shipped worlds
- **The Void** (`void.json`, made by `tools/assets/build_void.py`): luminous, flat, an endless floor, **25.6 km across** in a bright haze (450 m visibility).
  - It holds the arrival Circle; the First Gate (north, an echo of the yard); the Ember Door (west, the islands); the Tide Door (east, the sea); and the Low Door (south, the Crypt).
- **The yard** (`yard.json`): a back-yard set with an earth sky, and a doorway back.
- **The islands** (`islands.json`, `tools/assets/build_islands.py`): the Threshold, Ember Wastes, Crystal Hollow, Shattered Keep, The Dark, Magma Falls, bridges, and 44 islets.
- **The dark sea** (`sea.json`) and **orbit** (`orbit.json`), plus the Crypt dungeon (`dungeons/crypt.json`).

## Since ADR 0007 (built 2026-12-02)
- **Limbo** (`limbo`, port 7780, was the Void): endless white, no building; you wait there before (re)spawning, then go on to the station (respawn settings). The old id `void` reaches it through vox-host for one release.
- **Home** (`data/worlds/home`): a generated planet of 200 x 200 tiles of 256 m (`atlas-home-<i>-<j>`), the yard is a place on its landing tile `atlas-home-39-154` (port 7781), the Crypt's gate is a place beside it.
- **Orbit**: the Hub has the Down Gate (sea), the Ember Gate (islands) and the Planet Gate (home); falling off the station goes down the 8 km descent onto the yard.
- Worlds are seeded from world folders (`data/worlds/**`, made by `vox-convert` from `data/levels`).
See [the planet and Limbo](../decisions/the-planet-and-limbo.md).

## Portals
- Walk towards a doorway and an echo fades in; walk through and you arrive at the matching point, facing on.
- An echo holds only the destination within the device's echo radius of its arrival point: 64 m on the desktop, 48 m in a browser, 24 m on a phone (`vox_world::detail`).
- If nobody answers on the far side you are put back (refused, or after 20 s).
- `world:portal:<name>` goes through by command.
- Player-opened portals (a feat) are merged into the settings that new arrivals receive.

## Backlog world
A January 6 Capitol world is on the backlog but **not started**. It is blocked on open content and platform-rule questions; see `convention/hard-constraints` and `status/roadmap`.

# Related Concepts
- [Vox Online: Player Journey and Worlds](../project/vox-online.md): how players reach the worlds
- [Quarter-metre blocks](quarter-metre-blocks-decision.md): the block size and the 25 km Void
