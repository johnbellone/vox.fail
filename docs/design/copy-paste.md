# Design: copy and paste of a box

Status: **proposed** · 0.5 · settles bead `vox-5b3.11`; nothing here is built

Builds on: [editor-camera-and-volumes.md](editor-camera-and-volumes.md) (box fills as built; its
open question 3 asks for this, line 313), [world-editor-workshops.md](world-editor-workshops.md)
(proposes `Paste` and a clipboard of structures, for workshop worlds),
[world-format.md](world-format.md) (structures and entitlements),
[block-catalogue.md](block-catalogue.md) (shape variants).

## Summary

The Box tool can fill, hollow, wall and replace a box of up to 64 × 64 × 64 blocks. It cannot
repeat what you built. This adds two server-checked steps on top of the same job and undo:

1. **Copy**: you mark a box; the server reads its blocks and keeps them as your clipboard.
2. **Paste**: you pick a spot, a turn (0 to 3 quarter turns about the vertical axis) and whether to
   mirror; the server writes the clipboard there as one job, one `FillDone` and one undo step.

The clipboard lives **on the server**, per connection. The client never holds the cells, so
nothing large crosses the wire. Rotation and mirror also turn the shape variants that have a
facing (stairs, doors, trapdoors, gates, torches, levers, buttons, relays), so a stair still
climbs the right way.

## What stays the same

- The server orders and applies every edit (`bins/vox-server/src/world.rs`); a paste is a
  `BuildJob` with no node, as a fill is (`world.rs:4572`), applied by `build_step` in batches of
  `BUILD_PER_TICK` (4,096, `world.rs:225`) and answered with `ToClient::FillDone`
  (`world.rs:4765`).
- Rights are `vox_core::edit::Role` and the plots, judged the way `check_fill` judges
  (`crates/vox-core/src/edit.rs:589`). Plots, bounds, the cell bucket and the one-job-per-account
  rule are the fill's.
- Undo is `ToServer::Unbuild` over a `KeptBuild` (`bins/vox-server/src/lib.rs:432`), with the
  kept-cells caps (`KEPT_BUILDS` 8, `KEPT_CELLS_PER_PLAYER` 2^19, `lib.rs:443`, `lib.rs:448`).
- Per-block state (char, snow, wet, charged) is not copied. A pasted block starts as a placed
  block does. Props, portals and other world entities are not copied: this is blocks only.

## 1. Where the clipboard lives

**Server, per connection** (chosen). **Client** is the alternative.

| | Server | Client |
| --- | --- | --- |
| Wire | `Copy` and `Paste` are about 20 bytes each | the cells must cross the wire in both directions |
| Size limit | none beyond the cap below | a full box is 64³ = 262,144 cells (`MAX_FILL_CELLS`, `edit.rs:555`) of 2 bytes = 512 KB raw; one message may carry 64 KB (`MAX_MESSAGE`, `wire.rs:224`), so a paste would need chunked messages and a reassembly state |
| Trust | the server read the blocks itself | the client could send any ids at any positions; the server would have to check every cell and every id |
| Chunks not loaded on the client | no problem: the server holds the world | copy would read only what the client has streamed |
| Cost | up to 512 KB a connection | none on the server |
| Across worlds | lost on travel | could survive a portal |

The server's cost is bounded: one clipboard per connection (a new copy replaces the old one),
at most 262,144 `u16` ids (512 KB), dropped when the connection leaves. A world of 25 to 40
players (AGENTS.md, the audit's estimate) holds at most 20 MB of clipboards. A clipboard is
not kept for an account that left, as kept builds are (`lib.rs:452`). If memory matters later,
run-length encode it as chunks are (`crates/vox-core/src/world.rs:199`).

The clipboard is `Clipboard { size: [u8; 3], cells: Vec<u16> }`, each side 1 to 64, cells in
the order `fill_cells` walks (x, then z, then y, `edit.rs:643`). It holds **ids of this world's
palette**, so it makes sense only in the world that made it.

Carrying a clipboard to another world is the structures' job (a saved structure blob,
world-format.md *Structures*), not this document's.

## 2. Wire (protocol 18)

New messages, added last so older messages keep their numbers (the habit in `wire.rs`):

