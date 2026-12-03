---
type: Decision
title: "Decision: The Hotbar Returns; Controls Follow the Reference Game"
description: "The owner's 2026-12-02 decision: a nine-slot hotbar (no borders, translucent slots) replaces the block wheel, which is off for now; default keyboard and controller bindings follow the reference block game's; clearer GTA-like UI fonts (Barlow Semi Condensed, Bebas Neue) and Material Symbols icons ship in the official pack."
tags: [decision, controls, hud, gamepad, fonts, icons, resource-packs]
generated: { by: agent/mcp, at: "2026-12-03T04:53:07Z" }
status: stable
---

# Decision (owner, 2026-12-02; built on branch feat-hires-block-textures)

Supersedes the hotbar part of [Wheels Replace the Hotbar](wheels-replace-hotbar.md); the emote wheel stays.

- **Hotbar:** nine slots at the bottom centre with block pictures; no border on the bar or the slots, a semi-transparent dark background, the picked slot lighter. The block's name shows above it for 2 s. Variant blocks are pictured from their base's colour map in their tint.
- **Block wheel off for now:** `vox_world::wheel::BLOCK_WHEEL = false` (code kept); `QuickWheel` is unbound. The Blocks screen (E, or Y on a controller) holds every block and, since the wheel is off, every prop.
- **Default controls follow the reference block game's** (its keyboard and controller defaults, as its wiki's Controls page lists them). Keyboard: WASD, Space, Left Shift, Left Ctrl, LMB break, RMB place/use, MMB pick, 1-9 and the wheel, E, Esc, T, F5, F fly, B emotes, V push to talk, N voice channel. Controller: A jump, B down, LS sprint, RT break, LT place, Y inventory, LB/RB previous/next slot, d-pad up view, down fly, left emotes, right chat, X pick, RS push to talk, View voice channel, Menu menu. Saved controls carry layout 2; untouched old defaults move, a player's own choices stay (`input/bindings.rs`).
- **Fonts and icons:** Barlow Semi Condensed (SemiBold, Bold) for HUD, menus and hints, Bebas Neue for titles (both OFL, Google Fonts); Material Symbols Rounded, filled, all icons by codepoint (Apache-2.0), rebuilt from Google's variable font by `tools/assets/build_icons.py` (1 MB; about 440 KB with brotli). Block Avatar keeps Press Start 2P. They ship in the official pack and the client swaps to the pack's faces (new handles, repointed), not from Google's CDN.

# Related Concepts
- [Wheels Replace the Hotbar](wheels-replace-hotbar.md): the earlier decision this partly reverses
- [Design: Block-Game Controls, HUD and Menus](../architecture/controls-and-hud-design.md)
- [Decision: Photo-Textured Block Catalogue and Signed Resource Packs](block-catalogue-and-resource-packs.md)
