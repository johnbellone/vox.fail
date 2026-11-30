---
type: Decision
title: "Decision: Optional steamworks crate for Steam sign-in (feature steam, off by default)"
description: "vox-client gets the steamworks crate behind an off-by-default cargo feature, plus ureq for one POST to the directory; wasm and default builds are unaffected."
tags: [decision, steam, dependency]
generated: { by: agent/mcp, at: "2026-11-30T02:14:45Z" }
status: stable
---

# Decision

`vox-client` gets `steamworks = 0.13` (optional, non-wasm only) behind the cargo feature `steam`, and `ureq = 3` (non-wasm only, already in Cargo.lock through block_avatar) for the one HTTP POST to `/api/steam/ticket` (issue #36, beads vox-9re, vox-cx8).

- Optional and off by default: the default build, the wasm build and the workspace check do not compile the Steam SDK.
- Only the Steam build enables it. `steam.yml` does not pass `--features steam` yet.
- Needs Steam's API library at run time: `steamworks-sys` bundles the Steamworks SDK redistributable and copies `steam_api64.dll`, `libsteam_api.so` or `libsteam_api.dylib` into cargo's OUT_DIR. The depots must ship it beside `vox-client` (see `deploy/steam/README.md`). On Linux the binary does not find it without `LD_LIBRARY_PATH`; no `$ORIGIN` run path is set yet.
- Licence: shipping the redistributable is under the Steamworks SDK licence.
- Wasm unaffected: the module and both dependencies are `cfg(not(target_arch = "wasm32"))`.
- Verified here: crates.io reachable; `steamworks 0.13.1` and `steamworks-sys 0.13.0` build with `cargo check -p vox-client --features steam --locked`; a run with `VOX_STEAM_APP_ID=480` and Steam not running reports that Steam is not running and continues as a guest. Not run against real Steam.

# Related Concepts
- [Decision: Open-issue sweep of 2026-11-29](issue-sweep-2026-11-29.md): the directory side of the ticket sign-in