```text
ToServer::Copy  { id: u32, min: Cell, max: Cell }
ToServer::Paste { id: u32, at: Cell, turn: u8, mirror: bool, air: bool }
ToClient::CopyDone { id: u32, size: [u8; 3], solid: u32 }
```

- `Copy`'s corners are inclusive and in any order, as `Fill`'s are (`wire.rs:308`);
  `fill_box` orders them and refuses a side over 64 (`edit.rs:560`).
- `Paste.at` is the **lowest corner of the box the paste fills**, after the turn. `turn` is
  quarter turns clockwise seen from above, 0 to 3; `mirror` flips the clipboard along x **before**
  the turn (a flip along z is a mirror and a turn of 2). `air`: when false (the default in the
  page), clipboard air leaves the target alone; when true it clears it, so you can paste a
  hollow room over rock.
- `CopyDone` says the clipboard's size and how many of its cells are not air. The page shows
  them. The cells themselves never return.
- A paste is answered with the existing `FillDone { id, seq, changed, left }` (`wire.rs:443`),
  so the client's undo and its page events need no new answer.
- Refusals are `EntityRefused` with the existing `EntityWhy` values (`entity.rs:432`):
  `TooBig` (a side over 64), `Invalid` (a turn over 3, an id the world no longer defines),
  `Outside`, `NotYours`, `TooFar`, `TooFast`, `Unavailable`, and `Changed` for a paste with an
  empty clipboard. No new `EntityWhy`.
- Size: both requests are a few dozen bytes, `CopyDone` under 20. No message approaches
  `MAX_MESSAGE`. A wire test pins that.

**Protocol bump.** `PROTOCOL` is 17 today (`wire.rs:52`), the number 0.4.0 ships
(`docs/releases/0.4.0.md:177`). New variants change the encoding in a way old clients cannot read,
so a bump is needed (14 was the bump for `Fill`). 0.5 shares one bump to protocol 18, made by a
first shell bead (`PROTOCOL`, the history line, the `assert_eq!(PROTOCOL, ..)` test at
`wire.rs:817`, and the protocol number in AGENTS.md); feature beads only append variants, with no
literal slot numbers. So this note's beads append `ToServer::Copy`, `ToServer::Paste` and
`ToClient::CopyDone` after whatever variants are last when they land, add one byte-pin line each
(`wire.rs:667-690`) at the next free slot, and do not edit `PROTOCOL`, its history comment, its
test or AGENTS.md. A client of 0.4 and a server of 0.5 refuse each other at `Hello`, as they do
at every bump.

## 3. Rights

Copy and paste are judged like `Fill`, by `check_fill`'s rules (`edit.rs:589`), with one added
rule for reading.

| Who | Paste (the box written) | Copy (the box read) |
| --- | --- | --- |
| Editor (`Role::Editor`) | anywhere in the world; cells in plots they do not build in are skipped and counted as `left`, as a fill's are (`world.rs:4553`) | anywhere |
| Plot builder (`Role::Builder`) | every column of the box must be in a plot they build in, else `NotYours` | every column must be in a plot they build in **or in no plot**; a column in someone else's plot is `NotYours` |
| Guest | `NotYours`, except on a local `--editors-all` world, judged as its local account (`world.rs:4484`) | the same |
| Signed in, rights unknown | held while the directory is asked, then judged (`world.rs:3836`, `pending_fill`) | the same |

**Copying others' builds.** Blocks in a world are public: anyone can see them, and the editor
camera already streams them to any editor (editor-camera-and-volumes.md, *Streaming follows the
focus*). Nothing secret lives in blocks. So an editor may copy anything, and a builder may copy
open ground (the common case: copy a tree or a wall and paste it into your plot).

A plot that someone else owns is different: its builders may not want it duplicated. Until
plots are structures, the entitlement rules (`crates/vox-core/src/entitle.rs:8`, *Copy*) have no
record to consult for a plot's loose blocks, so the safe rule is no copy. When plots become
structures (world-format.md *Plots*), a builder's copy of a foreign plot is allowed if the
account's right on that plot's structure is at least `Right::Copy` (`entitle.rs:25`), asked of
the directory as placement is (`GET /api/world/structures/{id}`, world-format.md). That check is
out of scope here; the hook is one function, `check_copy`.

