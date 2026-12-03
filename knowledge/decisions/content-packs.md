---
type: Decision
title: "Content packs: never-reused id ranges, protocol 15, registry in the directory"
description: "World-required content packs (blocks, props, and server-run Luau scripts with triggers.json) get a never-reused 255-id range per pack at 2048+255k (the base, with shape variants, owns 1-2047), are announced with ToClient::Packs (protocol 15+), fetched by BLAKE3 from the directory and checked; zips live in SQLite."
tags: [decision, content-packs, mods, protocol, directory]
generated: { by: agent/mcp, at: "2026-12-03T14:46:17Z" }
status: stable
---

## Decision (2026-12-01, oracle-reviewed; scripts added 2026-12-02; ids moved 2026-12-03)

- Packs hold blocks, props and (since 2026-12-02, no schema bump) **server-run Luau scripts**: `scripts/<stem>.luau` (64 KiB each, at most 32) and `triggers.json` (64 KiB, at most 64 triggers, prop watches only, names without '/'); a pack listing either needs `protocol.min >= 17`. Clients fetch and verify these files but never run them. No shaders; biomes later. See [Lua triggers](lua-triggers.md) and `docs/design/content-packs.md` section l.
- Ids: the base owns 1-2047: the expanded palette, `data/blocks.json`'s bases then every shape variant (`vox_core::palette_names_with`, block-catalogue.md). Pack range k at 2048+255k (at most 64; top id 18,367), recorded in the world's `packs` meta row, never reused; removing a pack keeps its range; `--drop-pack` turns a removed range to air (snapshot first). Moved from base 1-255 / 256+255k when the block catalogue merged (owner, 2026-12-03; no world used content packs yet, so nothing was converted). `vox_core::pack::merge` takes the base names; a variant's slot in the merged JSON is a copy of its base's entry.
- Content packs and signed packs (docs/design/signed-packs.md, `vox_core::signed_pack`) are different systems: a world can't yet use both when the signed packs add blocks (it refuses to open, on a fresh open and on a reopen).
- Wire protocol 15: `ToClient::Packs` (PackRef id, version, blake3, offset, count; count 0 / offset 0 for props-only packs) after Welcome and before chunks; Travel/Prepare carry PackSource (id, version, blake3). (The game is now at protocol 17.)
- Registry: `/api/packs/*` in the directory; moderators review; pending packs only in the uploader's own unlisted worlds; the gate on world reports refuses the list, not the report.
- Storage: zips as blobs in SQLite (Litestream keeps them; the container disk is wiped); approved files public at `/api/packs/<blake3>/files/<path>`; R2 `/dl/p` reserved for a later sync.
- Clients fetch and check packs themselves (BLAKE3 of pack.json, SHA-256 per file), rebuild the atlas before meshing, and refuse or turn back at a portal when a pack can't be had.

## Known gaps

- Blobs grow the database and Litestream snapshots without a global cap; no Worker cache for pack files.
- A crash between --drop-pack's flush and its second snapshot leaves a newer snapshot holding the dropped blocks.
- A world can't combine content packs with signed packs that add blocks.

## Where

- docs/design/content-packs.md

# Related Concepts
- [Desktop launcher](desktop-launcher.md): the launcher that installs resource packs
- [Lua triggers](lua-triggers.md): scripts a content pack can carry
- [Decision: Photo-Textured Block Catalogue and Signed Resource Packs](block-catalogue-and-resource-packs.md): the expanded base palette and the signed packs
