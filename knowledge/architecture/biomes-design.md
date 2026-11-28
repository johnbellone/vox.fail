---
type: Design
title: "Design (phases 1, 2 and 4 built): Biomes"
description: "A seeded biome map (vox-core::biome, data/biomes.json) shapes and fills generated ground, tints the client's sky and haze and shifts its weather, and grows procedural plants at 6.25 cm on generated ground; painting, sound and rules are follow-ups."
tags: [design, biomes, terrain, generation, vegetation, weather]
generated: { by: agent/cli, at: "2026-11-28T19:58:40Z" }
status: stable
---

# Design

docs/design/biomes.md is the design and its As built section the record.

- The table is data (data/biomes.json), compiled into vox-core (biome::table) so server and clients agree; biome::VERSION (1) pins the map, and an atlas tile's settings record it.
- The map: land biomes from warped temperature and moisture fields (ash wastes at a third field's peaks); swamps only on lowland (within 6 m of the sea); sea below the water, beach within 0.75 m of it except a swamp's shore. Heights are blended over a 16 m grid and never sunk below the sea.
- Hand-built worlds name one biome in their settings (islands beach, orbit space, sea sea, yard meadow): look and climate only, no generated plants (their grass is someone's lawn).
- The client blends nine samples round the camera, eased in; tints sky, haze and light, shifts the air (WorldClient::air). Under water the haze turns blue-green.
- Plants are client-side objects grown by vox_art::grow at a quarter of a block: four variants a species, near at 6.25 cm, far at block size, none past 64 m (40 m in the browser). Not solid yet.

# Follow-ups

Painted biomes (vox-77m), ambience (vox-et6), walking speed and gravity (vox-p6w), plant collision and removal records, ground cover.

# Related Concepts
- [Design (phases 1-4 built): Ground Relief and Puddles](ground-relief-design.md): the other part of generated ground
