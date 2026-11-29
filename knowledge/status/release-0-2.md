---
type: Status
title: Release 0.2.0 status (ready to tag)
description: "What release 0.2.0 contains, how it was verified, what is deferred and unmeasured; the tag is not cut."
tags: [status, release, 0.2]
generated: { by: agent/mcp, at: "2026-11-29T20:02:57Z" }
status: stable
stale_after: 2027-01-28
---

# Release 0.2.0 (ready to tag, not tagged)

Branch `v0.2` (cut from `origin/main` at f2f4441). Workspace version 0.2.0. Notes: `docs/releases/0.2.0.md`. Epic `vox-q6h`.

## What it contains
Plant collision, per-block state with protocol 13, fire (blocks and grown plants), leaf and ground snow, icicles, their drawing, far-field and render follow-ups. See [the decision](../decisions/block-state-fire-snow-collision.md).

## Verification
Unit, golden-determinism and WebSocket integration tests (`bins/vox-server/tests/fire.rs`, `state_wire.rs`), sonnet and opus reviews of every bead, real-GPU pictures (`tools/dev/state_shots.sh`), a bug sweep (`docs/design/bug-sweep-0.2.md`).

## Not measured
Chrome and other GPUs, iGPU frame rate after this release, Windows. Protocol 13 refuses older clients: the site's wasm and desktop clients must ship with the server.

## Deferred to 0.3
State in far tiles, char decay, a Wet kind, damage to players, binary-greedy mesher, octree summaries; README pictures are stale (`vox-q6h.25`).
