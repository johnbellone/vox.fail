# Design: health and damage (0.5)

- **Status:** proposed, for 0.5. Nothing here is built.
- **Builds on:** [controls-and-hud.md](controls-and-hud.md) ("Inventory and health: who decides",
  phase 5), [block-state.md](block-state.md) (fire),
  [ADR 0008](../decisions/0008-the-planet-and-limbo.md) (Limbo and respawning),
  [planet.md](planet.md) ("Limbo"), [scripting.md](scripting.md) (script actions)
- **Bead:** vox-5b3.9

## What it is for

Today nobody can be hurt. `controls-and-hud.md:25` says there is no health and no damage, and
`planet.md:315` and ADR 0008 (line 102) say "no damage to players until health exists". ADR 0008
decision 14 already names death as a way to Limbo "once health exists"
(`docs/decisions/0008-the-planet-and-limbo.md:126-127`). This note settles where health lives, what
hurts you, what death does, what you see, and what goes on the wire. It does not add inventories,
respawn points or damage between players.

## a. Where health lives

**Decision:** health is a number of half-hearts, held by the world server for each connected
player, and kept nowhere else.

- The unit and the size come from `controls-and-hud.md:171` and `:192`: ten hearts in half-heart
  steps, so a player has 0 to 20.
- It sits on the server's per-player record (`struct Player`, `bins/vox-server/src/lib.rs:713`),
  next to `moves` and `fell`, which already exist for the same kind of reason. It is not in the
  world's SQLite database, not in a snapshot and not in the zone format. The world's blocks are
  saved; a player's passing state is not.
- You join, and arrive through a doorway, at full health.

**Why not saved:** `controls-and-hud.md:197-198` saves *inventories* with the world, but health
that survived a restart would leave players stuck at one half-heart with nothing to heal them but
time. Full health on arrival is also the cheap rule. The price is that a portal hop heals you.
That is an owner question (below).

**Rejected:** storing health in the directory. It would make every hit a network call, and
`controls-and-hud.md:181-182` already says the server of the world decides.

## b. Worlds with no damage

**Decision:** a world setting turns damage on. It is **off by default**, so every existing world
stays as it is.

- The key is `"damage": true` in the world's Settings. A missing key, `false` or any other value
  means off. This copies how `"build": false` is read: a small function over the applied settings
  (`building_allowed`, `bins/vox-server/src/world.rs:7311`).
- A Limbo never takes damage, whatever its settings say. `is_limbo` is `world.rs:7331`.
- With damage off the server keeps no health for the player and sends no health message, so
  the client draws no hearts.

`controls-and-hud.md:184-187` plans a `creative` / `survival` mode that also gates the block
inventory, and says new worlds default to creative. This note does not build modes. When modes
land, `survival` can imply `"damage": true`; the setting stays readable by itself so health does
not wait on inventories.

## c. What hurts you

All damage is computed on the server from what it already knows: the poses it receives and the
blocks it holds. The numbers below are starting values, kept in one table in `vox-core` so a test
and a tuning change touch one place. Each is a proposal, not something measured.

| Source | Rule | Starting value |
| --- | --- | --- |
| Fire and heat | You stand on or beside a `Burning` block or plant anchor, or in the flame cell above one (state kind `Burning`, `block-state.md:74`); or you are in a block tagged `heat` (`fire` and `magma`, `data/blocks.json:23,26`), or stand on `magma`. | 1 half-heart each second you are in it |
| Falls | The drop from your highest point since you last stood on something to the place you land. | none up to 4 m, then 1 half-heart per metre |
| Scripts | A Luau action (section e). | what the script asks, 1 to 20 |
| Drowning | Breath runs out under water. **Optional, last phase.** | 1 half-heart each second at zero breath |

Notes on each:

- **Fire.** A state exists only on a non-air block (`block-state.md:90`), so a burning cell is
  never air. Fire on a grown plant is a `Burning` state on the plant's anchor, the ground
  block under its root (`sim.rs:777-783`; `block-state.md:88-89`), and the flames are drawn in the
  cell above. So the test is not "your
  feet are in a `Burning` cell". It is: you stand on a `Burning` block, or a `Burning` block is
  beside your feet or head, or your body box overlaps the flame cell above one. The box is the one
  of the player's size (`CHARACTER_HEIGHT`). `fire` blocks are inert hearths and only the
  `Burning` state spreads (`block-state.md:39-40`). A hearth still counts: it carries the `heat` tag. A cell in a `liquid`
  block (water, `data/blocks.json:20`) puts you out, so a burning cell under water does not hurt.
- **Lava.** There is no lava block. `magma` is a solid, glowing block tagged `heat`
  (`data/blocks.json:23`), so "lava" here means standing on or in magma. A real fluid lava would
  need its own bead.
