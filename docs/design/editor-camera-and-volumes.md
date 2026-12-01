# Design: the editor's own camera, layer slice and box fills

Status: **built** · 2026-12-01 · settles bead `vox-6iq.4.12` (block operations); see *As built* at the end

Builds on: [world-editor.md](world-editor.md) (the editor as built),
[chunk-streaming.md](chunk-streaming.md) (streaming by view), [block-scale.md](block-scale.md)
(quarter-metre blocks). Overlaps: [world-editor-workshops.md](world-editor-workshops.md) proposes
`Op` Fill / Replace / Paste for workshop worlds only; this document brings fill and replace to
every world now, and the workshops rewrite (`vox-6iq.4.14`) should build on it.

## Summary

The editor is hard to use for two reasons the owner named: **moving around**, and **placing
blocks one at a time without seeing the layout**. Both come from one fact: the edit camera *is*
the player's body. In edit mode the player only flies (`editor/camera.rs`, `EDIT_FLY =
client::FLY`, 7 m/s), with collision and the server's move check, a fly-to that gives up when
something solid is in the way, and every block edit within 8 m of the eyes
(`vox_core::edit::REACH`, checked by `within_reach` in `bins/vox-server/src/world.rs`). A block
is 0.25 m, so a 1 m cube is 64 clicks.

Three changes, in order:

1. **A free editor camera** that is not the body: orbit, pan and zoom round a focus point, a
   top-down view, and chunks streamed round the focus. The body stays where it was.
2. **A layer slice**: hide everything above a chosen height, so a floor plan and the inside of a
   building can be seen and edited.
3. **Box fills**: one server-checked message fills, hollows, walls or replaces a box of up to
   64 × 64 × 64 blocks (16 m a side), in any world, for editors anywhere and for plot builders in
   their own plots, undone with the same machinery as Build. In edit mode a single block is a
   1 × 1 × 1 fill, so it has no reach limit and can be undone.

Then a **play toggle** back to the normal camera at the body.

## What stays the same

- The server orders everyone's edits; nothing about persistence, snapshots or the edit log
  changes (fills are applied as ordinary edits, as Build is).
- Plots and roles: `vox_core::edit::Role` (`Builder`, `Editor`) as the server works it out today
  (`role_of`, the directory's answer, `--editors-all` on local worlds).
- The editor stays a page feature of the browser client (`EditorPlugin`, `editor/mod.rs`).
- Ordinary play: outside edit mode nothing changes (reach, single `Edit`s, the follow camera).

## 1. The editor camera (client only)

### Behaviour

A new `editor/view.rs` in `vox-world` owns an `EditorView` resource:

| Field | Meaning |
| --- | --- |
| `focus` | the point orbited, metres, clamped to the world's bounds |
| `yaw`, `pitch` | as `client::camera::facing` uses them; pitch clamped to -89°..-5° |
| `distance` | camera to focus, metres, 2 to 120 |
| `mode` | `Orbit` or `Plan` (straight down, north up) |
| `active` | false in play mode (section 4) |

While `active`, `client::camera::camera` uses the editor view's `at` and `dir` in place of the
follow camera (one early branch, as the watcher's drift already does), and `client::controls`
does not move the body (the body stands still; its poses keep going out, so others see the author
standing where they left it).

Inputs (the browser has no pointer lock in edit mode; these are raw mouse and keys, read only
while the pointer is over the game and no text field has focus):

| Input | Does |
| --- | --- |
| right-drag | orbit (yaw and pitch). A right click that moved under 4 px is still `Place` |
| middle-drag | pan the focus in the view plane. A middle click that moved under 4 px is still `Pick` |
| wheel | zoom towards the point under the pointer (distance × 0.85 a notch) |
| W A S D | pan the focus on the ground plane, speed proportional to `distance` |
| Space / Shift | raise / lower the focus |
| F | focus on the selection, else on the block under the pointer |
| Home | focus back on the body |
| V | toggle `Orbit` / `Plan` |
| P | play mode (section 4) |

The keys are checked against `input/bindings.rs` so none shadows a binding still live in edit
mode; `Fly` (F) and `View` (V) mean nothing while the editor view is active.

`Command::FlyTo` (the entity list's "click to fly") moves the **focus** to the entity
(`editor/camera.rs::fly_target` gives the spot) with a short ease, no body movement, so it can
no longer get stuck. `editor/camera.rs`'s flight stays for play mode.

`Plan` is a perspective camera looking straight down (pitch -89.9°) in v1. An orthographic
projection is a later step: it touches fog, the far rings and picking, and is not needed to
see a layout.

### Streaming follows the focus

The server already streams by what the client asks (`ToServer::View`): it clamps the centre to
the world's bounds and does not compare it with where the player stands (`world.rs`, the
`ToServer::View` arm). So the client sends its view from the focus: `WorldClient::view_now`
takes its centre from a new `view_from: Option<[f32; 3]>` (blocks), set by the editor view
while active and cleared in play mode. The radius stays the granted one (64 m browser). The
focus is clamped so the camera never looks at ground more than the view radius from it:
`distance` is capped at 120 m, and picking (`editor/pick.rs::PICK_REACH`, 100 m) already
reaches that far.

No server change is needed for this part. A world that would rather not stream round a camera
far from the body can be added later as a world setting; it is not needed for plot builders,
whom the fill rules below already confine.

## 2. The layer slice (client only)

`EditorSlice { top: Option<i32> }`, a block height. When set:

- the block material (`assets/shaders/block.wesl`, the spare `z` of `BlockExt::relief`: a uniform
  of its own would be the stage's 13th, over WebGPU's limit of 12) and
  the fluid material (`assets/shaders/fluid.wesl`, `fluid::FluidMaterial`) discard fragments whose world y is above `(top + 1) ×
  BLOCK_M`. The height is a material uniform set from the resource, `f32::INFINITY` when off,
  so the shaders carry no `@if` and nothing changes when the slice is off;
- picking ignores cells above `top` (the solid test in `editor/pick.rs` and the ray used for
  blocks);
- a grid is drawn on the plane at the top of layer `top` (gizmo lines, 1 m major, block minor,
  within 16 m of the focus).

Keys: `\` toggles the slice at the focus's height; `[` / `]` move it a block, with Shift a metre
(4 blocks). The page shows the height and a slider (`Command::Slice`). Props, entities, plants
and fire are not cut in v1 (noted in the page); far rings are not cut (the slice is for close
work).

## 3. Box fills (wire, server, client)

### The message (protocol 14)

```rust
// vox_core::wire, added last so older messages keep their numbers
ToServer::Fill { id: u32, min: Cell, max: Cell, block: u16, mode: FillMode }
ToClient::FillDone { id: u32, seq: u64, changed: u32, left: u32 }

