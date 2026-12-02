---
type: Decision
title: "Decision: Photo-Textured Block Catalogue and Signed Resource Packs"
description: "Blocks matching the reference block game by function under our own names, CC0 photo textures (1 m over 4x4 blocks) pre-compressed per GPU format and size, shapes, working blocks, circuits, a Charged state and reaction table (protocol 15); every asset set is a signed, data-only resource pack hostable anywhere."
tags: [decision, blocks, textures, resource-packs, signing, ed25519, blake3, circuits, protocol]
generated: { by: agent/mcp, at: "2026-12-02T01:18:32Z" }
status: draft
---

# Decision (owner, 2026-12-01; design, not yet built)

Designs: `docs/design/block-catalogue.md` and `docs/design/resource-packs.md` (both reviewed by sonnet to PASS).

## Owner decisions
- **Parity scope:** everything the reference block game has by function: full cubes, shapes (slabs, stairs, fences, walls, panes, doors, trapdoors), working blocks and a circuit system, simulated deterministically on the server like fire. Our own names only; never the reference game's names, coined terms or textures.
- **Textures:** CC0 only (ambientCG, Poly Haven, cgbookcase, ShareTextures), provenance per texture; originals never in git. One texture covers 1 m (4x4 quarter-metre blocks). The 25 existing blocks are retextured, same ids and names.
- **Sizes:** import at the source's top resolution and downsample to 1024/512/256/128. Pre-compressed KTX2 per format (BC7/BC5/BC4, ASTC 4x4) plus an uncompressed fallback; no Basis Universal (bevy issue #17657: does not build for wasm32-unknown-unknown). Desktop 512 (1024 ultra), browsers with compression 256, Firefox and mobile 128. Texture arrays in `BlockExt`'s own bindings replace the 2D atlas.
- **Reactions:** new state kind `Charged` (6), owned by the circuit solver only; a data-driven reaction table on the sim tick reads states and never writes Charged. One protocol bump to 15, owned by step R4.1.
- **Resource packs:** every asset set (blocks, textures, shapes, reactions, props, characters, sounds, fonts, UI) is a signed, data-only pack (never shaders or scripts). Ed25519 over a domain-separated canonical postcard manifest (`vox-pack-v1`), files addressed by full 32-byte BLAKE3 so any host (R2 first) is untrusted. Worlds reference packs by name and publisher with a minimum version by default and an optional exact pin. Only directory-listed publisher keys; the official key is built in, kept offline on the owner's machine; CI only verifies. High-water version marks refuse rollback.
- **Hosting:** the agent writes scripts and dry runs; the owner creates buckets and uploads.

# Related Concepts
- [Decision: Block State, Plant Collision, Fire, Snow and Icicles](block-state-fire-snow-collision.md): the state kinds and sim tick this extends
- [Decision: Signed Tokens Instead of Server Call-backs](ed25519-signed-launch-tokens.md): the same Ed25519 keys, a different signature domain
