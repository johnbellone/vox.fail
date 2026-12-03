---
type: Status
title: Current State of main (as of 2026-11-26)
description: "A dated snapshot of main (2026-12-03, release 0.4.0): maturity, metrics, what ships, what is unverified and what waits on the owner."
tags: [status, snapshot, main]
generated: { by: agent/mcp, at: "2026-12-03T16:09:16Z" }
status: stable
stale_after: 2026-12-26
---

# Current State of `main` (2026-12-03, release 0.4.0)

**Scope**: `main` at `0b30837` (PR #90 merged), prepared for the `v0.4.0` tag on branch `release-0.4.0`. The last tag is `v0.3.0` (2026-12-01). Earlier snapshots: 2026-11-26 (pre-release, before any tag).

## Maturity
Three releases tagged (`v0.2.0`, `v0.2.1`, `v0.3.0`); 0.4.0 next. vox.fail runs on Cloudflare (Worker, container, R2). The launcher ships on its own `launcher-v*` tag.

## Metrics (2026-12-03)
| Measure | Value |
| --- | --- |
| Rust | about 190k lines (all tracked `.rs`) |
| Tests | `cargo test --workspace` 2,963 pass, 0 fail; `vox-launcher` (own workspace) 100 pass |
| Tracked files | 2,233 |
| Worlds | Limbo, home (a planet), yard, islands, sea, orbit, the Crypt (dungeon), void (benchmarks), as world folders in `data/worlds/` |
| Blocks | 160 base blocks and one hidden (`sodden_dirt`), shape variants to about 840 ids; 148 CC0 materials in 79 texture-array layers |
| Protocol | 17 |
| Open | 3 GitHub issues; 164 open beads (audit follow-ups, the editor, chunk streaming, installers) |

## What 0.4.0 adds
The block catalogue with photo textures, shapes, working blocks, circuits, `Charged` and reactions; signed packs; content packs (blocks, props, scripts); Lua triggers; the planet, Limbo, respawning and the fall from orbit; the desktop launcher; the hotbar back, the reference game's default controls, new UI fonts and icons. Notes: `docs/releases/0.4.0.md`.

## Unverified
- The browser client taking the official pack by hash (R6.3) on a real deployment; the Steam CI pack fetch (dry run only).
- Texture memory and frame time measured on one integrated GPU only (`docs/design/block-catalogue-measurements.md`); no browser, phone or discrete GPU numbers.

## Waiting on the owner
The `vox-packs` and `vox-dl` R2 buckets and the upload of the signed packs (`vox` v3, `vox-textures` v2) before the tag; Steamworks and signing items as in `status/roadmap`.