pub enum FillMode {
    Solid,            // every cell becomes `block` (block 0: clear the box)
    Hollow,           // the shell becomes `block`, the inside becomes air
    Walls,            // the four vertical sides only
    Replace { from: u16 }, // only cells now holding `from` become `block`
}
```

`min` and `max` are inclusive corners; the server orders them (`min` per axis) before anything
else. `vox_core::edit` gains `check_fill(&FillCheck, a, b, block, mode) -> Result<(min, max,
count), EntityWhy>` (the ordered box and the cell count), `fill_cells(min, max, mode) -> impl
Iterator<Item = (Cell, bool)>` (the cells a mode touches, `true` where the cell gets the block and
`false` where Hollow clears it, in x, z, y order with y innermost so a column's change reaches one
chunk at a time) and `fill_count`.
Both are pure and tested in `vox-core`. Refusals reuse `EntityWhy` (no new variants).

`PROTOCOL` goes from 13 to 14 (`crates/vox-core/src/wire.rs`); the wire test that pins message
numbers gains the two new ones.

### The rules (`check_fill` and the server)

In order; the first that fails refuses the whole fill:

1. **Size**: each side 1 to 64 blocks, so at most 262,144 cells (`MAX_FILL_SIDE = 64`,
   `MAX_FILL_CELLS = 64³`). Over: `TooBig`. Coordinates are checked with checked arithmetic
   (`max - min + 1` cannot overflow on wasm32 or natively).
2. **Block**: in the world's palette (or 0), and `from` too for `Replace`. Else: `Invalid`.
3. **World**: the box inside the world's bounds. Else: `Outside`.
4. **Rights**:
   - `Role::Editor` (the world's owner and named editors, or everyone on `--editors-all`): any
     box. Cells in other people's plots are **left out** (as Build does today in
     `expand_node`), not refused, and counted in `left`.
   - `Role::Builder` (everyone else signed in): every column of the box must lie in plots
     where the account is a builder (one plot or several touching ones). Else: `NotYours`.
     A builder with no plot cannot fill.
   - Guests (no account) on a world without `--editors-all`: `NotYours`.
5. **In view**: the box must touch a chunk the player's current `Interest` holds (the server
   already tracks it), so a client fills only what it is streaming. Else: `TooFar`. There is no
   distance check against the body.
6. **Rate**: one op from the existing entity-edit bucket (`EDIT_RATE`, 10 a second), and the
   cells from a new per-player cell bucket: 262,144 cells burst, refilled at 262,144 a minute
   (`FILL_CELLS_PER_MINUTE`). Over either: `TooFast`. A single-block fill costs one op and one
   cell, so drag-painting at a few blocks a second never notices.
7. **One at a time**: a player (an account, when signed in, so several connections do not
   multiply it) with a fill, build or undo still running gets `Unavailable` (as `start_unbuild`
   does).

`Replace` picks its cells when the fill is queued: a cell someone changes while the job waits is
still written (undo stays safe, as it checks each cell). A batch is at most `BUILD_PER_TICK` cells
looked at, changed or not, so a fill that changes nothing cannot run whole in one tick.

A cell where a colliding prop stands keeps its block for a solid fill (as `build_step` already
skips them) and counts in `left`. Air written over air, and a block written where that block
already is, are not changes and are not recorded.

### Applying: the build queue, shared

A fill becomes a `BuildJob` like a node's Build: `BuildJob.node` becomes `Option<EntityId>`
(None for a fill), and `build_step` applies it `BUILD_PER_TICK` (4,096) blocks a tick, sending
`Applied` and whole chunks exactly as it does for builds. A full 64³ fill takes about 6.4 s
at 10 ticks a second. When it ends the sender gets `FillDone` (changed and left counts) instead
of `EntityDone`; a build still gets `EntityDone`.

Two changes to the queue so a big fill does not hold up everyone else:

- `build_step` takes jobs **in turn**: after a job's batch it goes to the back of the queue
  instead of the front, so a one-block fill waits at most one batch per other running job.
- A fill of at most 64 cells is applied at once in the message's own handling (the same
  code path, one batch), so clicks feel immediate.

Builds keep their world-wide `BUILD_EVERY` gap; fills do not take that slot (their rate is the
per-player buckets above).

### Undo and redo

A finished fill is kept like a finished build (`KeptBuild { build: id, changed }`, per
connection, at most `KEPT_BUILDS`, moved to the account when its player leaves), and undone with
the existing `ToServer::Unbuild { build: id }`: the server puts back each cell that still holds
what the fill put there and leaves the rest (`left`), answering `FillDone`. Cells another build
relied on are dropped from the kept record as today (`rely_on`).

Memory: `KeptBuild` holds 16 bytes a cell. Builds were capped at 32,768 cells, so eight of them
held at most 4 MB a player; eight full fills would hold 32 MB. A new cap,
`KEPT_CELLS_PER_PLAYER = 1 << 19` (524,288 cells, 8 MB), drops the oldest kept fill or build
first once a player's kept cells pass it. `KEPT_CELLS_AWAY` (2,097,152 cells) already bounds
accounts that left.

On the client, `editor/undo.rs` gains a fill step: undo sends `Unbuild` (as for a build).
Unlike a build, a fill **can be redone**: redo sends the same `Fill` again under a new id, which
becomes a new step. The page's undo and redo cover block work at last.

### The client

- **Prediction**: none in v1. The preview (below) stays drawn until the fill's `FillDone` or
  refusal arrives; the blocks themselves arrive as `Applied` and chunks, as for builds.
- **The Box tool** (`Tool::Box`, new): press on a block face to set the first corner (the cell
  on the face's outer side, or the face's own cell when the mode is `Replace` or the block is
  air), drag across to set the opposite corner in that layer, release. The height is then 1;
  `↑` / `↓` (Shift: a metre) or dragging the box's top handle (`editor/gizmo.rs`) sets it.
  The preview is a translucent box with its size in metres and blocks and its cell count, red
  with the reason when the rules would refuse it (size, outside, not yours: the role and plots
  come across the bridge from `vox-6iq.4.10`). Enter or the page's Fill button sends it with
  the page's mode and block; Esc drops it.
- **The Blocks tool, as brushes**: a brush size of 1 block, 1 m, 2 m or 4 m. A click is one
  `Fill` of the size's cube aligned to its own grid, on the clicked face's outer side. A place
  fills only the cube's air (`Replace { from: 0 }`), so a big brush never overwrites what is
  there; a break is Solid with block 0 on the clicked side. Holding repeats the click at the
  build repeat's pace, one fill each. A 1-block brush is a 1 × 1 × 1 fill, so blocks too have no reach limit in edit mode
  and can be undone.
- **The bridge** (`editor/bridge.rs`, mirrored in `apps/site/src/game/editor.ts` and
  `editor.samples.json`): commands `Tool { tool: "box" }`, `FillMode { mode, from? }`,
  `Brush { size }`, `Slice { top: number | null }`, `View { mode: "orbit" | "plan" }`,
  `Play { on }`, `Fill {}` (send the current box); events `Box { min, max, cells, why? }`,
  `FillDone { ref, changed, left }`, `Slice { top }`.
- **The page** (`apps/site/src/features/editor/`): a Box tool in `ToolRail.tsx`, a mode
  picker (Solid, Hollow, Walls, Replace, Clear) and the brush size beside the block palette,
  the slice height and Plan toggle in the header, the box's size and a Fill button in the
  inspector.

### Rights on the client (`vox-6iq.4.10`)

The ghost and gizmo judged every edit as an editor with no plots, so a plot builder only learnt
"not yours" after sending. Protocol 14 adds `ToClient::Rights { editor: bool, plots:
Vec<PlotRect> }`, `PlotRect { x0, z0, x1, z1, mine }` (at most `MAX_RIGHTS_PLOTS`, 1,024). The
server sends it after `Welcome`, when the directory answers the player's role, and when the
plots change. It never sends account numbers: `mine` says whether the player builds there. The
client's previews (ghost, gizmo, the box) judge with it.

### Entity edits are checked by view too (`vox-6iq.4.12.19`)

With the body standing still, moving a portal or prop farther than 8 m from the body would be
refused. Entity edits (`Put`, `Remove`, `Build`) use the same rule as fills: a cell is in reach
when its chunk is in the player's streamed view; a player who has sent no view keeps the 8 m
reach. `vox_core::edit::Ctx` takes the reach as a predicate, so the server and the client's
ghost ask the same question.

## 4. Play mode

`P`, or the page's Play button: the editor view goes inactive, the camera returns to the follow
camera at the body, and the controls walk the body again; `view_from` is cleared so streaming
follows the body. `P` again returns to the editor view where it was. The body does **not** jump
to the focus: the server's move check would refuse it. Putting the body at the focus for
editors (a server-side teleport for `Role::Editor`) is an open question below.

## Security

- `Fill` is untrusted input: corners checked as above before any allocation; `fill_cells` is an
  iterator, so no 262,144-cell vector is built up front beyond what the job holds (the job
  itself holds `(cell, block)` pairs, as builds do, so its memory is bounded by
  `MAX_FILL_CELLS`).
- A builder cannot reach outside their plots; an editor's fill leaves other people's plots
  alone, as Build does.
- The per-player cell bucket plus "one job at a time" bound the work one player can queue; the
  round-robin queue bounds how long it can delay others.
- Entity edits share the fills' reach: an editor (or anyone on an `--editors-all` world) may
  place, move or remove entities anywhere their clamped view reaches, which can be anywhere in
  the world. Rights do not change: a builder still edits only their own plots' portals and props.
  A painted biome's middle is measured at the body's height, so it can be refused when the camera
  is far above or below the body.
- Streaming by the focus lets an editing client see any part of the world within its bounds.
  Worlds are public spaces; nothing secret lives in blocks.

## Testing

- `vox-core`: `check_fill` (each rule and its refusal, builder over two touching plots, a box
  with a side of 65, corners given high-to-low, extreme coordinates without overflow) and
  `fill_cells` (counts and shapes for each mode on small boxes).
- `vox-core::wire`: round trip and message numbers for `Fill` and `FillDone`; `PROTOCOL == 14`.
- `vox-server`: a fill applies and answers `FillDone`; a builder's fill outside their plot is
  refused; an editor's fill skips a foreign plot (`left`); undo puts back only unchanged cells;
  a 1-block fill during a big one finishes within one batch; the kept-cells cap drops the
  oldest; out of view is `TooFar`; over the cell bucket is `TooFast`.
- `vox-world`: the editor view's maths (orbit clamps, pan speed, focus clamped to bounds,
  `view_now` uses `view_from`), the slice's pick filter, the box tool's corner logic, undo and
  redo of fills in `undo.rs`, the bridge samples.
- End to end: `tools/test/editor_e2e.py` gains a box fill and its undo.

## Open questions

1. **Bring the body to the focus** for editors (a teleport the server allows `Role::Editor`),
   so play mode starts where you were looking. Needs a rule in `vox_core::moves`.
2. **Orthographic Plan view**, and plan drawing tools (lines, rectangles, flood fill on a layer).
3. **Copy, paste, rotate and mirror** of a box: the same job and undo, with a clipboard of
   cells on the client and a size cap on the wire. After fills prove out.
4. **Predicting fills** on the client for small boxes, if the round trip feels slow.

## Plan (beads): done

All rows are done as of 2026-12-01; *As built* below lists what implementation settled.

Under `vox-6iq.4.12` (`vox-6iq.4.12.1` to `.18`; `bd show` each for its files and acceptance). Writers are haiku-sized; each group ends in a sonnet review (`.5`, `.8`, `.11`, `.16`); the client bead `.12` holds the bridge and undo, `.13` the Box tool; `.17` is the end-to-end test.

| Bead | Work | Depends on |
| --- | --- | --- |
| camera (`.1`) | `editor/view.rs`: `EditorView`, inputs, `camera()` branch, controls hold the body still, FlyTo moves the focus | |
| stream (`.2`) | `WorldClient::view_from`, `view_now` uses it; the editor view sets and clears it | camera |
| slice (`.3, .4`) | `EditorSlice`, the shader uniform in `block.wesl` and `fluid.wesl`, pick filter, grid, keys | camera |
| core (`.6`) | `FillMode`, `check_fill`, `fill_cells`, constants, tests (`vox-core::edit`) | |
| wire (`.7`) | `ToServer::Fill`, `ToClient::FillDone`, protocol 14, wire tests | core |
| server (`.9, .10`) | the `Fill` arm, rules, cell bucket, `BuildJob.node: Option`, round-robin, small-fill fast path, `FillDone`, `KEPT_CELLS_PER_PLAYER`, tests | wire |
| client (`.12, .13`) | `Tool::Box` and brushes, preview, undo/redo steps, bridge commands and events, samples | wire, `vox-6iq.4.10` |
| page (`.14`) | Box tool, mode picker, brush size, slice and Plan controls, Fill button; `editor.ts` | client |
| play (`.15`) | play toggle (`P`, page button) | stream |
| docs (`.18`) | `docs/help/editor.md`, `world-editor.md` *As built*, AGENTS.md protocol number | page, play |

## As built (2026-12-01)

What implementation settled, beyond the sections above:

- **Rights** (`ToClient::Rights { editor, plots }`) are sent after `Welcome`, once the directory has
  answered the player's role, and again only when a plot change alters them (`world.rs`,
  `rights_for`, `send_rights`). An editor's flag is kept when the directory's answer expires
  (`EDITOR_CACHE`, 5 s), so a poll after the cache runs out does not tell an editor they are not
  one. A receiver refuses a list over `MAX_RIGHTS_PLOTS` (1,024) or with a reversed rectangle
  (`sane_rights`).
- **Entity edits** (`Put`, `Remove`, `Build`) are checked by view, as fills are: in reach when the
  chunk is in the player's streamed view. A player who has sent no view is checked by the nearest
  cell to their position, as an edit has always been (`vox_core::edit::Ctx::reach`, `reach_from`).
- **Brushes** place with `Replace { from: 0 }`, so only air is written. A break is a solid fill of
  air over the cube (`editor/fill.rs::brush_spec`).
- **The box stays until its answer.** A refused fill brings the box back to be adjusted; a finished
  one clears it (`BoxState::Sent`). The bridge sends `NoBox` when there is no box, and echoes
  `Slice`, `View` and `Play` events, so the page follows the keys.
- **Batches count examined cells.** A fill job looks at at most `BUILD_PER_TICK` (4,096) cells a
  tick, changed or not, so a fill that changes nothing cannot run whole in one tick
  (`world.rs`, `build_step`).
- **One job per account.** A fill, build or undo is refused `Unavailable` while the account (or the
  connection) has another job running (`world.rs`, the fill arm).
- **Replace picks its cells at queue time.** A cell someone changes while the job waits is still
  written; undo checks each cell.
- **Undo of a fill** puts back only the cells that still hold what the fill wrote, and its answer
  counts the rest as `left`. Redo sends the same box again under a new number (`editor/undo.rs`).
- **Play mode keeps play across travel.** A world that becomes ready while the author is playing
  starts in play (`EditorView::for_ready_world`).
- **Clicks in play mode are the player's.** The editor view takes no mouse or key input while it is
  inactive, so `client::controls` acts on them as in play.
- **The slice rides in `BlockExt::relief.z`.** A binding of its own made the block material's
  fragment stage use 13 uniform buffers, and WebGPU allows 12: the browser client stopped
  drawing. The end-to-end run found it.
- **A fill waits for the directory.** When the account's rights are not known (the kept answer
  lasts `EDITOR_CACHE`, 5 s), the fill is held while the directory is asked, as an entity edit is,
  and judged when the answer comes (`Player::pending_fill`, `editor_answer`).
- **The page's Slice switch starts at layer 0** (`EditorHeader.tsx`); the layer field then sets it.
  The `\` key starts the slice at the focus's layer instead.

Known gaps:

- Play mode does not bring the body to the focus (open question 1). The server's move check would
  refuse the jump.
- Ghost reach is approximate. The client's loaded chunks differ a little from what the server
  streams (`editor/ghost.rs`, the `loaded` field); the server makes the real call.
- The browser end-to-end test, `tools/test/editor_e2e.py`, is not run by any workflow in
  `.github/workflows/`. It passed locally (2026-12-01: a portal placed and seen from a second
  account, a 40-cell box fill, its undo, a refusal) against a directory with `--world yard` and
  `--world void`, the yard world with the directory's key, and `--own` making the account the
  yard's owner. With software WebGPU on a loaded machine it is slow and sometimes times out.
