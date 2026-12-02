---
type: Decision
title: "Decision (proposed): The Planet, Limbo, and Worlds as Files (ADR 0007)"
description: "The yard becomes home, a generated planet of 256 m tiles wrapping east-west with edge view, planet weather (seasons, storms) over local sims, RON world files; the Void becomes Limbo, the white place before (re)spawning; the orbit fall lands on home."
tags: [decision, proposed, planet, terrain, generation, weather, limbo, format, worlds, atlas]
generated: { by: agent/mcp, at: "2026-12-02T05:03:45Z" }
status: draft
---

# The Planet, Limbo, and Worlds as Files (ADR 0007, proposed)

Source: docs/decisions/0007-the-planet-and-limbo.md, design docs/design/planet.md, epic vox-pln.

## Owner's choices (2026-12-02)
- The yard becomes **home**, a procedurally generated planet; it is the world you fall onto from orbit (amends ADR 0004: not the sea).
- Size is a setting; first release 200 x 200 tiles (51.2 km), raised later. Wraps east-west, ice caps north and south. About 500 m relief first.
- Edge view in this build: generated ground across tile edges (chunks and far tiles), plus edits within 32 m over the neighbour link.
- Weather: seasons and severe weather (lightning fires through the fire rules, blizzards, high winds). Planet weather is a pure function of seed, planet time and position for now; a real global simulation is wanted later behind the same interface.
- Worlds move from JSON levels to RON world folders with binary zone blobs (world.ron, planet.ron, places/, zones/); a converter; JSON loader kept until converted.
- The Void is renamed **Limbo**: an endless white space (the owner's reference: the white loading room in The Matrix), the place you wait before (re)spawning. Join, falling out, /respawn (and death later) send you there; a Respawn button after a short wait, automatic later; the directory picks the destination (station then the fall without a respawn point). The hub moves: islands and sea doorways to the station, the Crypt gate onto the planet.

## Generator (planned)
Pure integer functions of (seed, map x, z) in vox-core: planet map (continents, plates, erosion, rivers, climate base) -> regional -> local (today's base_height, biome shaping, relief); biomes from climate; per-chunk generation; places (hand-made pieces) set into the ground; edits-only storage; versions pinned (terrain::VERSION).

## Status
Phase 1 (Limbo, vox-pln.1) built 2026-12-02: Style::Limbo and a flat white sky; data/levels/limbo.json (build:false, limbo:true, respawn -> orbit :7784, wait 5 s, auto 60 s); ToServer::Respawn (protocol 15); --limbo :7780 flag sends falls and Respawn to Limbo; vox-host alias /w/void/; the Ember Gate in orbit's Hub (islands), the sea's Tide Door removed; directory renames void ids once (rename.rs). Decided in review: Limbo starts new (no void.db move: a world is seeded once). Respawn points: stub (Limbo's settings name the destination).

Phases 2-4 built 2026-12-02:
- World folders (vox_format::level: world.ron + zone blobs), vox-convert, data/worlds/**; servers seed from folders.
- Planet generator in vox-core::planet (integers only; planet::VERSION 2; wasm golden check tools/dev/wasm_golden.sh; planet_map example).
- Planet home: data/worlds/home (seed 7, 200x200, places yard on tile 39,154 at y 21 and crypt-gate); vox-host --world home@7781 makes tiles atlas-home-i-j (alias home/7781 -> atlas-home-39-154), tile list atlas-home.db; tiles generate ground on open and store only edited chunks (snapshots too).
- Decided: the directory lists the planet by its landing tile id (tickets must name the world that checks them); a planet's owner, editors and currency are planet-wide (rights_key), plots per tile; doorways and raids name listed worlds only; clients refuse planets over 1024 tiles a side.
Remaining phases: Phases: Limbo (vox-pln.1, split into writer beads), world files (.2), generator (.3), planet (.4), edge view A/B (.5/.6), weather (.7), retarget the fall (.8).

# Related Concepts
- [Seamless transitions](seamless-transitions.md): amended; the fall lands on home
- [Worlds catalogue](../architecture/worlds-catalogue.md): the Void, the yard (to change)
- [World scaling design](../architecture/world-scaling-design.md): edits-only, two-layer weather
- [Biomes design](../architecture/biomes-design.md): the biome table the generator extends
