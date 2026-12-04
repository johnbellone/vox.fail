# Char decay, regrowth and state in far tiles (0.5)

Status: proposed, bead `vox-5b3.10`, 2026-12. Nothing here is built. It takes up two things
[block-state.md](block-state.md) cut from 0.2 ("char decay and regrowth, state in far tiles",
section 6) and [the 0.2.0 notes](../releases/0.2.0.md) list as known gaps. It uses the reaction
table of [block-catalogue.md](block-catalogue.md) section 9 and the far tiles of
[far-field-octree.md](far-field-octree.md). Decisions the lead made are marked **recommendation**;
the owner may reverse them (see "Questions for the owner").

## What is true today

- **Char never goes down.** A log or plank that burns out keeps `Char` 255 (`sim.rs`, burnout,
  `Leaves::Char`). A grown plant that burns out gets `PlantChar` 255 on its anchor, the ground block
  under its root (`bins/vox-server/src/sim.rs:603`). The client draws a plant as charred while that
  state is above 0 (`crates/vox-world/src/plants.rs:141-148`). Nothing lowers either value.
- **Nothing turns grass into dirt.** Fire never changes the ground block, and the only rows that
  make dirt are the mud pair (`data/reactions.json`: `dirt_turns_to_mud`, `mud_dries_to_dirt`). So
  "grass regrows" has nothing to repair until something scorches it (see phase 3).
- **A plant is not a block.** Grown plants come from the biome's placement hash and `vox_art::grow`
  (block-state.md section 1). The state sits on the ground block. When `PlantChar` goes to 0, the
  client draws the whole plant again, full size.
- **A row cannot count down.** `set_state` takes a fixed value, 1 to 255
  (`crates/vox-core/src/reaction.rs:307-310`). There is no "minus one" outcome.
- **A row's slowest roll is 1 in 256 a tick.** `chance` is a byte out of 256 and a tick is 500 ms
  (block-catalogue.md section 9; block-state.md section 3). The mean wait at `chance 1` is 128 s.
- **A cell whose conditions hold stays awake and is examined every tick**, until the roll passes
  or the conditions stop (`bins/vox-server/src/reactions.rs:228` sets `held`, `:248` drops a cell
  that held for no row). A burnt forest would sit in the awake set for as long as it takes to
  regrow.
- **Far tiles hold blocks only.** `Tile::build` reads chunks' block ids and nothing else
  (`crates/vox-core/src/octree.rs:1-13`, `bins/vox-server/src/far.rs:280`). Their wire form is
  version 1 and `decode` refuses any other version and any trailing byte
  (`octree.rs:605-608`, `:719-721`). The far rings are meshed with no mood at all
  (`crates/vox-world/src/client/far_rings.rs:263`: the mood closure is `|_| 0`).
- **Far tops can still be white.** The mesher sets the sky-exposed bit on a top face from the
  cells above it (`crates/vox-world/src/blocks.rs:1155-1161`), ring cells included. Ground snow is a
  per-column weather field (block-state.md section 4). I did not check that the field covers
  columns that far out, so far ground snow is **unverified** here.

## Decisions

### 1. Fades are a sweep, not rows and not a timer state (recommendation)

Three ways to lower a value over time:

