---
type: Status
title: "Documentation Drift: Where the Docs Disagree with the Code"
description: "A list of stale or contradictory statements in docs/PROJECT.md and the READMEs, so agents know which source to trust."
tags: [status, documentation, drift]
generated: { by: agent/cli, at: "2026-11-29T04:28:33Z" }
status: stable
stale_after: 2026-12-26
---

# Documentation Drift

**Trust order**: code and `git log` first, then this bundle, then the READMEs and `docs/`, then `docs/avatar/PROJECT.md`, then `docs/avatar/manual.md`.

## Sync of 2026-11-28 (bead `vox-2yb`)
Read-only reviewers checked the operator docs, AGENTS.md and the design documents' status lines against the code on `v0.2`; the fixes were applied the same day.

**Fixed:**
- `README.md` rewritten in plain English with no bead ids or dates: current worlds, the editor, the far view, biomes, a "Where it stands" section (what works, what is missing), latest tag 0.1.2.
- `docs/vox/README.md`: voice radius default is 64 blocks (16 m), not 32 (also in `bins/vox-server/src/main.rs`'s doc comment); plot limits (12 m from spawn, last stood within a week, two portals); raid Authority at most twice a day; the atlas `--world` id must be the tile's name; a new section of flags no doc covered (caps, snapshots and restore, `--trust-moves`, `--props`, host instance flags, far-view clamps, client `VOX_TOKEN`, directory limits).
- `deploy/README.md`: the front page wakes the container (it was said not to); downloads come from `--download` flags and the release's files (named); `-p vox-server` added to the self-host build; tunnel routes keep `/w/<id>/link` refused; `--public-url` must be changed when self-hosting.
- `deploy/helm/README.md`: no dungeon copies or atlases (needs vox-host); vox.fail has no tunnel. `deploy/steam/README.md`: assets about 125 MB.
- `docs/help`: the Dark Sea, orbit and the Crypt added to the worlds page.
- `AGENTS.md`: layout rows for unlisted modules, data, tools, CI and the Bun workspace; `check_links.sh` exists; `Travel`/`Through` fields; world-to-world links; the far-march pass is WGSL; protocol 12; design-document statuses; a decisions paragraph; known gaps refreshed with the audit's findings.
- Design status lines: `block-scale`, `name-change` built; `props`, `world-graph-and-art`, `world-scaling`, `world-network` partly built; `world-format` phases 1 and 2; `chunk-streaming` title; `cloudflare-hosting` deployed by tags.

**Still unchecked or left:**
- The player-help pages beyond the worlds page (controls, building, editor, voice, accounts, troubleshooting, FAQ): the reviewer for them stopped on a usage limit. Bead `vox-ne8`.
- ADR statuses: all six read "proposed" though 0004 and 0005 step 2 are partly in code.
- Unverified in `deploy/README.md`: the $5 plan price, the WebGPU browser list, release time, the browser client's compressed size.
- `docs/avatar/PROJECT.md` and `manual.md` (the 2026-11-26 rows below) were not re-checked.

## Older rows (checked 2026-11-26, main at 7c4e517)

| Statement in docs | Reality |
| --- | --- |
| PROJECT.md: "about 12,800 lines in 26 files" for the app | 23,881 lines in 70 files (`bins/block-avatar`), plus 2,167 in `avatar-voice` |
| PROJECT.md: 200 tests | 256 pass (+1 ignored) |
| PROJECT.md: "Not a git repository" (risk 14) | Git repo with a GitHub remote |
| PROJECT.md: `main.rs` 2,260 lines, flat `src/` module table | Folders under `bins/block-avatar/src/`; `main()` about 60 lines |
| PROJECT.md: Caddyfile deployment | Cloudflare (`deploy/`) |
| PROJECT.md: no position checks (risk 22); relay has no limits (risk 16) | Move checks and relay limits exist |
| manual.md says `cargo run --release` | Broken in a virtual workspace; use `cargo run --release -p block_avatar` |
| `visual.yml`/`windows.yml` use `lfs: true` | No `.gitattributes`; LFS not in use |

## Maintenance rule
When a number in this bundle disagrees with a fresh measurement, update the concept rather than adding a new one.

# Related Concepts
- [Restructure and Follow-on Work (the former branch, now on main)](restructure-and-follow-on-work.md): docs also changed with the restructure
