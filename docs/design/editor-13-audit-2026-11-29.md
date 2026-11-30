# World editor in the browser (#13): what exists and what is left, 2026-11-29

Issue #13 asked for an in-browser editor at `/edit?world=<id>` with Basic and Advanced modes and
live preview. Design: [world-editor.md](world-editor.md). Epic `vox-tol` (phases 1 to 5 closed),
audit epic `vox-6iq.4`.

## Built (checked against the issue's list)

| Issue item | State | Where |
| --- | --- | --- |
| Real game in the middle, panels around | Done | `/edit` page, `apps/site/src/features/editor/`, bridge in `crates/vox-world/src/editor/` |
| Basic: build with blocks | Done (blocks tool, undo of builds) | `BlockPalette.tsx`, server Build/Unbuild |
| Basic: place, move, resize portals | Done | `NewPortal.tsx`, `PortalInspector.tsx`, gizmos |
| Basic: pair two portals, or point one at a world (costs Authority) | Done, charged once (idempotent key, #54) | directory `game.rs`, `world.rs` |
| Basic: props from the catalogue | Done | `PropCatalogue.tsx`, `PlaceProp.tsx` |
| Advanced: sky, time, weather, hotbar, water | Done | `SettingsPanel.tsx` |
| Advanced: spawn and objective | Done | `SpawnObjective.tsx` |
| Advanced: any portal destination, closing atlas edges | Done | `PortalInspector.tsx`, settings |
| Advanced: prop states and channels | Done | `PropInspector.tsx` |
| Advanced: graph node inspector, preview, build | Done | `NodeInspector.tsx`, `NewNode.tsx` |
| Everyone there sees changes live | Done | entity edits are broadcast |

## Fixed in this pass (from the 2026-11-28 audit)

#51 portal limits in metres, #52 undo wedge, #54 charge on retry, #55 overlapping build undo (server
half), #56 presence and link state, #57 stale forms after a drag, #53 shown not a double charge,
and the keyboard slice of `vox-6iq.4.11`: Ctrl/Cmd+Z, Ctrl+Y, Delete, Esc (ignored while typing,
not repeated), confirms before Remove and Build, undo and redo disabled while the link is down.
`vox-6iq.4.17` (#55, page half): the page keeps build undo across a reconnect to the same world
(`EditorState::reset`, `History::keep_builds`); the server restores the kept build under its number
(`editor_unbuild_after_a_reconnect_restores_the_builders_build`).

## Left (each is a bead; none blocks calling #13's list built)

- `vox-6iq.4.18` undo of a paid portal refunds inside the minute; redo as a new purchase.
- `vox-6iq.4.11` (rest) undo and redo depth on the buttons needs a Rust event.
- `vox-6iq.4.10` preview the real rules (role and plots across the bridge; reach).
- `vox-6iq.4.12` design of block operations on existing worlds (box select, Fill, Replace, block undo).
- `vox-6iq.4.13` handles and picking for spawn, objective, node and biome paint.
- `vox-6iq.4.6` limits generated from `vox-core` into TypeScript (today a Rust test reads `state.ts`).
- `vox-6iq.4.14`, `.15`, `.16` doc rewrite, small page bugs, page structure and tests.
- `vox-tol.6.2` end-to-end browser test: `tools/test/editor_e2e.py` exists but needs a directory, a
  signed-in world and Chromium with WebGPU, so it was **not run here**.

Unmeasured here: any editor behaviour in a real browser (forms, gizmo drag, modals, keyboard).