| way | needs | problem |
| --- | --- | --- |
| rows on the awake set | a ladder of bands, one row each (`min 192 max 255` sets 191, and so on) | a step every 2 minutes at best (the 1/256 floor); every charred cell stays awake and is examined each tick; six or more salts (100 to 255) used up |
| a deadline state (a new `Kind`, like `Burning`'s end tick mod 2^16) | a timer queue in the server, a wake at the deadline, a new kind in the blob and the wire | more state per cell (the chunk cap is 4096 states, `state.rs`); a second clock to keep in step with `sim_tick` |
| **a sweep** (as `snow.rs` and `wet.rs`) | a new `bins/vox-server/src/decay.rs` | none worth the cost: it reads only chunks that list states, and the value itself is the clock |

The sweep wins because the stored value already is the timer, so nothing new is saved, nothing needs
waking, and a restart continues from the saved value and `sim_tick` (`world.rs:672`, `:1333`).

**What the sweep does.** Each tick it reads the chunks that hold states, a few at a time on the
same rotation and catch-up as the snow and wet sweeps (`snow::ChunkRotation`, `bins/vox-server/src/snow.rs:132-146`). For each `PlantChar` it finds, once every `PERIOD`
ticks it rolls, and on a pass it lowers the value by `STEP` (to 0 at the floor). A value of 0
removes the state (`ChunkStates::set`, `crates/vox-core/src/state.rs`), and the plant is drawn whole again.

**Deterministic rolls.** The rolls are `sim::roll(seed, tick, cell, salt)` (`sim.rs:69-77`): no
clock, no RNG, no float. The result is exact for a fixed read schedule: the same seed, the same start
and the same chunk reads give the same values. It is **not** exact across a reopen. The rotation
keeps each chunk's last-read tick in memory only (`ChunkRotation::last_read`, `snow.rs:132-146`),
and a chunk's first read covers one tick (`snow.rs:156-158`). So after a reopen the beats between a
chunk's last read and its first new read are not counted, and the skip rules below (`Burning`,
`Char`) are tested when a chunk is read, not at each beat. Regrowth after a restart is a little
slower, never wrong. If the owner wants it exact, the sweep must save the last-read tick with the
states; this note does not. One difficulty: `snow::successes` can only go as slow as 1 in 256 a tick
(`snow.rs:72-76`), which is too fast here. So a cell rolls only on its own beat:

- `phase = roll(seed, 0, cell, SALT_PHASE)`, a byte, so `PERIOD = 256` ticks (128 s) and each cell
  has a fixed place in it.
- A read that covers ticks `(tick - gap, tick]` counts the ticks `t` there with `t % 256 == phase`.
  That is exact integer arithmetic and at most `gap / 256 + 1` rolls, so a long gap costs the same
  as a short one.
- Each of those ticks rolls `roll(seed, t, cell, SALT_REGROW) < REGROW_CHANCE`.

Numbers (all constants in `decay.rs`, tunable by the owner): `PERIOD` 256 ticks, `REGROW_CHANCE`
128 of 256, `STEP` 16. A pass comes about every 256 s, 255 / 16 rounds up to 16 passes, so the sweep
takes a burnt-out plant (255) down in about 68 minutes. One that rain put out (128) takes about half
that, which keeps the meaning of block-state.md section 4: rain saves some of it.

**Two timings, by anchor.** Which number a player sees depends on the plant's anchor (decisions 1 to 3
of the next section):

- **A plant on grass that burns out** is scorched: the anchor becomes dirt with `Char` 255, so the
  sweep skips it, and the green row brings the plant back when the ground greens. A cell with a grass
  neighbour takes about 2 minutes (128 s); a patch greens from its edge in, so one 10 blocks across
  takes about 20 minutes.
- **A plant on a non-grass anchor** (sand, bare dirt) is not scorched, so the sweep is the only
  regrowth: about 68 minutes burnt out, about 34 when rain put it out.
- **A plant on grass that rain put out** is not scorched either: about 34 minutes.

The 68 minutes is therefore the slow case, not the usual one.

**Salts.** The sweep takes 60 (the beat) and 61 (the roll). Salts under 100 are the sweeps' and fire's;
`MIN_SALT` is 100 so no table row can collide (`reaction.rs:21-24`). The comments that list the
used salts (`reaction.rs:21-24`, block-catalogue.md section 9) then name 60 and 61.

**Skipped anchors.** The sweep does not touch an anchor that is `Burning` (its plant is burning
again), and an anchor whose `Char` is above 0 (see decision 3). A block change at the anchor clears
all its states already (`World::set`, block-state.md section 2), so a player who builds there ends it.

