---
type: Design
title: "Design (built): Biomes"
description: "A seeded biome map (vox-core::biome, data/biomes.json) shapes and fills generated ground; painted biomes (BiomePaint entities) override it; the client tints sky and haze, shifts weather, grows procedural plants at 6.25 cm, plays CC0 ambience loops, and applies walking speed and gravity."
tags: [design, biomes, terrain, generation, vegetation, weather]
generated: { by: agent/cli, at: "2026-11-29T00:16:18Z" }
status: stable
---

# Design

docs/design/biomes.md is the design and its As built section the record.

- The table is data (data/biomes.json), compiled into vox-core (biome::table) so server and clients agree; biome::VERSION (1) pins the map, and an atlas tile's settings record it.
- The map: land biomes from warped temperature and moisture fields (ash wastes at a third field's peaks); swamps only on lowland (within 6 m of the sea); sea below the water, beach within 0.75 m of it except a swamp's shore. Heights are blended over a 16 m grid and never sunk below the sea.
- Hand-built worlds name one biome in their settings (islands beach, orbit space, sea sea, yard meadow): look and climate only, no generated plants (their grass is someone's lawn).
- The client blends nine samples round the camera, eased in; tints sky, haze and light, shifts the air (WorldClient::air). Under water the haze turns blue-green.
- Plants are client-side objects grown by vox_art::grow at a quarter of a block: four variants a species, near at 6.25 cm, far at block size, none past 64 m (40 m in the browser). Not solid yet.

- Painted biomes are entities (BiomePaint: a rectangle of 4 m cells, one biome; the newest wins where they overlap), so placing, moving, removing and undoing are the entity machinery's; owners and editors paint, builders don't. They change look, weather, sound, rules and plants, never blocks; plants grow in painted areas of hand-built worlds too. Levels may list them (world.painted_biomes).
- Ambience: six real CC0 loops from ESC-50 (credits in assets/sounds/README.md), weighed like the look, muffled under water; played through Bevy audio by a custom source, since Bevy here decodes only Ogg.
- Rules: walking speed on a biome's natural ground and a gravity factor (space 0.35), applied by the client; the server's move budgets need nothing new (both only slow you; clamped).

# Not yet

Plant collision and removal records on the server, ground cover, "regrow ground".

# Related Concepts
- [Design (phases 1-4 built): Ground Relief and Puddles](ground-relief-design.md): the other part of generated ground
