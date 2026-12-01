---
type: Decision
title: "Studio intro drawn live in the engine, prototyped as examples"
description: "The Machine Ink desktop intro (Ink drop) is rendered live by Bevy over the loading world, not from a video file; candidates were prototyped as vox-client examples on a shared harness."
tags: [intro, branding, vox-client, shaders, decision]
generated: { by: agent/cli, at: "2026-11-30T23:13:31Z" }
status: stable
---

## Decision

The studio intro ("Machine Ink", desktop only) is drawn live by the engine rather than played
from a video file, and candidates are built as `vox-client` examples
(`bins/vox-client/examples/intro_*.rs`) on a shared harness (`bins/vox-client/src/intro/mod.rs`).
Spec: `docs/design/studio-intro.md`.

## Why

- Bevy 0.20 has no video player; a video would add ffmpeg or GStreamer as a dependency.
- A live intro is made of the game's own blocks, is sharp at any window size, costs nothing on
  disk, and can vary per launch (a seed). A video for trailers is still recorded by the lab.
- One example per candidate means a broken candidate never stops the others from building.

## What was settled

- Recording is deterministic: an `IntroClock` stepping 1/30 s while recording, randomness only
  from a seeded `Rng`, and shaders read a time uniform set from the clock, never `globals.time`.
- The logo is the 5 × 7 block-font wordmark MACHINE INK plus a 2 × 2 VERMILION dot after the K
  (`intro::logo_dot`, `intro::logo_size`), the dot always arriving last.
- Palette: INK, PAPER, STEEL, VERMILION. Sounds: real recordings already in `assets/sounds` only.
- Shaders (bins/vox-client/src/intro/fx/, assets/shaders/intro_*.wesl), every candidate
  using at least one: paper, wet-to-dry ink and brushed metal with a deboss (bump/normal
  mapping), ray-marched metaball liquid ink (32 balls a material; several materials for a long
  stream), a ray-marched nebula, and a toon shader with halftone dots.
- On non-HDR cameras a custom shader must tone map itself (`@if(TONEMAP_IN_SHADER)`), or it
  will not match StandardMaterial surfaces; guard every `tone_mapping` call with it.
- Per-block materials (Inked has about a thousand) must be touched only while they change:
  rewriting every asset each frame re-sends them all to the GPU.
- The owner dropped the live-world candidate (2026-11-29). Six remain: ink drop, plotter, squid,
  inked, letterpress, big bang (the owner's own idea).

## Chosen and built

The owner chose Ink drop (2026-11-30). The desktop client plays it at every start
(`bins/vox-client/src/intro/ink_drop.rs` through `intro::play_in_game`), drawn over the world
while it connects: the intro's camera renders on its own layer (`intro::LAYER`) after the world's
and the world's camera is the UI's (`IsDefaultUiCamera`), so the HUD stays beneath. Its entities
are `intro::scoped()` and its systems in `intro::IntroSystems`, removed and stopped at its end or
the first key, click or button. `--no-intro` / `VOX_NO_INTRO=1`, watch mode, `VOX_SCREENSHOT` and
`VOX_FRAME_LOG` leave it out; the browser never plays it.
While it plays it takes the input (a press skips it and reaches nothing else), and it frames the
logo by its camera's real aspect, since the game's window can be any shape.

## Open

A shorter cut after the first launch, following the game's sound setting, and real recordings of
its own sounds (it uses `splat.wav` and `pop.wav` now).