**Workshops' paste.** [world-editor-workshops.md](world-editor-workshops.md) (proposed, line 129)
has `EditOp::Paste { at, turn, mirror, blob }` for a saved structure blob. The two do not clash:
this note's `ToServer::Paste` takes its cells from the connection's own clipboard, and the
workshops' op takes them from a blob. This one lands first (that note is only proposed). It puts
the cell map and the variant table in `vox-core::edit` and `vox-core::shape`, so the blob paste
reuses them and has no second copy of the rules. If workshops later move every edit into
`ToServer::Op`, this message becomes an `EditOp` whose source is the clipboard; that is an owner
question (9), and nothing here depends on it.

**Entitlements do not travel.** Pasted blocks are loose blocks owned by the pasting player's
plot or by the world, as hand-placed blocks are. A paste never creates, copies or changes a
structure or its grants. A paste made by an editor into a plot they do not build in is skipped,
not refused (above), so an editor cannot write into another's plot by pasting either.

Copy reads, and a read is limited as a fill is: the box's chunks must be in the player's view
(`TooFar`, `world.rs:4515` to `4535`), it costs one edit token (`world.rs:4544`), and it is
refused `TooFast` over the rate. Both take their cells from the fill bucket
(`FILL_CELLS_PER_MINUTE`, `lib.rs:119`, `Player::fill_cells`, `lib.rs:733`) and one edit token.
Paste pays its non-skipped cells, counted as `fill_count` does. **Copy pays the cells of the box it
reads**, up to 262,144. A copy reads on the world thread (section 7), so an edit token alone would
let repeated 64 × 64 × 64 copies starve the tick; with the bucket, a player's reads are limited to
the same rate as their writes (a full box a minute on average, one full box of burst). The phase-3
timing measurement stays, but it is a check on this limit, not the limit itself.

New core function, in `vox-core::edit` with the other fill rules so the server and the tests run
the same check:

```text
check_copy(&FillCheck, a, b) -> Result<(Cell, Cell, u32), EntityWhy>   // size, bounds, rights
check_paste(&FillCheck, at, size, turn) -> Result<(Cell, Cell, u32), EntityWhy>
```

`check_paste` works out the box from `at` and the turned size (sides swap on an odd `turn`), then
calls the same bounds and rights checks `check_fill` does, in the same order (size, ids, bounds,
rights). The ids in the clipboard are checked by the server against `block_defined`
(`world.rs:4583`) when the paste starts, since a pack may have changed since the copy.

## 4. Rotate and mirror, and shape variants

### The cell map

Take a clipboard of size `(sx, sy, sz)` and a cell `(x, y, z)` in it (from 0). Mirror first,
then `turn` quarter turns clockwise from above (north is -z, east +x, as `Facing` says,
`crates/vox-core/src/shape.rs:130`):

```text
mirror:        x' = sx - 1 - x
one turn:      (x, z) -> (sz - 1 - z, x),  size (sx, sz) -> (sz, sx)
```

`turn` repeats the one-turn map. `y` is unchanged. Check: a cell on the north edge (z = 0) goes
to the east edge (x' = sz - 1) after one turn, so north becomes east. Pitch rotations and a
vertical flip are not offered: they would turn doors and slabs over, and a build is rarely
needed upside down.

### Variants that face

Blocks are palette ids; a variant is a named id (`planks_stairs_n_bottom`,
`shape.rs:455`). A copy keeps ids. At paste, the server builds a table from each distinct id in
the clipboard to the id of the **turned and mirrored variant**, once, then maps every cell by it.

The variant's key is a list of parts. Families whose key has a facing letter (`n`, `e`, `s`,
`w`, `FACINGS`, `shape.rs:446`): stairs, gate, door, trapdoor, relay, logic. Families whose key
names the side they hang on (`u`, `d`, `n`, `e`, `s`, `w`, `SIDES`, `shape.rs:448`): lever,
button, torch. Others (slab, fence, wall, pane, carpet, path, plate, lantern, wire) have no
horizontal facing and map to themselves.

- **Turn**: each horizontal letter takes the next one clockwise (n → e → s → w → n). `u` and `d`
  stay.