- **Falls.** The server does not track a fall today. `moves::Moves` keeps a banked budget of
  distance, not a height (`crates/vox-core/src/moves.rs:68-78`). The new piece is a `fall_from`
  height on the player: it rises to the highest y seen while you are not supported, and is spent
  when a pose lands. "Supported" is its own floor test, not `edit::standing_room`
  (`crates/vox-core/src/edit.rs:247-262`): that function is a spawn check, and it also wants the
  character's height clear above the feet, so it would misjudge a player under a low ceiling or
  at a y such as 2.9999. The floor test asks only: is the cell under the feet (the cell of
  `y - epsilon`, with epsilon about a centimetre) a non-air, non-`liquid` block, with the feet no
  higher above that cell's floor than the block's shape allows? A partial shape (slab, stair,
  carpet, snow layer; `vox-core::shape`) counts as a floor at its own top, and where in doubt the
  test says "supported", because a false "not supported" is false damage and a false "supported"
  only forgives a fall. The server does not test solidity of grown plants either
  (`block-state.md:48-49`), and trunks are not blocks; the server already derives the plant
  cells for burning (`block-state.md:52-53`), so a trunk cell (`Part::Trunk`) also counts as a
  floor. Landing in a `liquid` cell costs nothing. I use *height*, not landing *speed*, because a world sets its own gravity and
  terminal speed (`moves::Falling`, `moves.rs:31-61`; the orbit world has gravity 9.81 and
  terminal 120, `data/worlds/orbit/world.ron:178-181`), and a height does not change with them.
- **Flight.** The controls have fly on and off (`controls-and-hud.md:54-55,67`) and the server
  cannot tell a flight from a fall: a flier who lands from 30 m would take fall damage by the
  rule above. **Decision:** flight is **off in a damage world**. The client's body reads that
  from the world's settings, from the same `"damage"` key the server reads, as it already reads
  `"falling"` (`moves::Falling::from_settings`, `moves.rs:52`). A client that flies anyway is
  not hurt less: the height counts from the server's blocks and the poses, so a landing from the
  air still costs the drop. Worlds with damage off keep flight as today.
- **Falling out of the world is not damage.** A pose 64 blocks under the floor already sends you to
  Limbo, once per fall (`world.rs:5136-5146`). That stays.
- **Drowning** needs a breath value and a way to tell that your head is in water. The HUD plan
  already names a breath row (`controls-and-hud.md:173`). It is a separate step so it can be
  dropped.
- **Regeneration.** `controls-and-hud.md:171-172` says you regenerate slowly when not hurt
  recently. Starting value: 1 half-heart every 4 s, after 10 s with no damage.
- **Players do not hurt players.** Nothing here adds it.

## d. Death and respawn

**Decision:** at 0 you die once, and the server sends you the same way ADR 0008 already sends you
for a fall.

1. The server marks the player dead (a `dead` flag beside `fell`, so a second hit in the same
   tick cannot send you twice) and sends the health message with 0. The `Player` struct literal
   that builds a record on join (`world.rs:1662`) gets the new fields (`hp`, `fall_from`, `dead`)
   and every path that sends you on or back to the spawn clears `dead`.
2. Where the world has a Limbo (`self.cfg.limbo`), it calls `to_limbo`
   (`world.rs:1695`), the call the out-of-world fall uses (`world.rs:5146`). ADR 0008
   decisions 14 to 16 then apply unchanged: Limbo's Respawn button turns on after its wait (5 s by
   default) and you are sent on automatically after a longer one (60 s by default)
   (`respawn_of`, `world.rs:7338`).
3. Where the world has no Limbo, it does what `ToServer::Respawn` does there: starts the moves check
   at the spawn, sets `p.at` and sends `ToClient::Correct` (`world.rs:5057-5063`), and health goes
   back to full. That path also clears `dead`: today it does not know the flag, so without this
   a respawned player would stay dead and the next death would be ignored.
4. You come out of Limbo, and into any other world, at full health.

There is no penalty beyond the trip. There is no backpack to drop yet
(`controls-and-hud.md:195-196` plans one for survival inventories). Respawn points are still a
stub ([planet.md](planet.md) "Limbo", `planet.md:383-385`); this note does not change that.

