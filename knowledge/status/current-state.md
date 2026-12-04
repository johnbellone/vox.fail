---
type: Status
title: Current State of main (as of 2026-11-26)
description: "A dated snapshot of main (2026-12-03, release 0.4.0): maturity, metrics, what ships, what is unverified and what waits on the owner."
tags: [status, snapshot, main]
generated: { by: agent/mcp, at: "2026-12-04T08:44:16Z" }
status: stable
stale_after: 2026-12-26
---

# Current State of `main` (2026-12-04, release 0.4.0)

**Scope**: `main` plus branch `feat-0.4.1-into-0.4.0` (the 0.4.1 plan folded into 0.4.0, PR into `main`), prepared for the `v0.4.0` tag. The last tag is `v0.3.0` (2026-12-01); `launcher-v0.1.0` is published. Earlier snapshots: 2026-12-03, 2026-11-26.

## Maturity
Three releases tagged (`v0.2.0`, `v0.2.1`, `v0.3.0`); 0.4.0 next. vox.fail runs on Cloudflare (Worker, container, R2). The launcher ships on its own `launcher-v*` tag.

## Metrics (2026-12-04)
| Measure | Value |
| --- | --- |
| Tests | `cargo test --workspace` 3,097 pass, 0 fail; `vox-launcher` (own workspace) 108 pass; site 277, edge 93, launcher page 43 |
| Worlds | Limbo, home (a planet), yard, islands, sea, orbit, the Crypt (dungeon), void (benchmarks), as world folders in `data/worlds/` |
| Blocks | 160 base blocks and one hidden (`sodden_dirt`), shape variants to about 840 ids; 148 CC0 materials in 79 texture-array layers |
| Protocol | 17 (adds `PutScript` / `ScriptDone`; unreleased, so no bump) |
| R2 buckets | `vox-packs` (signed packs, uploaded), `vox-dl`, `vox-originals`, `vox-support` (30-day rule), `vox-symbols` |

## What 0.4.0 adds
The block catalogue with photo textures, shapes, working blocks, circuits, `Charged` and reactions; signed packs (which may carry circuits and reactions); content packs; Lua triggers with the editor's Scripts panel and trigger tool; the planet with a far-tile cache shared in `vox-host`; Limbo, respawning, the fall from orbit; the desktop launcher; support bundles (crash prompt, Show everything, Save, Send to a private bucket, moderator read route, server bundles, split symbols; `decisions/support-bundles`); the hotbar back, default controls, UI fonts and icons. Notes: `docs/releases/0.4.0.md`.

## Unverified
- The live site serves `/packs/<hash>` only after the 0.4.0 Worker deploys (the tag); the browser smoke test on vox.fail waits for it. The bucket holds every planned file, and the Steam pack fetch passed against it through the Worker code run locally.
- The symbols upload to `vox-symbols` has not run on a tagged build (`R2_SYM_*` secrets unset).
- Texture memory and frame time measured on one integrated GPU only.

## Waiting on the owner
Tagging `v0.4.0` after the merge; Steamworks and signing items as in `status/roadmap`.