- **Mirror (along x)**: `e` and `w` swap; `n` and `s` stay.
- **Door hinge** (`low` and `high`, `shape.rs:154`): `low` is a coordinate order (the smaller x for a
  door facing north or south, the smaller z for one facing east or west), so the letter rule
  alone gets it wrong. The hinge is found by the shape, below.
- **Open and shut, top and bottom, pressed and on**: unchanged.

Rather than trust those rules, derive them from the shapes. Add to `vox-core::shape`:

```text
Shape::turned(turns, mirror) -> Shape      // Box16s are whole sixteenths, so it is exact
turn_variant(family, key, turns, mirror) -> Option<String>
```

`turn_variant` first applies the letter rule; for the families that have a real shape
(`shape_of_variant`, `shape.rs:671`) it then checks the answer's shape equals the source's
`turned` shape, and when it does not, searches the family's keys (`variant_keys`) for the one
whose shape does. That finds the hinge. The relay and logic families have the full cube as
their shape, so they take the letter rule alone.

A variant that is turned into a name the world's palette does not have (a pack's variants for a
different set of keys) keeps its **original** id: the paste still goes ahead, and `left` is not
touched. The paste's server log line counts them; whether the page should show the count is open
question 4.

## 5. Undo

A paste is queued as a `BuildJob` with `node: None` and the cells computed at queue time, as
`start_fill` does (`world.rs:4553`). When it ends, its `changed` list becomes a `KeptBuild` with
`fill: true` (`world.rs:4750`), so `ToServer::Unbuild` undoes it the way it undoes a fill:
only cells that still hold what the paste wrote are put back, and the rest count as `left`
(`world.rs:4406`).

The client's undo history already has a `Step::fill` for fills (`crates/vox-world/src/editor/undo.rs:19`).
A paste step is the same minus the redo spec: **a paste can be undone but not redone**, as a Build
cannot (`undo.rs:9`), because the clipboard may have changed by then. It is dropped from the
stacks when its undo is answered. The page's Redo does nothing after that, and the page says so in
the notice. If owners want redo, store the paste's spec (`at`, `turn`, `mirror`, `air`) with the
step and resend it; it would paste the **current** clipboard, which is wrong if you copied again
in between, so v1 leaves it out.

The server's cap holds: a full paste is up to 262,144 cells, which is half of
`KEPT_CELLS_PER_PLAYER` (2^19 = 524,288, `lib.rs:448`), and the newest build is never dropped for
the cap (`lib.rs:447`).

## 6. The page and the client

Box tool: a **Copy** button beside Fill (`apps/site/src/features/editor/Inspector.tsx:47`),
enabled when the box is valid for Copy (`why === null`). After a copy, the Inspector shows the
clipboard's size and solid count, and a second tool **Paste** appears in `ToolRail.tsx`.

Paste tool, the page's controls:

