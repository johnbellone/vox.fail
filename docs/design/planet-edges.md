# Design: players, edits and weather across a planet tile's edge

- **Status:** proposed (vox-5b3.12), for 0.5
- **Finishes:** the part of [ADR 0005](../decisions/0005-traversing-servers.md) step 2 that the
  planet's first release left out (`vox-7jh.2`): poses, voice and weather across the edge, and edits
  past the 32 m margin ([ADR 0008](../decisions/0008-the-planet-and-limbo.md) decisions 7 and 8)
- **Builds on:** [planet.md](planet.md) (seeing across edges, weather, *Not yet* notes),
  [gateway.md](gateway.md) (what a player's own world gathers and passes on),
  [world-network.md](world-network.md) (the atlas), `bins/vox-server/src/neighbours.rs` (the link)

## What is missing

Standing at the edge of a planet tile today, you see the next tile's ground and the builds within
32 m of the line (planet.md, *Layer B*). You do not see or hear the people on the other side, you
do not see builds farther than 32 m, and the rain on the other side may not match yours. The notes
say so: "Not yet: players across the edge, edits farther than 32 m" (planet.md:229), "Not built: over
the link, neighbours swapping edge columns" (planet.md:288), and "no shared cache in `vox-host` yet"
(planet.md:203). ADR 0005 promised all of it in step 2 (`0005-traversing-servers.md:64-66`). ADR
0008 decision 7 left players out of the first build (`0008-the-planet-and-limbo.md:85`).

This document settles how each one crosses the edge, what it costs, and in what order to build it.

## Decisions

| Question | Decision |
| --- | --- |
| Where do players cross the edge | Over the existing neighbour link, as **ghosts**: the sender exports the poses and voice of its players who are near the edge; the receiver shows them to its own players. Your own world is still the only stream you get (gateway.md:66-70). |
| What a ghost is | A remote player on the receiver, with no rights, no edit order, no place in the player count and no vote in whether the world stays awake. It is never exported again. |
| How far from the edge | Poses: 128 m (the desktop's full-detail draw distance, chunk-streaming.md:28). Voice: the world's voice radius (16 m by default, `bins/vox-server/src/lib.rs:284`). |
| Wake a neighbour for ghosts | No. A stopped neighbour has no players to show. The link comes up when it runs (`bins/vox-host/src/lib.rs:625-629`). |
| Edits past 32 m | Pulled **on demand by view**: the receiver tells its neighbour which chunk rectangle its viewers want; the neighbour sends the edited chunks in it and keeps sending changes. The 32 m margin stays as the part always sent. |
| Weather | **Keep the formula as the one planet sky.** Add an exchange of the tiles' edge air columns over the link. Do not build the global simulation yet. |
| Protocols | Link protocol 2 → 3. The client's one new server message (`Elsewhere`, below) joins the shared 0.5 bump to protocol 18; this note does not bump on its own. 0.5 shares one bump to protocol 18, made by a first shell bead (`PROTOCOL`, history line, test, AGENTS.md); feature beads only append variants, with no literal slot numbers. |
| Security | Nothing new is trusted: every ghost, voice packet and want is checked on arrival against the tile the link proved. |

## How the link works today

Read these before changing anything:

- A link is one WebSocket per neighbouring pair. The world whose id sorts lower dials; the other
  answers on `/link` (`neighbours.rs:1-8`). Both ends prove the world secret with a keyed hash
  (`crates/vox-core/src/neighbour.rs:104-118`). The secret never crosses.
- After the proof only `Ping` and `Border` are spoken. The listener ends the link on anything else
  (`neighbours.rs:470-471`), and so does the dialler (`neighbours.rs:569-570`).
- A `Border` is a list of edited chunks in map chunk coordinates, at most 64 chunks and 4 MiB
  (`neighbour.rs:33-35`, `72-88`). `split_border` cuts a long list into messages that fit
  (`neighbours.rs:96-117`). Each neighbour's outbox holds at most 256 messages and 16 MiB, oldest
  dropped first (`neighbours.rs:49-51`, `224-242`). A neighbour may send at most 16 MiB in 10 s
  (`neighbours.rs:60-62`, `81-95`).
- The link task polls every 50 ms (`STEP`, `neighbours.rs:46`), and **sends every queued border
  before it reads or pings** (`neighbours.rs:445-451`). A deep border queue therefore delays
  everything behind it. Poses and voice must not wait in that queue.
- The world marks a margin chunk dirty when it changes (`mark_dirty`, `world.rs:2098-2103`), sends
  the dirty ones each tick (`send_border_edits`, `world.rs:2144-2150`), and sends the whole margin
  on link-up (`link_up`, `world.rs:2165-2178`). The receiver takes a chunk only if it lies in the
  sender's margin facing it and just outside its own bounds (`border_in`, `world.rs:2183-2267`),
  keeps at most 8,192 (`world.rs:257`), and re-sends it to views that held the chunk.
- With no link, a neighbour's margin is read read-only from its database, at most once a minute
  (`read_offline`, `world.rs:2273`, `OFFLINE_EVERY` `world.rs:254`).
- A link is only accepted by a **running** world. Waking neighbours would chain across the atlas
  (`bins/vox-host/src/lib.rs:625-629`).
- A world is kept awake by real players and watchers only (`stop_if_done`,
  `bins/vox-host/src/lib.rs:322`).

## Players across the edge

### What the sender exports

Every link tick (50 ms), a tile builds one `Ghosts` message per linked neighbour. It holds the
players in its `players` map whose last checked position (`p.at`, `world.rs:5188`) is within 128 m
of the shared edge. Ghosts it holds for other tiles are never exported, so nothing can loop.

```text
Hail::Ghosts(Ghosts) / Answer::Ghosts(Ghosts)
Ghosts { from: [i32; 2], players: Vec<GhostPose>, gone: Vec<u32> }
GhostPose { id: u32, account: Option<u64>, at: [f32; 3], blob: Vec<u8>, intro: Option<Intro> }
Intro { name: String, avatar: Vec<u8> }
```

- `id` is the sender's own player id (`conn as u32`, `world.rs:1628`).
- `at` is where the sender's move checks put the player, in the sender's frame. The pose `blob` is
  the client's own format (a `Placed` with its position inside) and the server does not read it
  (`wire.rs:9-10`, `crates/vox-world/src/client/receive.rs:690-694`).
- `intro` goes with a player's first pose in reach, and again for every ghost when a link comes up.
  `gone` lists ids that left reach, left the world or crossed.
- Only the **latest** pose of each player is sent. If the link is slow, older poses are replaced,
  not queued. A separate one-slot lane per neighbour holds the pending `Ghosts`, so the border
  queue cannot delay it (the loop at `neighbours.rs:445` sends this lane first, then borders, at
  most a few per step).

### What the receiver does

The receiver keeps a `ghosts` map beside `players`, keyed by (neighbour, remote id), apart from
anything that counts players.

1. **Check.** The sender must be the tile across one of this tile's open edges, the same test
   `border_in` makes (`world.rs:2188-2194`). `at` must be finite and within 128 m (plus a slack of
   one chunk) of the edge it faces. At most 64 ghosts per neighbour; a bigger message is refused. A
   pose blob over **`GHOST_POSE_BLOB`, 1 KiB** (a new limit) is dropped. `MAX_POSE_BLOB` (32 KiB,
   `lib.rs:103`) is too loose here: 64 ghosts of 32 KiB is 2 MiB, and a real pose is under 250 bytes
   (`crates/vox-world/src/proto.rs:330`). The `Ghosts` cap below follows from this limit. A neighbour that sends more than
   its pose and voice budget is dropped like an over-budget border (`neighbours.rs:81-95`).
2. **Name it.** A ghost gets a local id from a range no `conn as u32` reaches: from `0x8000_0000` up
   to `u32::MAX - 16`, which stays clear of the reserved ids (`u32::MAX` for a watcher and
   `u32::MAX - 1` to `u32::MAX - 4` for fire, circuits, reactions and scripts, `wire.rs:55-67`).
   Check the connection counter before building. A ghost is not in `players`, so a script cannot
   name it, move it or hurt it. The sender's `account` stays on the link: the
   clients never see it. If the same account then joins this tile for real, the ghost is dropped at
   once, so a crossing does not show a player twice.
3. **Show it.** For each real player within 128 m of the ghost (in this tile's frame), send
   `Joined` once, then `Elsewhere { player, offset }` once, then each new pose as an ordinary
   `ToClient::Pose` with the ghost's local id. `Left` goes when the ghost leaves that player's
   reach, the link drops, or no update has come for 2 s. Watchers are told no name, as for
   anyone (`world.rs:1371-1379`).
4. **Never act on it.** A ghost has no `Player` row: it cannot edit, is not in the edit order, is
   not in `max_players`, the status page, the presence report to the directory, or the idle check.

### Frames: why a new message

The pose blob has the player's position in the **sender's** frame, and the server cannot rewrite it.
The receiver's frame differs by whole tiles: `(from.at - to.at) × TILE` blocks in x and z
(`TILE` = 1,024, `terrain.rs:18`), wrapped on the planet's circumference as `wrap` does for chunk
keys (`world.rs:397-401`). So:

```text
ToClient::Elsewhere { player: u32, offset: [i32; 3] }   // protocol 18
```

The client adds `offset` to the position it reads from that player's blob (and keeps it for voice).
The alternative, decoding and rewriting `Placed` on the server, would tie the server to the client's
pose format. It is rejected.

### Voice

Voice is lossy by nature. A speaker's packet is 20 ms of ADPCM, 160 bytes (`wire.rs:215-218`), so
one speaker is 50 packets and about 8 KB a second before headers (a header is a few bytes; not
measured).

- The sender exports `Voice { id, at, packet }` for a nearby-channel packet (`VOICE_NEARBY`) from a
  player within the voice radius of the edge. It does not export party-channel packets: a party
  speaks in its raid instance, which is not a planet tile.
- The receiver puts the ghost's position (`at` plus the frame offset) through the same
  `voice_audience` as a local speaker (`world.rs:7394`), then sends `ToClient::Voice` with the ghost's
  local id. The audience is real players only; ghosts hear nothing.
- Each ghost speaker has the same rate limit as a player (60 a second, burst 100, `lib.rs:108-109`)
  and a packet that is not `valid()` is dropped (`wire.rs:243-250`).
- Voice goes in its own bounded lane (about 2 s of packets per neighbour). When the lane is full the
  **oldest packet is dropped**. Speech is never worth waiting for, as for local players
  (`world.rs:5225-5228`).
- You hear someone across the edge only inside the voice radius, so most of the ghosts that you see
  are silent. That is the same as on one side.

### Rates, interest and cost

| What | Rate | Cost (a formula; blob sizes are **not measured**, see phase 0) |
| --- | --- | --- |
| `Ghosts` over a link | one per 50 ms at most (20 a second), latest pose per player | ghosts × 20 × (blob + about 16 B) a second |
| Ghost fan-out to your players | the same, only to players within 128 m of the ghost | viewers × ghosts × 20 messages a second |
| Voice over a link | 50 packets a second per speaker | speakers × 8 KB a second |
| Intro (name, avatar) | on first sight and on link-up | once per ghost |

A client sends poses at 30 Hz (`crates/vox-world/src/proto.rs:23`; the server's comment says about
20, `lib.rs:104`) and the server allows 60 a second (`lib.rs:105`). At most 20 a second cross a
link, which is less than a viewer gets from the player's own tile. Today the server sends **every**
pose to **every** player (`world.rs:5188-5189`). The ghost's 128 m filter is new, and cheap: 64
ghosts × 100 players is 6,400 distance checks every 50 ms.

Time added by the hop: a pose waits up to one `STEP` (50 ms) for the link task, plus a world tick on
the receiver. Both ends are on one host (`link_base`, ADR 0005's *As built* note), so the network adds
a loopback WebSocket. That is not measured; gateway.md's figure for a different host in a region is
1 to 5 ms (gateway.md:145-150).

### Corners

A tile exports to the tiles across its four edges, and a corner player goes to two of them, as a
corner chunk does (planet.md:223). A player in the diagonal tile is not seen. Owner question
below.

### Crossings

When you cross an edge the sender's `gone` and the receiver's real `Joined` arrive close together.
The receiver drops the ghost by account on join (step 2 above), so there is no duplicate. The
crossing itself is ADR 0004's, unchanged.

## Edits anywhere in a neighbour's view

### The problem

A viewer's full-detail radius can reach 64 chunks (512 m, `wire.rs:203`), and a chunk is 32 blocks, 8
m (`world.rs:8`). The margin carries the 4 chunks next to the line. Past it you see generated
ground even where someone built (ADR 0008:82-86). Sending every edited chunk within 512 m of an edge
all the time is too much for the many tiles nobody is looking at.

### On demand by view

The receiver already knows what its viewers want past its bounds: `Interest::wanted_outside`
(`bins/vox-server/src/interest.rs:177`, used by `stream_borrowed`, `world.rs:3316`). Add a message that
turns it into one rectangle per neighbour.

```text
Hail::Want(Want) / Answer::Want(Want)
Want { from: [i32; 2], rect: Option<[[i32; 2]; 2]> }   // x, z chunk range, map chunk coordinates
```

1. **Receiver:** once a second at most, and only when it changed, take the union of the chunks its
   viewers want that lie in the neighbour's tile and send their bounding rectangle, rounded outward
   to 8 chunks so a walking player does not send a new one every step. `None` clears it. The
   rectangle is **clamped to the neighbour's own tile, at most 32 × 32 chunks**. A view is wider than
   that (up to 129 chunks across, `MAX_VIEW_RADIUS` 64, `wire.rs:203`), so the tile is the real limit,
   not the view. When several viewers want different corners, the bounding rectangle simply grows to
   the whole tile; the cost is still only the edited chunks in it. Edits in a tile two away are not
   covered: a view that reaches past the neighbour sees generated ground there, as today.
2. **Sender:** keep the latest `Want` for each neighbour. When it arrives, send the edited chunks in
   it (the saved ones from the `chunks` table by a parameterised range query like `margin_rows`,
   `world.rs:2153-2163`, plus the dirty ones not yet saved, as `link_up` does), by `split_border`.
   After that, any chunk it edits that lies in the margin **or** the rectangle goes to that
   neighbour with the next tick's borders, as margin chunks do now (`world.rs:2144-2150`). With no
   `Want`, only the margin is sent, as today.
3. **Receiver checks.** `border_in` accepts a chunk if it is in the sender's facing margin **or** in
   the rectangle this tile last asked of it. The checks that keep a neighbour from speaking for
   the diagonal tile (`world.rs:2212-2221`) stay. The version check that skips a chunk already held
   (`world.rs:2228-2231`) stays.
4. **Forget.** When the rectangle shrinks or clears, the receiver drops its copies outside the new
   rectangle and the margin from `neighbour_chunks` and `borrowed`, then resends generated ground to
   the views that held them. Memory follows what is in view, not the 8,192 cap
   (`world.rs:257`).
5. **A stopped neighbour.** `read_offline` reads the margin now. It takes the same rectangle,
   from the database, read-only and parameterised, at most once a minute as now.

The margin stays because it costs almost nothing and because a stopped neighbour's builds must show
without any message.

### Cost

An edited chunk is one border chunk: its data plus 32 bytes (`CHUNK_OVERHEAD`, `neighbours.rs:56`).
A rectangle holds only the **edited** chunks in it, so the cost is the edits, not the area. The
existing caps stand: 64 chunks and 4 MiB a message, 256 messages and 16 MiB queued, 16 MiB in 10 s
accepted. A `Want` is one small message, at most once a second a neighbour. The size of an edited
chunk is not measured here; phase 0 measures it.

### Edits across the line

Seeing is this section. **Making** an edit past the line is `vox-7jh.3` (one owner per cell, forwarded
by your own world, gateway.md:60-65). Today it is refused with `Why::Outside` (`world.rs:2464`, planet.md
*As built (vox-pln.5)*). When the owner accepts it, the chunk is dirty in the owner and goes out
by the paths above; your own world gets it back as a border. Nothing here changes for that bead.

### Not in this design

The far tiles stay generated, so an edit shows only inside the rectangle's full-detail range, as ADR
0008 decision 7 says (`0008-the-planet-and-limbo.md:84-85`). Rebuilding far tiles with a neighbour's
edits needs the far grid and the 30 s rebuild rule (planet.md:199-203) to be thought through again.
It is an open question below.

## Weather

### Where the seam is

The formula is already **one planet sky**. Every tile, the client and the orbit view build the same
`Formula` from the same seed and parameters, and read the same planet time (`sky.rs:1-17`). It uses
integers and exact float operations only, so the same inputs give the same bits on every machine
and in wasm (`sky.rs:9-14`). A tile's edge column reads the sky at its own map column, and the next
tile's edge column reads the next one, so the **targets** are continuous across the line.

What is not shared is the simulation. Each tile steps its own air toward those targets. At an open
edge, air that comes from beyond the grid is the planet's air at the nearest edge column, with no
cloud water and no rain (`weather.rs:793-806`: `out[5]` and `out[6]`, cloud water and rain, are set to 0), and the pressure
solve treats the edges as walls (`weather.rs:895-899`). So cloud and rain that the neighbour's air is
carrying stop at the line. The wind, the temperature and the rain you see near an edge can differ
from the other side's by what each simulation has done since the last keyframe.

### Options

| | Option | Verdict |
| --- | --- | --- |
| A | Leave it: the formula's continuity bounds the seam | Today. The seam is small at the targets, but cloud water and rain never cross. |
| B | **Swap edge columns over the link**; use the neighbour's real column as the inflow when it is fresh, else the formula's | **Chosen.** ADR 0005 step 2 says "weather cells along the edge, every step" (`0005-traversing-servers.md:66`); this is it, at a lower rate. |
| C | A global simulation in `vox-host`, replacing the formula | Deferred, with its conditions below. |

### Option B: the exchange

- **What goes.** The columns along the shared edge: 32 columns, 10 levels, the seven fields the open
  edge sets (`u`, `v`, `w`, temperature, humidity, cloud water, rain: `weather.rs:800-806`). At 4
  bytes each that is 32 × 10 × 7 × 4 = **8,960 bytes** an exchange for the default grid
  (weather.rs:3). Both tiles' grids must have the same size and cell, or no exchange is made and
  the formula's air is used, as today.
- **How often.** Every 2 s (four steps of `WEATHER_STEP`, `lib.rs:1061`): 4,480 bytes a second an
  edge, about 17.9 KB a second for a tile with four linked neighbours. Air moves at most 30 m/s
  (`sky.rs:174`), about four cells in a second, so a 2 s old column is a rough but safe inflow;
  tune after a trial.
- **How it is used.** `Weather` gets a per-side `inflow: Option<Strip>` with an age. Where the
  backtrace leaves the grid (`weather.rs:793-806`) it takes the strip's value at the same height
  if the strip is no older than 10 s, and otherwise today's formula value. Outflow stays free.
  The wall pressure solve is not changed (a known limit: no mass flux is balanced across the
  line).
- **Carried by.** A new `Hail::Air` / `Answer::Air` on a lane of its own, latest value only. It is
  small and has its own size cap.
- **Check.** A strip is untrusted input. It is refused whole if any value is not finite, if its grid
  size or cell does not match, or if it is older than 10 s. Each field of an accepted strip is
  clamped to the ranges the weather keeps (the pattern of `Climate::sane`, `weather.rs:114-127`:
  non-finite values replaced, the rest clamped; wind to `WIND_MAX`, 30 m/s, `sky.rs:174`). Phase 5
  reads the grid's own limits for the rest. Without this, one bad value would be carried inward by
  the backtrace and enter the pressure solve, and so spoil the whole grid, not just the edge.
- **The client.** A keyframe carries the whole grid, every 15 s (`KEYFRAME_EVERY`, `lib.rs:1062`), so
  the client's state follows the server's. Between keyframes the client steps with the formula's
  open edges (`receive.rs:700-715`), so its edge columns can drift from the server's for up to
  15 s. That is accepted; it is not worth sending strips to clients.
- **A neighbour that is not running** has no link: the formula's air is the inflow, as today. The
  tile does not wake it.
- **Snow and wetness** are not part of the exchange.

### One planet sky in `vox-host`

Today the sky is made in `planet_for`, behind a cache that holds one entry, the last key
(`crates/vox-core/src/biome.rs:459-477`). A host that serves two planets would rebuild each time
the other is asked. Make the sky once per planet in the host's `Atlas` (`bins/vox-host/src/lib.rs:142`,
which already holds the `Arc<Planet>`), and give every tile of that atlas the same
`Arc<dyn PlanetWeather>`. The cache in `biome.rs` stays for the client. Nothing about the sky's
values changes, so the golden hashes stay (`planet.md`, *As built (vox-pln.3)*).

### One far-tile cache in `vox-host`

**Decision (proposal):** the host holds one cache of far-tile encodings for each planet, and every
tile of that atlas reads it. Why: far tiles over generated ground are built per world today, at about
3.5 s for a column's first tile and 1-2.4 MB for a busy tile (planet.md:193-204), and two
neighbouring tiles both build the ground they share at their edge. Rules:

- The key is the tile's map key within the planet. The cache lives in the `Atlas`, which holds the
  planet (`bins/vox-host/src/lib.rs:142`), so two planets never share one.
- Only far tiles made from **generated ground alone** go in. A tile with stored edits under it is
  built by its own world and never written to the cache, so no world's builds reach another's far
  view through it.
- One cap for the host, 256 MB of encodings, the figure one world has today (planet.md:199-200), not
  one per world. Past it, the oldest entries go; the build limits (two at once, a minute's back-off)
  stay per process.
- A tile never reads another world's *edited* tile: that is a separate question (open question 4).

### Determinism

- **The sky** is deterministic: the same planet file gives the same answer on any host. Hosts on
  different machines need only the same `planet.ron`, seed and version, and clocks within a few
  seconds: a system's life is `system_days` days (`sky.rs:221`), so a skew of seconds moves nothing
  you can see. Time is read from the wall clock by each tile when it attaches its forcing
  (`world.rs:6987`, planet.md *The clock*).
- **The edge exchange is not deterministic and need not be.** It is a boundary value: it depends on
  when each tile stepped. Each tile's own state is whatever it computed from its inputs. Nothing
  needs the two tiles to agree bit for bit.
- Golden hashes (`planet::golden`) and the wasm check (`tools/dev/wasm_golden.sh`) do not change.

### The global simulation: conditions to start

It stays in planet.md's *Later* (planet.md:339-348). Do not build it until these are decided:

1. **The trait.** `PlanetWeather::sky(x, z, t)` answers any `t`. A simulation answers only for
   now, but the catch-up walks a week back (`weather.rs:642`, planet.md *Catching up*) and the client
   reads the sky at its keyframe's time. The simulation would have to keep a history of coarse
   keyframes, or the trait would gain a horizon and a fallback to the formula for older times.
2. **An owner.** One host process steps it, saves it and sends it to tiles. Two hosts would need one
   of them to own it.
3. **A gain.** The formula has no feedback (rain does not dry the air). That is the only thing a
   simulation adds. If the exchange above is good enough, there is nothing to buy.

## Security

- **Who may speak.** Only a link that proved the world secret carries `Ghosts`, `Voice`, `Want` or
  `Air`; the proof is `neighbour::proof` (`neighbour.rs:104-118`). Links are only made to worlds on the
  same host, never to an address named by a doorway on another host (`neighbours.rs:9-10`).
- **No channel binding.** The handshake has none (ADR 0005's *As built* note,
  `0005-traversing-servers.md:71-75`). That does not matter on one host. Before any link crosses a
  network, it needs TLS or a session key from the handshake, as gateway.md says. These messages
  carry names and speech, so they raise the stakes. The rule stands: **no ghost or voice is sent over
  a link that leaves the host until that exists.**
- **Message caps.** The link refuses a long message by its tag before decoding it, and anything over
  1 KiB before the proof (`neighbour.rs:131-153`, `neighbours.rs:536`). The new messages get their own
  tags and caps: `Ghosts` 72 KiB (64 ghosts × (`GHOST_POSE_BLOB` 1 KiB + about 32 B of header and
  intro), rounded up; it follows from the per-ghost blob cap, not the other way round), `Voice` 1 KiB, `Want` 1 KiB, `Air` 16 KiB (the strip's 8,960 bytes
  plus its header). These are proposals; set them from phase 0's measurements.
- **Everything is checked as if it came from a stranger.** A neighbour holding the secret is trusted
  as a world, not as a source of truth: ids, counts, `at`, sizes, rectangles and strips are all
  checked on arrival (the lists above). Names and avatars are held to the same limits a `Hello` is
  held to (`connection.rs:136`; read them before building). Decoding errors are answers, never
  panics.
- **What a bad neighbour can do.** It can show ghosts that are not there, within its own tile's
  reach and the receiver's caps; make noise; and send a wrong air strip. A strip with a bad value
  (not finite, or out of range) is refused or clamped on arrival (the *Check* above), so a wrong
  one is at worst a plausible wrong inflow, read for at most 10 s at the edge. It cannot edit, hold a place in the edit order, claim rights,
  keep the receiver awake, or fill its memory: ghosts are capped at 64 a neighbour and 1 KiB of pose
  each, and rectangles at 32 × 32 chunks.
- **Privacy.** A ghost's name reaches players as a local player's does, and watchers get none
  (`world.rs:1371-1379`). The account id never leaves the link.
- **Budgets.** Poses, voice, wants and air are counted per neighbour like borders, in their own
  window, and a neighbour past its budget is dropped with one log line a window.

## Tests

Existing tests to follow: the border tests in `world.rs` (from line 6143) and the link tests in
`neighbours.rs` (from line 700). Proposed:

| Test | Where | Asserts |
| --- | --- | --- |
| `ghosts_roundtrip` and caps | `crates/vox-core/src/neighbour.rs` | each new message encodes, decodes, is refused over its cap and by a wrong tag, and a garbled one is an error |
| `a_player_sees_a_player_across_the_edge` | `bins/vox-server` | two linked tiles; a player near the edge of A is a `Joined` and `Elsewhere` on B and then poses; the offset is `(A.at - B.at) × TILE`, also across the wrap |
| `a_ghost_is_not_a_player` | `bins/vox-server` | not counted in status, `max_players` or presence; cannot edit; keeps no world awake; never re-exported |
| `a_ghost_is_dropped` | `bins/vox-server` | on link-down, on 2 s silence, on leaving reach, on the same account joining |
| `voice_crosses_the_edge` | `bins/vox-server` | a nearby packet within the voice radius reaches a real player on the other side, nothing beyond it, no party packets, ghosts hear nothing; the lane drops oldest when full |
| `ghosts_from_a_stranger_are_refused` | `bins/vox-server` | wrong tile, `at` off the edge, NaN, too many, oversize blob (over 1 KiB), over budget, an id outside the ghost range |
| `poses_do_not_wait_behind_borders` | `bins/vox-server` | with the border queue full, a pose still goes out the same step |
| `a_want_pulls_edits_beyond_the_margin` | `bins/vox-server` | an edit 100 m from the edge shows on the other side only after a `Want` covers it, then follows later edits; clearing the `Want` forgets it |
| `want_checks` | `bins/vox-server` | a chunk outside the margin and the rectangle is dropped; the rectangle is clamped to the neighbour's tile (32 × 32 chunks) |
| `a_bad_air_strip_is_refused` | `crates/vox-core/src/weather.rs` | a strip with NaN, infinity or a size mismatch is refused; an out-of-range value is clamped; the grid stays finite after many steps |
| `read_offline_takes_the_rectangle` | `bins/vox-server` | a stopped neighbour's edits show in the rectangle |
| `sky_is_continuous_across_a_tile_edge` | `crates/vox-core/src/planet/sky.rs` | sky at map columns `x` and `x + 1` across a tile boundary differ by less than a set bound, over many columns, times and seeds |
| `an_inflow_strip_replaces_the_formula` | `crates/vox-core/src/weather.rs` | with a fresh strip, rain and cloud water enter from that side; with a stale one, the result equals today's (the recorded numbers at `weather.rs:1214` do not move) |
| `air_exchange_between_two_tiles` | `bins/vox-server` | two linked tiles; a cloud made in A appears in B's edge columns within a few exchanges; an unlinked B is unchanged |
| `the_host_shares_one_sky` | `bins/vox-host` | two tiles of one atlas hold the same `Arc` sky |

Run: `cargo test -p vox-core`, `cargo test -p vox-server` (the bead's own acceptance line,
`vox-7jh.2`: a player sees and hears a player across the line; an edit there reaches both sides), and
`cargo test -p vox-host`. The client's offset: a test in `crates/vox-world` that a pose with an
`Elsewhere` offset is placed at `at + offset`.

## Phases

Each phase is a bead of writer size. Each ends with a review bead.

### 0. Measure

- **Read:** `crates/vox-world/src/client/avatar.rs:55-75`, `crates/vox-world/src/client/receive.rs:690-715`,
  `bins/vox-server/src/world.rs:2113-2125`, `bins/vox-host/src/lib.rs:322-360`.
- **Change:** a test or example (ignored by default) in `bins/vox-server`, printing: the size of a real
  pose blob and of a `VoicePacket` in postcard, the size of an edited chunk's `encode`, the time for a
  message to cross a loopback link, and the memory of a started idle tile.
- **Acceptance:** `cargo test -p vox-server measure_edge -- --ignored --nocapture` prints the five
  numbers. The caps and rates above are then set from them.

### 1. The link carries more

- **Read:** `crates/vox-core/src/neighbour.rs`, `bins/vox-server/src/neighbours.rs:34-130, 425-485, 540-600`.
- **Change:** the same two files. `LINK_PROTOCOL` 3; the messages `Ghosts`, `Voice`, `Want`, `Air`
  with tags and caps; two lossy lanes in `Links` (latest-wins for poses and air, a 2 s ring for
  voice); the send loops put the lanes before borders and send at most a few borders a step; per-
  neighbour budgets; an `Event::LinkDown`.
- **Do not:** touch the world's logic yet.
- **Acceptance:** `cargo test -p vox-core neighbour && cargo test -p vox-server neighbours` -> pass,
  including `poses_do_not_wait_behind_borders`.

### 2. Ghost players

- **Read:** `world.rs:1618-1665, 5150-5195, 1364-1388`, `bins/vox-server/src/lib.rs:360-380`,
  `crates/vox-core/src/wire.rs:376-405`, `crates/vox-world/src/client/receive.rs:640-715`.
- **Change:** `bins/vox-server/src/world.rs` and `lib.rs` (the export, the `ghosts` map, the checks,
  the fan-out); `crates/vox-core/src/wire.rs` (`Elsewhere` appended, its byte pin; not `PROTOCOL`, which the shared
  shell bead owns); `crates/vox-world/src/client/receive.rs`
  (the offset).
- **Acceptance:** `cargo test -p vox-server ghost && cargo test -p vox-core wire && cargo check
  --workspace` -> pass; `cargo check -p vox-client --target wasm32-unknown-unknown` -> pass (the
  client shares `wire`).

### 3. Voice across the edge

- **Read:** `world.rs:5200-5232, 7394-7420`, `wire.rs:211-260`.
- **Change:** `world.rs`.
- **Acceptance:** `cargo test -p vox-server voice_crosses_the_edge` -> pass.

### 4. Edits by view

- **Read:** `world.rs:2183-2300`, `bins/vox-server/src/interest.rs:170-200`, `world.rs:3316-3400`.
- **Change:** `world.rs`, `interest.rs` (the rectangle), `neighbours.rs` (the `Want` handling).
- **Acceptance:** `cargo test -p vox-server want` -> pass; `a_want_pulls_edits_beyond_the_margin` and
  `read_offline_takes_the_rectangle` among them.

### 5. Air at the edge

- **Read:** `crates/vox-core/src/weather.rs:262-340, 440-470, 785-830, 885-905`,
  `world.rs:6960-7000`, `bins/vox-server/src/lib.rs:1055-1065`.
- **Change:** `crates/vox-core/src/weather.rs` (inflow strips, with the finite and range checks),
  `world.rs` (the exchange every 2 s),
  `neighbours.rs` (the lane).
- **Acceptance:** `cargo test -p vox-core weather && cargo test -p vox-server air_exchange` -> pass;
  the recorded numbers at `weather.rs:1214` are unchanged.

### 6. One sky in the host, and the far-tile cache

- **Read:** `bins/vox-host/src/lib.rs:139-200`, `crates/vox-core/src/biome.rs:440-480`,
  `bins/vox-server/src/far.rs` (its header and the build entry), planet.md:193-207.
- **Change:** `bins/vox-host/src/lib.rs` (the atlas holds the sky; pass it to tiles through
  `Config`), `bins/vox-server/src/lib.rs` (the config field), `far.rs` (use the host's cache). The
  cache holds the encodings of far tiles made from generated ground only, by map key, shared by
  the tiles of one planet, with the same 256 MB cap as one world has today (planet.md:199-200)
  for the whole host. A tile with stored edits under it builds its own.
- **Acceptance:** `cargo test -p vox-host the_host_shares_one_sky && cargo test -p vox-server far` -> pass.
- **Note:** this phase is separate from the rest and can wait; nothing above depends on it.

### 7. Review

One reviewer bead over phases 1 to 5: facts against the code, the caps and checks (security), the
tests, and that nothing wakes a neighbour or counts a ghost.

## Order

0, 1, then 2 and 4 can run in parallel (different parts of `world.rs`: do not run two writers on it
at once, so 2 first), 3 after 2, 5 after 1, 6 any time, 7 last.

## Open questions for the owner

1. **Reach.** Is 128 m for poses right for the browser (which draws 64 m)? One export reach of 128 m
   serves both, and the receiver's filter can use the viewer's own radius. The alternative is a
   per-viewer reach and a smaller export.
2. **Corners.** Should a tile link to its four diagonal neighbours too? That makes 8 links a tile and
   shows players across a corner, at twice the links. Or accept that a corner hides the diagonal.
3. **Waking.** Ghosts do not wake a neighbour. Should a player near an edge wake it anyway so that the
   edit across the line (`vox-7jh.3`) and the crossing find it running? ADR 0004 already wakes the
   destination when you prepare a crossing; the question is whether to do more at 128 m.
4. **Far tiles and edits.** Do far tiles ever show a neighbour's edits? It needs the far grid aligned
   to tiles (planet.md's first open question) and a rebuild path.
5. **Weather.** Is the air exchange worth building before the global simulation, given the simulation's
   only gain is feedback? If the seam at the targets is already invisible, option A is enough and
   phase 5 can be dropped.
6. **Cost of waking and keeping tiles.** The memory of a running tile is not measured (phase 0). If it
   is large, "no waking" matters more, and 8 links a tile may not be affordable.
7. **Names.** Should a ghost show its name, or an unnamed figure beyond some distance? Local players'
   names show now.