**Flag.** `--decay off|on`, default on, as `--wet` and `--snow` (`bins/vox-server/src/flags.rs`).

**Wood stays charred (recommendation).** A burnt log or plank keeps its `Char` and does not fade: a
burnt house stays a ruin until someone clears it, as the 0.2 rules say ("charred blocks do not catch
again", block-state.md section 4). Only the plant's value counts down. This is owner question 1.

### 2. Plant regrowth is the state going to 0, with no new client code at first

The client already draws a plant from the ground's state (`plants.rs:141-148`). Clearing `PlantChar`
brings the plant back whole in one frame. **Traffic:** every sweep step changes `PlantChar`, and a
state change goes to clients as a `State` message, but the client reads only whether the value is
above 0 (`plants.rs:144`). A plant on the sweep path costs about 16 such messages over its hour.
That is small and accepted here; phase 1 counts the messages in a test, and if a burnt forest
makes it matter, a later bead can send one `State` message for the last step only. That is simple and correct, if abrupt. A young stage (the
plant drawn small for the last third of the countdown) is possible later: the value is already a
countdown, so the client could read it (`value <= 85` is the last third, as `char_mood`
reads thirds, `chunks.rs:238`). It needs a scaled plant look in `plants.rs` and is **not** in these
phases (owner question 2).

### 3. Grass regrows by rows, from the edge in, after a scorch (recommendation)

Spreading grass over dirt everywhere is wrong: the biomes put dirt in their tops on purpose (for
example `"top": ["grass", "dirt", "dirt"]`, `data/biomes.json:55`), and every block the rule changed
would be a stored edit on a planet that stores edits only. So grass regrows only where fire took it.
(The scorch and the re-green below are themselves stored block edits, grass to dirt and back. Whether
the store drops an edit that equals the generated ground is **not verified**; if it does not, a
regrown cell keeps a stored edit that changes nothing. Phase 2 checks it before it is built.)

1. **Scorch.** When a plant's burnout lands on an anchor that is `grass`, fire also turns the anchor
   to `dirt` and sets `Char` 255 on it, with `PlantChar` 255 after, in that order, because a block
   change clears the cell's states. This is one more change next to `sim.rs:603`; fire already
   checks the plot at the anchor (`may_burn`), so a claimed plot's ground is not touched. A fire
   that rain put out (`PlantChar` 128, `sim.rs:653`) does not scorch.
2. **Green.** A new row in `data/reactions.json`, salt 111, chance 1 of 256:

   ```json
   { "id": "scorched_dirt_greens", "salt": 111, "chance": 1,
     "when": { "block": "dirt", "state": "char", "min": 1 },
     "near": { "where": "ten", "block": "grass", "count": 1 },
     "then": [ { "set_block": "grass" } ] }
   ```
   `ten` is fire's ten cells, so a grass bank one step up counts (`reaction.rs`, `Where::Ten`).
   The scorched patch greens from its edge in: a cell with no grass beside it is not awake, because its
   conditions do not hold (`reactions.rs:248`), and it wakes when its neighbour turns (`Reactions::wake`).
   At `chance 1` a cell takes about 128 s once it has a grass neighbour, so a patch 10 blocks across
   greens in about 20 minutes. The set_block clears the cell's states, `PlantChar` included, so
   the plant comes back at the moment its ground greens. The plot rule already refuses a reaction's
   block change in a claimed plot (block-catalogue.md section 9, `gate.change`).
3. **The sweep waits.** Decision 1 skips an anchor with `Char` above 0, so a plant on scorched dirt
   waits for the grass (about 2 minutes once a grass neighbour exists, as the timings above say).
   On an anchor that was never grass (sand, a dirt patch), no scorch happens, and the sweep's
   hour is the only regrowth.

No schema change is needed: the row has one `when` block with one state and one `near`. If the owner
wants the green to need rain-wet dirt too, that is a second `near`, which the schema cannot test
(block-catalogue.md section 9, "As built"), so it is left out.

### 4. Far tiles carry a char layer only (recommendation)

What would far tiles need to carry, kind by kind:

| kind | in a far tile? | why |
| --- | --- | --- |
| `Char` (on a block) | **yes** | burnt builds and scorched ground are blocks, and they are in far tiles |
| `PlantChar`, leaf and plant `Snow` | no | grown plants are not in far tiles at all (blocks only, `octree.rs:1-13`), so there is nothing to tint |
| ground snow | no new data | it is a per-column field drawn from the sky bit (above); check its reach in phase 6 |
| `Wet` | no | it changes every few seconds, so a tile would be re-sent each time; a hard line between wet near ground and dry far ground is better fixed by the client from the weather, a separate bead |
| `Burning`, `Charged` | no | short-lived; the client draws them near only |

**A per-cell flag in the tree is wrong** (the other choice). A node is pruned into its parent only
when its eight children are full and alike (far-field-octree.md, "Full nodes"). Adding a flag to that
test splits every charred patch into small nodes and grows the tile; the encoding would also
change for every tile. **A tile-level layer is right:** a sparse list beside the tree.

**Format, version 2.** A tile with no char is written exactly as today (version 1), so every existing
tile and test is byte-identical. A tile with char is written as version 2: the version 1 bytes with
`1` replaced by `2`, then:

```
varint  count                 patches listed, 1 to 16384
count x ( varint step, u8 mood )
```

A **patch** is an 8 x 8 block column of the tile (128 x 128 patches). The first `step` is the patch
index `z * 128 + x`; each later one is the gap to the one before, minus one, so the list rises and
repeats nothing. `mood` is 1 to 3, the char level the mesher already takes (thirds of 1 to 255,
`chunks.rs:238`, bits 0 and 1 of `with_mood`, `blocks.rs:842-851`). A patch's level is the largest `Char` among the
highest solid blocks of its 64 columns. A scorched patch of 40 x 40 blocks is 25 entries, about 50
bytes, against a 16 KiB grid.

`decode` accepts versions 1 and 2, refuses version 2 with a count of 0, a count past 16384, a step
that runs the index past 16383, a mood of 0 or above 3, and any byte after the last entry. It is
untrusted input (AGENTS.md, Conventions). The tile's depth does not matter: a coarse tile still carries
patches, and the client takes the largest level of the patches a ring cell covers.

**Protocol.** An old client refuses the whole version 2 tile (`octree.rs:605-608`) and logs it
(`receive.rs:764-776`), so it would see no far ground for that tile at all, not just the scorch. The
release ships server and clients together (block-catalogue.md section 9, "Protocol 15"). A changed
payload under the same number needs no bump of its own, but this one joins the shared bump: 0.5 shares
one bump to protocol 18, made by a first shell bead (`PROTOCOL`, history line, test, AGENTS.md);
feature beads only append variants, with no literal slot numbers. This note adds no message
variant, so no bead of it touches `wire.rs`.

**Server.** `FarField::ensure` builds the layer from the chunks' states beside the tree
(`far.rs:266-282`). A `Char` change at a cell recomputes its patch and, if the level changed, bumps the tile's
version as an edit does (`far.rs:530-551`), so the tile is re-sent after the usual delay
(`REBUILD_EVERY`, 3 s). Char changes are rare, so the traffic is small. A remote tile (a neighbour's
ground, `far.rs:46-52`) has no states and no layer; a char change in its 32 m margin goes
over the neighbour link and shows once the rebuild brings it in (this is the same path as a block edit there).

**Client.** `ingest` keeps the layer with the tile (`crates/vox-world/src/client/far.rs:81`). Ring
meshing passes a mood closure in place of `|_| 0` (`far_rings.rs:263`): for a ring cell it finds the
patches under it and returns the level. Mood is part of the mesher's merge key, so charred ring cells
do not merge with clean ones and only the charred cells cost extra faces. The ring's mesh
fingerprint (`cells_hash`, `far_rings.rs:159`) must include the mood, or a ring would not
remesh when only the char changed. The tile's version bump already marks the ring dirty through the far log
(`LOG_REACH`, `far_rings.rs:24`).

## Tests

- **Decay** (server, in `decay.rs`): the same seed, the same start and the same read schedule give
  identical `ChunkStates` after 2,000 ticks (the pattern of `reactions_600_ticks_...`,
  `reactions.rs`). A save and reopen in the middle is **not** claimed identical, unlike
  `reactions_restart_in_the_middle_...` (see the deterministic rolls above): that test asserts only
  that the sweep carries on, that every value falls or stays, and that none rises or goes below 0; a read after a
  gap of 1,000 ticks gives the same value as 1,000 reads of one tick; the beat count over
  any range equals a brute-force count; a burning anchor and an anchor with `Char` are skipped; a
  value reaches 0 and the state is gone, and a plant takes at most 16 state changes to do it; a block
  change at the anchor stops it; `--decay off` changes nothing.
- **Scorch and green** (server, in `sim.rs` and `reactions.rs`): a plant on grass that burns out leaves
  dirt with `Char` 255 and `PlantChar` 255; one put out by rain leaves the grass; a claimed plot's
  ground is not changed; a scorched cell with no grass beside it never turns, and one with grass beside it
  turns and loses its states; the patch greens from the edge; a dirt cell with no `Char` never turns;
  600 ticks with one seed are identical.
- **Table** (`reaction.rs`, `reactions.rs`): the shipped `data/reactions.json` parses with the new row;
  the salt is unique and at least 100.
- **Far format** (`octree.rs`): a tile with no char encodes byte for byte as before; a layer round
  trips; every refusal listed above is refused; random bytes never panic (the fuzz test there); a
  version 2 tile at every depth decodes.
- **Far server** (`far.rs`): a `Char` set on a block in a held tile changes the tile's version and
  its bytes; clearing it restores the version 1 bytes; a patch's level is the largest of its columns.
- **Client** (`far_rings.rs`): the mood closure returns the level for a ring cell at each level; a mood
  change alone changes the fingerprint; ring faces of charred and clean cells do not merge.
- **Pictures**: `tools/dev/state_shots.sh` gets a scorched patch greening and a burnt build seen
  from the far rings; they are judged by looking, as the 0.2 screenshots were.

## Phases

Each phase is one bead for one writer. Acceptance is the command that ends the phase.

### 1. The decay sweep

- Read: `bins/vox-server/src/snow.rs:60-180`, `bins/vox-server/src/wet.rs` (all), `bins/vox-server/src/sim.rs:60-80`,
  `bins/vox-server/src/world.rs` (where `wet::Wet::step` is called, found with `grep -n "wet\."`),
  `bins/vox-server/src/flags.rs`.
- Change: new `bins/vox-server/src/decay.rs`; `bins/vox-server/src/world.rs` (call it in the sim tick,
  apply its changes as states); `bins/vox-server/src/flags.rs` and `lib.rs` (`--decay`); the salt comments in `crates/vox-core/src/reaction.rs`.
- Acceptance: `cargo test -p vox-server decay` -> the decay tests above pass; `cargo clippy -p vox-server` -> no new warning.

### 2. The scorch and the green row

- Read: `bins/vox-server/src/sim.rs:595-610` and `:640-660`, `data/reactions.json`,
  `bins/vox-server/src/reactions.rs:200-262`, `bins/vox-server/src/world.rs:2760-2800`.
- Change: `bins/vox-server/src/sim.rs` (the scorch change), `bins/vox-server/src/world.rs` (apply a
  block change then the two states, in order), `data/reactions.json` (the row); the decay sweep's skip of `Char` anchors
  (`decay.rs`). Before building the scorch, check in `bins/vox-server/src/world.rs` and the store
  whether an edit equal to the generated ground is kept, and write the answer in this page.
  Depends on phase 1.
- Acceptance: `cargo test -p vox-server scorch` and `cargo test -p vox-core reaction` -> pass.

### 3. The far layer's format

- Read: `crates/vox-core/src/octree.rs:520-740`, `docs/design/far-field-octree.md`.
- Change: `crates/vox-core/src/octree.rs` (the layer type, encode and decode of version 2, tests);
  `docs/design/far-field-octree.md` (a "Mood layer" section).
- Acceptance: `cargo test -p vox-core octree` -> pass, including the old tests unchanged.

### 4. Far server

- Read: `bins/vox-server/src/far.rs:225-290`, `:525-585`, `bins/vox-server/src/world.rs` (where a
  `Char` state change is applied). Depends on phase 3.
- Change: `bins/vox-server/src/far.rs` and `world.rs` (build and update the layer; a `Char` change
  calls it).
- Acceptance: `cargo test -p vox-server far` -> pass; `cargo check --workspace` -> clean.

### 5. Far client

- Read: `crates/vox-world/src/client/far.rs:60-130`,
  `crates/vox-world/src/client/far_rings.rs:155-265`, `crates/vox-world/src/blocks.rs:840-855`.
  Depends on phase 3.
- Change: `crates/vox-world/src/client/far.rs` and `far_rings.rs` (keep the layer, the mood
  closure, the fingerprint).
- Acceptance: `cargo test -p vox-world far` -> pass; the wasm32 check of `vox-client`
  (`cargo check -p vox-client --target wasm32-unknown-unknown`) -> clean.

### 6. Ground snow on far rings (a check, no code)

- Read: `tools/dev/state_shots.sh`, this page (the table in section 4).
- Change: this page only: run `tools/dev/state_shots.sh` with snow falling, look at the far rings,
  and write whether ground snow shows there. Depends on phases 4 and 5.
- Acceptance: `tools/dev/check_links.sh` -> all links ok.

### 7. Docs and the release notes

- Read: `docs/design/block-state.md` (sections 2, 4 and 6), `docs/releases/0.2.0.md:112-120`.
- Change: `docs/design/block-state.md` (the "cut or deferred" line and the rules for decay and the
  far layer), `docs/help` pages on fire if any name char, `README.md` if it lists the gaps. Depends on 1 to 6.
- Acceptance: `tools/dev/check_links.sh` -> all links ok.

## Questions for the owner

1. Should charred **wood** fade too? Recommendation: no, ruins stay. If yes, the sweep takes
   `Char` as it takes `PlantChar`, and a log would look fresh again with no block change.
2. Is a tree that **pops back whole** acceptable, or should it grow in stages? Recommendation: pop
   first; stages later, as a client-only look.
3. How long should a burnt plant take? There are two timings: a plant on grass that burns out is
   scorched and comes back with its ground, about 2 minutes once a grass neighbour exists (about
   20 for a patch 10 blocks across); a plant on sand or bare dirt, or one rain put out, takes the
   sweep's 68 minutes (34 when rain put it out). The sweep's pace is three constants, and the green
   row's is its `chance`. Note that a world that sleeps (`--idle-stop` in `vox-host`) or lags past 4
   ticks does not count that time (`world.rs:243`, `:262`), so regrowth runs on time the world is awake.
4. Does fire **scorch grass to dirt**? Recommendation: yes, because it gives regrowth something to
   repair. If no, grass regrowth is only the plant coming back and phase 2 shrinks to nothing.
5. Is the shared 0.5 protocol bump (to 18) the place for the far version 2 tile? Recommendation: yes,
   as a payload change under that number. The lead decides.
6. Does a **far wet** look need its own bead (client-side, from the weather)? It is the likelier
   visible seam after rain than char is.