| Control | Does |
| --- | --- |
| click on a block face | sets `at` so the box sits on that face, snapped to blocks (the Box tool's anchor, `editor/fill.rs:30`) |
| Turn (0°, 90°, 180°, 270°) | `turn` |
| Mirror | `mirror` |
| Paste air | `air` (off by default) |
| Paste | sends `Paste` |

Keys, to check against `shortcuts.ts` and `input/bindings.rs` before use: Ctrl+C copies the box,
Ctrl+V picks the Paste tool, `R` turns it a quarter, `M` mirrors it. Ctrl+Z already undoes
(`shortcuts.ts:78`); a held key sends one command, as the other shortcuts do. The page's
Ctrl+C and Ctrl+V do nothing while a text field has focus (`shortcuts.ts`, `typing`), so
copying text still works.

Client: the bridge gets `Command::Copy { ref }`, `Command::Paste { ref, turn, mirror, air }`,
the tool name `"paste"` (`apps/site/src/game/editor.ts:26`, and its `isTool`, `:259`), and
`Event::CopyDone { ref, size, solid }`. A paste answers with the existing `Event::FillDone`
(`bridge.rs:200`). The client's preview in v1 is an **outline of the turned box** at `at`, in the
colour the box tool already uses, and the number of cells it would touch; it draws **no
blocks**, because it has none (the clipboard is on the server). A ghost of the blocks is open
question 3.

`vox-world/src/editor/undo.rs` records the paste as a build-like step (`Step.build = Some(id)`,
`fill: None`), so undo sends `Unbuild` and a finished one is not offered to redo.

## 7. Server work

- `Player` gains `clipboard: Option<Clipboard>`, dropped by `leave` (`world.rs:2379`).
- A `Copy` arm beside the `Fill` arm (`world.rs:5042`): the checks of section 3, then read the
  cells with `World::get` (`crates/vox-core/src/world.rs:373`) into the clipboard, at once, on the
  world thread. At most 262,144 reads, paid from the fill bucket first (section 3). The test
  measures the time of a full box, and if it is over a tick's budget the read becomes a job like a
  fill. The measurement is a phase-3 acceptance, not a claim made here.
- A `Paste` arm: the checks, the id table of section 4, a `BuildJob` of the transformed cells.
  The job is the one `start_fill` makes (`world.rs:4572`), including the small-job fast path.
- A paste whose rights are unknown is held while the directory is asked, as a fill is.
  `Player::pending_fill`'s `HeldFill` tuple (`lib.rs:459`, held in `Player::pending_fill`, `lib.rs:740`) becomes an enum of a held fill or a
  held paste; the answer handler (`world.rs:3836`) calls the matching `start_*`. **The clipboard
  moves into the held item when the paste arrives** (it is taken out of `Player::clipboard`, or
  copied once), not read when the directory answers: a `Copy` sent in between would otherwise
  change what is pasted. The held paste is judged on the cells it held, and the clipboard is put
  back if the paste is refused.
- `Copy` and `Paste` count as the account's one running job: refused `Unavailable` while the
  account has a build running (`world.rs:4537`), as a fill is. A copy does not start a job, so it
  is allowed while none runs.

## Testing

- `vox-core::edit`: `check_copy` and `check_paste` for each rule and its refusal: an editor
  anywhere, a builder over own plots, a builder over open ground (copy yes, paste no), a builder
  over a foreign plot (copy refused), a box with a side of 65, a turned size that leaves the
  world, extreme coordinates without overflow.
- `vox-core::edit` (or a new `paste` module): the cell map for `turn` 0 to 3 and `mirror`, on a
  small asymmetric box; four turns are the identity; two mirrors are the identity; a mirror then
  a turn equals the other order with its own turn.
- `vox-core::shape`: `turn_variant` for every family in `variant_keys`: the turned variant's
  shape equals the source's `Shape::turned`; four turns are the identity; two mirrors are the
  identity; doors keep their hinge side; a family with two keys of one shape (if any) is named
  by the test that finds it.
- `vox-core::wire`: round trip and message numbers for `Copy`, `Paste` and `CopyDone` (at the
  slots they land on); a `Paste` and a `CopyDone` under 64 bytes.
- `vox-server`: a copy fills the clipboard and answers `CopyDone`; a paste applies and answers
  `FillDone`; `air: false` leaves target cells under clipboard air alone; a builder's paste
  outside their plots is refused; an editor's paste skips a foreign plot (`left`); a pasted stair
  turns; undo puts back only the cells still holding what the paste wrote; a paste with an empty
  clipboard is `Changed`; a clipboard is gone after the connection leaves; paste over the cell
  bucket is `TooFast`, and so is a copy that would overdraw it; the held paste is judged when the directory answers.
- `vox-world`: the undo history drops a paste step when its undo is answered; the bridge's
  command and event round trips.
- Site: `shortcuts.test.ts` for Ctrl+C and Ctrl+V (and that they do nothing in a text field).
- End to end: `tools/test/editor_e2e.py` gains a copy, a turned paste and its undo.

## Plan (phases)

Each phase is a bead for one writer, in this order; each ends in a review.

### P1. Core: the cell map and the checks

- **Read**: `crates/vox-core/src/edit.rs:539` to `:680` (fill rules and tests),
  `crates/vox-core/src/shape.rs:26` to `:150` and `:446` to `:700` (boxes, variant keys).
- **Change**: `crates/vox-core/src/edit.rs` (`check_copy`, `check_paste`, the cell map);
  `crates/vox-core/src/shape.rs` (`Shape::turned`, `turn_variant`).
- **Acceptance**: `cargo test -p vox-core -- edit shape` -> all pass, including the tests above.

### P2. Wire

- **Read**: `crates/vox-core/src/wire.rs:30` to `:60`, `:300` to `:310`, `:440` to `:445`, `:660` to
  `:690`, `:810` to `:820`.
- **Change**: `crates/vox-core/src/wire.rs` (three messages appended, their byte pins and round
  trips). Not the protocol number, its history comment, its test or `AGENTS.md`: the shared shell
  bead owns those. Depends on that bead.
- **Acceptance**: `cargo test -p vox-core wire` -> pass.

### P3. Server

- **Read**: `bins/vox-server/src/world.rs:4400` to `:4580`, `:4740` to `:4775`, `:3820` to `:3845`,
  `:5035` to `:5045`; `bins/vox-server/src/lib.rs:430` to `:460`, `:725` to `:740`.
- **Change**: `bins/vox-server/src/world.rs`, `bins/vox-server/src/lib.rs` (`Clipboard`,
  `Player::clipboard`, the arms, the id table, the held paste, tests).
- **Acceptance**: `cargo test -p vox-server -- paste copy` -> pass; `cargo clippy -p vox-server` ->
  no new warnings.

### P4. Client: the bridge, undo and preview

- **Read**: `crates/vox-world/src/editor/bridge.rs:77` to `:215`,
  `crates/vox-world/src/editor/undo.rs:1` to `:80`, `crates/vox-world/src/editor/fill.rs:30` to
  `:160`.
- **Change**: `crates/vox-world/src/editor/bridge.rs`, `undo.rs`, `fill.rs` (or a new
  `editor/paste.rs` with its own `//!`), `ghost.rs` for the outline.
- **Acceptance**: `cargo test -p vox-world editor` -> pass; `cargo check --workspace` -> clean.

### P5. Page

- **Read**: `apps/site/src/game/editor.ts:26` and `:130` to `:300`, `Inspector.tsx:40` to `:90`,
  `ToolRail.tsx`, `shortcuts.ts`, `shortcuts.test.ts`.
- **Change**: `apps/site/src/game/editor.ts`, `features/editor/Inspector.tsx`,
  `ToolRail.tsx`, `EditorPage.tsx`, `shortcuts.ts` and its test.
- **Acceptance**: `cd apps/site && bun test && bun run build` -> pass.

### P6. End to end and docs

- **Read**: `tools/test/editor_e2e.py` (the fill case), `docs/help/editor.md`,
  `docs/design/world-editor.md` (*As built*).
- **Change**: `tools/test/editor_e2e.py`; `docs/help/editor.md` (the Copy and Paste tools, the
  keys as built); `docs/design/world-editor.md` (*As built*); this file (status: built, an
  *As built* section).
- **Acceptance**: `python3 tools/test/editor_e2e.py` -> the copy, paste and undo case passes;
  `tools/dev/check_links.sh` -> all links ok.

## Open questions

1. **Copying a foreign plot.** The proposal refuses a builder's copy from a plot they do not
   build in, until plots are structures and `Right::Copy` can decide. Should a plot owner be able
   to open a plot to copying now (a plot setting), or is "no" right until then?
2. **A builder pasting onto open ground.** Builders may only write in their plots (as fills),
   so a paste there is refused. Keep it so?
3. **A ghost of the pasted blocks.** With the clipboard on the server the client has only the
   outline. A ghost needs the cells on the client too: either a small client-side copy read from
   chunks the client already has (not authoritative, only for the preview), or a `ClipboardChunk`
   message. Worth it for v1?
4. **A count of blocks that did not turn.** A variant with no turned twin in the palette keeps its
   old id (section 4). Show the count in the page (a new field on the answer), or log it only?
5. **Redo of a paste.** Left out (section 5). Is undo-only acceptable?
6. **Air.** Is `air: false` the right default in the page?
7. **Vertical flip and tilt.** Left out. Needed for ceilings or roofs?
8. **A clipboard across worlds.** Lost on travel. Wait for structures, or let a clipboard follow
   a ticket?
9. **Workshops' paste.** Keep `ToServer::Paste` for the clipboard beside the workshops' blob paste,
   or fold both into one `EditOp::Paste` with a source when workshops land?
