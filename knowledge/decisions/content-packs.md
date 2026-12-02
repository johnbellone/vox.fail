---
type: Decision
title: "Content packs: never-reused id ranges, protocol 15, registry in the directory"
description: "World-required content packs (blocks and props) get a never-reused 255-id range per pack at 256+255k, are announced with ToClient::Packs (protocol 15), fetched by BLAKE3 from the directory and checked; zips live in SQLite."
tags: [decision, content-packs, mods, protocol, directory]
generated: { by: agent/mcp, at: "2026-12-02T02:05:23Z" }
status: stable
---

## Decision (2026-12-01, oracle-reviewed)

- v1 packs hold blocks and props only; no code, no shaders; biomes later.
- Ids: base 1-255; pack range k at 256+255k (at most 64), recorded in the world's `packs` meta row, never reused; removing a pack keeps its range; `--drop-pack` turns a removed range to air (snapshot first).
- Wire protocol 15: `ToClient::Packs` (PackRef id, version, blake3, offset, count; count 0 / offset 0 for props-only packs) after Welcome and before chunks; Travel/Prepare carry PackSource (id, version, blake3).
- Registry: `/api/packs/*` in the directory; moderators review; pending packs only in the uploader's own unlisted worlds; the gate on world reports refuses the list, not the report.
- Storage: zips as blobs in SQLite (Litestream keeps them; the container disk is wiped); approved files public at `/api/packs/<blake3>/files/<path>`; R2 `/dl/p` reserved for a later sync.
- Clients fetch and check packs themselves (BLAKE3 of pack.json, SHA-256 per file), rebuild the atlas before meshing, and refuse or turn back at a portal when a pack can't be had.

## Known gaps

- Blobs grow the database and Litestream snapshots without a global cap; no Worker cache for pack files.
- A crash between --drop-pack's flush and its second snapshot leaves a newer snapshot holding the dropped blocks.

## Where

- docs/design/content-packs.md

# Related Concepts
- [Desktop launcher](desktop-launcher.md): the launcher that installs resource packs
