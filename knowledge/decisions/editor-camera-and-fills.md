---
type: Decision
title: "Decision: The Editor Gets Its Own Camera, a Layer Slice and Box Fills"
description: "The world editor's camera is decoupled from the player's body (orbit/plan, streaming by its focus), gains a layer slice, and block work becomes server-checked box fills (up to 64^3 cells, protocol 14) for editors anywhere and plot builders in their own plots, undone through the Build undo machinery."
tags: [decision, editor, camera, fill, wire, game-design]
generated: { by: agent/mcp, at: "2026-12-01T12:57:10Z" }
status: stable
---

# Decision: editor camera, layer slice and box fills

Design: `docs/design/editor-camera-and-volumes.md` (settles bead `vox-6iq.4.12`). Implementation beads under `vox-6iq.4.12`.

## Context
The owner found the editor unusable for two reasons: moving around, and placing blocks one at a time without seeing the layout. Cause: the edit camera was the player's body (flight at `client::FLY`, collision, the server's move check, a fly-to that gets stuck) and every block edit had to be within 8 m of the eyes (`vox_core::edit::REACH`). At 0.25 m blocks a 1 m cube is 64 clicks.

## Decision
- **Editor camera** (`vox-world/src/editor/view.rs`): orbit, pan, zoom and a top-down Plan view round a focus point; the body stays still. `ToServer::View` is sent from the focus; the server already streams by the client's view without checking it against the body, so this needs no server change.
- **Layer slice**: a uniform in the block and fluid shaders hides everything above a chosen layer; picking ignores it.
- **Box fills**: `ToServer::Fill { id, min, max, block, mode }` (Solid, Hollow, Walls, Replace) and `ToClient::FillDone`, protocol 13 -> 14. At most 64 blocks a side (262,144 cells). Rules in `vox_core::edit::check_fill`.
  - `Role::Editor`: anywhere; cells in other people's plots left out (as Build).
  - `Role::Builder`: **plot builders included** (owner's choice), every column inside their own plots, else `NotYours`.
  - No reach check; the box must touch a chunk the player's interest holds (`TooFar` otherwise).
  - Rate: one entity-edit op plus a per-player cell bucket (262,144 burst, 262,144 a minute); one job at a time.
- Fills run on the Build queue (`BuildJob.node` optional), round-robin so a big fill doesn't block others, small fills (<= 64 cells) applied at once. Undo via `Unbuild`; fills can be redone (resent). `KEPT_CELLS_PER_PLAYER = 1 << 19` bounds undo memory.
- In edit mode a single block is a 1x1x1 fill: no reach limit, undoable.
- Play mode (`P`) returns to the follow camera at the body; the body is not teleported.

## Not decided
Teleporting an editor's body to the focus; an orthographic Plan view; copy/paste/rotate; client prediction of fills.


## As built (2026-12-01)
Built on branch `rethink-level-editor-view` (beads `vox-6iq.4.12.1` to `.19`, `vox-6iq.4.10`, `vox-6iq.4.10.1`). What implementation settled:
- **Rights on the client:** `ToClient::Rights { editor, plots: PlotRect{.., mine} }` (no account ids), sent after join, after the directory answers, and when plots change; an editor's flag is kept when the 5 s cache expires. Ghost and gizmo judge with it.
- **Entity edits by view:** `vox_core::edit::Ctx::reach` is a predicate; the server uses the player's streamed view (8 m without one). Builders' rights are unchanged.
- **Brushes place only into air** (`Replace { from: 0 }`); break clears the aligned cube.
- **Queue:** batches count examined cells; one job per account; fills of at most 64 cells apply at once; a fill whose rights are unknown waits for the directory.
- **WebGPU limit:** the slice lives in `BlockExt::relief.z`; a separate uniform made the block fragment stage use 13 uniform buffers (WebGPU allows 12) and the browser client stopped drawing. Keep new block-material uniforms packed into existing vectors.
- **E2E:** `tools/test/editor_e2e.py` (with `--own`) passed locally; not in CI; slow under software WebGPU.

# Related Concepts
- [Design (proposed): The World Editor on the Web](../architecture/world-editor-design.md): workshops and whole operations; this decision brings fill and replace to every world first.
- [Decision: A Live In-Browser World Editor Built on World Entities](world-editor.md): the editor this changes.
- [Decision: The World Editor's Scope](world-editor-scope.md): workshops and review for shipped worlds.
- [Project Audit (2026-11-28)](../status/project-audit-2026-11-28.md): found no block operations in the editor.
