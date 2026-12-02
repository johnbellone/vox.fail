---
type: Decision
title: "Decision (built): The Planet, Limbo, and Worlds as Files (ADR 0008)"
description: "Built 2026-12-02: the yard is home, a generated planet of 256 m tiles wrapping east-west with edge view, planet weather (seasons, storms) over local sims, RON world folders; the Void became Limbo, the white place before (re)spawning; the orbit fall lands on home."
tags: [decision, proposed, planet, terrain, generation, weather, limbo, format, worlds, atlas]
generated: { by: agent/mcp, at: "2026-12-02T11:46:49Z" }
status: stable
---

# The Planet, Limbo, and Worlds as Files (ADR 0008, proposed)

Source: docs/decisions/0008-the-planet-and-limbo.md, design docs/design/planet.md, epic vox-pln.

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
Built 2026-12-02 (epics vox-pln and vox-81l closed; ADR 0008 accepted and built).
- Phase 1 Limbo: Style::Limbo, data/levels/limbo.json (build:false, limbo:true, respawn -> orbit :7784, wait 5 s, auto 60 s), ToServer::Respawn (protocol 16), --limbo :7780, /w/void/ alias; Limbo starts new (no void.db move: a world is seeded once).
- Phase 2 world folders: vox_format::level (world.ron + zone blobs, checked reads), bins/vox-convert, data/worlds/**; servers seed from folders.
- Phase 3 generator: vox-core::planet (map/plates/erosion/rivers/climate/ground/chunks; integers only; planet::VERSION 2; tools/dev/wasm_golden.sh: five hashes native == wasm; planet_map example).
- Phase 4 home: data/worlds/home (seed 7, 200x200, yard on tile 39,154 at y 21, crypt-gate); vox-host --world home@7781; tiles atlas-home-i-j; edits-only storage and snapshots; directory lists the landing tile id; planet-wide owner/editors/currency (rights_key).
- Phase 5-6 edge view: borrowed chunks and far tiles past the bounds (remote far tiles as encodings, built off-thread under a process cap); 32 m border margin edits over the neighbour link (protocol 2) or a stopped neighbour's database.
- Phase 7 weather: planet::sky Formula behind PlanetWeather (clock, seasons, systems, storms, blizzards, lightning); per-column forcing, open edges, ground-following grid; lightning fires never in plots; catch-up on waking; client steps the same forcing.
- Phase 8 the fall (ADR 0004): per-world falling, orbit descent 8 km for 250->2 km, edge:down onto the yard 2 km up, sky at altitude with re-entry glow and home's map from orbit, Prepare by time with watcher links, make-before-break client; playtest docs/design/fall-playtest-2026-12-02.md.
- Follow-up: vox-g6d (far field look 200-600 m above a planet tile).

# Related Concepts
- [Seamless transitions](seamless-transitions.md): amended; the fall lands on home
- [Worlds catalogue](../architecture/worlds-catalogue.md): the Void, the yard (to change)
- [World scaling design](../architecture/world-scaling-design.md): edits-only, two-layer weather
- [Biomes design](../architecture/biomes-design.md): the biome table the generator extends