**Moves and fall tracking restart together.** Every place that calls `moves.start` (a doorway, a
`Respawn`, a script's `vox.players.move`: `world.rs:1651`, `:5061`, `:10727`) must also clear
`fall_from`. A teleport is not a fall.

## e. Scripts

A script may hurt or heal a player. This adds two actions beside the existing ones
(`crates/vox-core/src/trigger.rs:264-283`):

- `Action::Damage { player: u32, half_hearts: u8 }`, host call `vox.players.damage(player, n)`.
- `Action::Heal { player: u32, half_hearts: u8 }`, host call `vox.players.heal(player, n)`.

They go through `check_action` like every other action (`trigger.rs:401`): the amount must be 1 to
20, there is a rate limit per call like `vox.players.move`'s "4 a call"
(`scripting.md:762`), and the player must be in the world. A world with `"damage"` off ignores both
(a script written for a damage world must not break a creative one). Which authorities may use them
is an owner question. `scripting.md` and `data/scripting/vox.d.luau` need a line each when this lands.

## f. What you see

The hearts go in the pixel HUD, `crates/vox-world/src/hud.rs`. That file draws the hotbar at the
bottom centre (`HotbarRoot`, `hud.rs:50`, spawned in `spawn`, `hud.rs:157`, with the layout at
`:194`). The plan in `controls-and-hud.md:171-172` puts health above the hotbar on the left, ten
hearts in half-heart steps, flashing and shaking a little on damage.

- Drawn only when the world has sent a health message (section g). No message, no hearts.
- Two Material Symbols icons are in `crates/vox-world/src/icons.rs`: `health_cross` (`:91`) and
  `cardio_load` (`:92`). Proposal: a row of ten `health_cross` icons, each full, half or empty;
  `cardio_load` marks low health. **The cross is drawn green**: the medic's cross is green, a
  hard constraint (`AGENTS.md`, "Hard constraints"), and a red cross is not allowed. An empty
  slot is a dim outline of the same green. I have not checked how `cardio_load` looks, so the
  owner should confirm it before this is built. If neither reads well, a plain bar drawn in
  pixels is the fallback. The only heart-like symbol in the table is `monitor_heart` (`icons.rs:83`).
- A number ("14 / 20") is also available to the accessibility tree, because nothing may rely on
  colour alone (`controls-and-hud.md:219`).
- The flash and shake run when the number drops. A client that never sees a drop shows nothing; it
  cannot decide it was hurt.
- At 0 the screen goes to Limbo's white through the normal travel. No death screen.

## g. On the wire

One new message, sent only to the player it is about:

```rust
ToClient::Health { hp: u8, max: u8 }   // half-hearts; appended last
```

- Sent after the welcome when the world has damage on, then each time `hp` changes. It is not
  sent when damage is off, and a world that turns it on at a restart sends it on the next join.
- A change is one small message. At most one per player per tick (regeneration and fire are
  batched to the tick), so a burning crowd costs a few bytes each, not a stream.
- New `ToClient` variants are appended last so older messages keep their numbers (the comment at
  `crates/vox-core/src/wire.rs:392-393`). The byte-pin test list at `wire.rs:667-690` gets one
  line.
- **Protocol bump.** `PROTOCOL` is 17 today (`wire.rs:52`), asserted in a test (`wire.rs:817`),
  with the history comment above it (`wire.rs:32-51`). A server refuses a client of another
  protocol (`world.rs:1589-1590`), so the bump is hard: an older client cannot join a 0.5 world.
  0.5 shares one bump to protocol 18, made by a first shell bead (`PROTOCOL`, the history line,
  the test, `AGENTS.md`); feature beads only append variants, with no literal slot numbers. This
  note adds `Health` after whatever variant is last when it lands and does not touch the number.
- **No client-to-server health message.** The client never says how hurt it is.

## h. Cheating

The server computes everything and the client only displays it.

- A modified client has no message to send that sets health. Its own copy of `hp` only changes
  what it draws.
- It cannot dodge a fall by landing slowly: the damage depends on the drop in height, not the
  time taken, and the moves check already limits how fast it may rise (`MAX_RISE`, `moves.rs:16`).
- It cannot fake a landing: "supported" is read from the server's blocks, not from a flag in the
  pose.
- It cannot fall *to* a landing with one pose in the sky and the next on the ground to hide the
  drop: the height is counted from the highest point to the landing, and the moves check pays for
  the fall out of its budget (`Moves::check`, `moves.rs:102`).
- Worlds started with `--trust-moves` (`bins/vox-server/src/flags.rs:62`) skip the moves check.
  Falls and fire still count there, because they read the pose's height and the blocks, not the
  check's result.
- Damage is not trusted from scripts beyond `check_action`'s limits (section e).

## i. Tests

- `vox-core` unit tests for the damage table: zero damage under 4 m, one half-heart a metre above,
  none into water, clamped at 0 and at 20, regeneration only after the quiet time, drowning's breath
  (if built).
- `vox-server` tests: a pose that drops 10 m into a floor hurts by the table; the same drop into
  water does not; a doorway or `vox.players.move` teleport does not count as a fall; standing in
  `magma` hurts and leaving stops it; a burning cell hurts; zero sends the player to Limbo once and
  `dead` stops a second send; a world with `"damage"` off sends no `Health` and ignores `Damage`;
  a script's `Damage` is refused above 20; a player on a slab or a trunk who steps down takes no
  fall damage; a respawn without Limbo clears `dead`.
- `vox-core` wire tests: `Health` round-trips, its first byte is pinned (its next free slot), and
  the older variants keep theirs. The shell bead owns the `PROTOCOL` assertion.
- `vox-world` test: the HUD row has the right full, half and empty icons for a given `hp`.

## Phases

One bead each, in this order. Each has its own check.

| # | Phase | Read | Change | Acceptance |
| --- | --- | --- | --- | --- |
| 1 | **Rules.** The damage table, half-heart arithmetic, regeneration, the fall tracker (pure, no engine). | `crates/vox-core/src/moves.rs`, `edit.rs:240-270`, `block-state.md` | New `crates/vox-core/src/health.rs` (`//!` doc), `lib.rs` | `cargo test -p vox-core health` |
| 2 | **Wire.** `ToClient::Health` appended, and its byte-pin line. The protocol bump is the shared shell bead's, not this one's. | `crates/vox-core/src/wire.rs:30-52, 380-400, 660-690, 810-820` | `wire.rs` | `cargo test -p vox-core wire` |
| 3 | **Server health and fall.** `"damage"` setting, health and `fall_from` on `Player`, pose-time fall and fire checks, regeneration, `Health` sent on change. | `bins/vox-server/src/lib.rs:700-760`, `world.rs:5133-5190, 7300-7360`, `sim.rs` (fire), phase 1's `health.rs` | `bins/vox-server/src/world.rs`, `lib.rs` | `cargo test -p vox-server health` |
| 4 | **Death.** The `dead` flag, `to_limbo` or the no-Limbo respawn, full health on arrival, `fall_from` cleared at each `moves.start`. | `world.rs:1651, 1695, 5045-5070, 10721-10730` | `world.rs` | `cargo test -p vox-server health` |
| 5 | **HUD.** Read `Health`, draw the row, flash and shake, the accessibility text. | `crates/vox-world/src/hud.rs`, `icons.rs:80-95`, `client/receive.rs` | `hud.rs`, `client/receive.rs`, `client/mod.rs` | `cargo test -p vox-world hud`, then `cargo check -p vox-client --target wasm32-unknown-unknown` |
| 6 | **Scripts.** `Damage` and `Heal` actions and `vox.players.damage` and `heal`. | `trigger.rs:260-290, 395-420`, `scripting.md:740-800`, `world.rs:10655-10735` | `trigger.rs`, `bins/vox-server/src/script_host.rs`, `data/scripting/vox.d.luau`, `docs/design/scripting.md` | `cargo test -p vox-core trigger`, `cargo test -p vox-server --test script_actions` |
| 7 | **Drowning** (optional). Breath, a head-in-water test, the breath row. | `controls-and-hud.md:173`, phase 1's `health.rs`, `hud.rs` | `health.rs`, `world.rs`, `hud.rs` | `cargo test -p vox-core health` |
| 8 | **Docs and a damage world.** Mark `controls-and-hud.md` phase 5 built, drop the "no damage" lines in `planet.md` and ADR 0008, add `"damage": true` to one level for a try-out. | this note, `controls-and-hud.md:264`, `planet.md:315` | those docs, one `data/levels/*.json` and its world folder from `vox-convert` | `tools/dev/check_links.sh` -> all links ok |

Phases 3 and 4 may be one bead if it is small enough.

## Open questions for the owner

1. **Does a portal hop heal you?** This note says yes (full health on arrival), which is simple
   but lets a player step through a doorway to heal. The alternative is to carry `hp` in the
   ticket the directory signs for a crossing (`vox-core::auth::Ticket`), which touches the
   directory and the ticket format.
2. **Fall numbers.** Is "none up to 4 m, then 1 half-heart per metre" right? At that rate 24 m
   kills a player at full health. Should low-gravity worlds (orbit: 9.81) be gentler, which
   needs a gravity factor, not just a height?
3. **Who may use `vox.players.damage`?** Every authority, or only World and Account, as for
   `vox.blocks.set`? A pack script that can hurt players is a different trust level from one that
   places blocks.
4. **Lava.** Is "magma hurts" enough for 0.5, or is a flowing lava fluid wanted (a separate bead
   in `vox-world::fluid` and the server)?
5. **The icon.** `health_cross` for hearts, or pixel hearts drawn like the hotbar? Confirm what
   `cardio_load` looks like.
6. **The setting.** Keep a stand-alone `"damage": true`, or wait for the `creative` / `survival`
   mode in `controls-and-hud.md:184` and read health from that alone?
7. **Penalty for dying** (an open question in `controls-and-hud.md:268`): none beyond the trip to
   Limbo, as written here, or a longer Limbo wait?
