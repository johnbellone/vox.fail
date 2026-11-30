---
type: Decision
title: "Studio intro drawn live in the engine, prototyped as examples"
description: "The Machine Ink desktop intro is rendered live by Bevy (not a video file), with candidates prototyped as vox-client examples on a shared harness and recorded by tools/dev/intro_lab.sh."
tags: [intro, branding, vox-client, shaders, decision]
generated: { by: agent/cli, at: "2026-11-30T20:20:15Z" }
status: draft
---

## Decision

The studio intro ("Machine Ink", desktop only) is drawn live by the engine rather than played
from a video file, and candidates are built as `vox-client` examples
(`bins/vox-client/examples/intro_*.rs`) on a shared harness (`bins/vox-client/src/intro.rs`).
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
- Shaders (bins/vox-client/examples/intro_fx/, assets/shaders/intro_*.wesl), every candidate
  using at least one: paper, wet-to-dry ink and brushed metal with a deboss (bump/normal
  mapping), ray-marched metaball liquid ink (32 balls a material; several materials for a long
  stream), a ray-marched nebula, and a toon shader with halftone dots.
- On non-HDR cameras a custom shader must tone map itself (`@if(TONEMAP_IN_SHADER)`), or it
  will not match StandardMaterial surfaces; guard every `tone_mapping` call with it.
- Per-block materials (Inked has about a thousand) must be touched only while they change:
  rewriting every asset each frame re-sends them all to the GPU.
- The owner dropped the live-world candidate (2026-11-29). Six remain: ink drop, plotter, squid,
  inked, letterpress, big bang (the owner's own idea).

## Open

Which candidate (or mix) ships, and moving it into the client's start (first launch full, short
cut after, skippable, silent when muted, real recordings of its own sounds).
