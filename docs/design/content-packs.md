# Design: content packs and pack block ids

- **Status:** accepted (oracle review PASS WITH FIXES, fixes applied), 2026-12-01; amended in place
  2026-12-02 (v1 gains scripts and triggers, section l; no schema or version bump, nothing was published)
- **Builds on:** [the desktop launcher](launcher.md) ("Packs", "Formats (as built)"),
  [world-format.md](world-format.md) (the zone blob)
- **Review:** the project's oracle, before any code

## What it is for

A world can require content packs that add blocks, props, and (section l) scripts and triggers, and a player needs every required
pack to join. This note settles what a pack holds, how its block ids sit beside the base palette
and are saved, the wire, what server and client rebuild, and the registry's gate. Resource packs
are different (launcher.md, "Resource packs"). This note supersedes launcher.md:245 and answers its open question at :248.

## a. What a pack may contain (v1)

**Decision:** four kinds. **Biomes are out of v1.**

| Content | Files in the pack | Same shape as |
| --- | --- | --- |
| Blocks | `blocks.json`, `blocks/tiles/<name>.png`, optional `blocks/tiles/<name>.height.png` and `blocks/tiles/<name>.glow.png` | `data/blocks.json`, `assets/blocks/tiles` |
| Props | `props/catalogue.json`, `props/palette.json`, `props/<hash>.voxp`, `props/<hash>.png` | `data/props/README.md` |
| Scripts | `scripts/<name>.luau` | Luau source run only by the world server (section l, `docs/design/scripting.md`) |
| Triggers | `triggers.json` | what runs a script and when: section l |

- `pack.json` holds `id`, `version`, `kind`, the protocol range and the files (launcher.md,
  "Packs"). `kind` stays `content`; a content pack may hold blocks, props, scripts and triggers.
- A block entry uses the keys `data/blocks.json` uses today: `name`, `top`, `side`, `bottom`,
  `side_covered`, `roughness`, `bump`, `relief`, `soak`, `metallic`, `burn`, `glow`, `glass`,
  `liquid`, `flame`, `snow_hold` (read from its first 40 lines). A new flag needs code.
- A pack's `blocks.json` has no `block_size` key (one is refused, whatever its value). The base's size applies, and a palette that
  names another size is refused (`vox_core::block_size`, `crates/vox-core/src/lib.rs:84-93`).
- **Scripts and triggers** (section l) are the only code a pack may hold: Luau, run only by a world server in its sandbox, never by a client. No shaders, no native code and no sound files in v1.

**Why biomes wait:** `data/biomes.json` is compiled into `vox-core` (`include_str!` behind a
`OnceLock`, `crates/vox-core/src/biome.rs:147-154`), `BiomeId` is a `u8` (`biome.rs:30`), and
walking rules read that static table (`biome.rs:120-122`). A later biome pack needs a per-world
`Biomes` value threaded from the server to the client and the generator, ids appended like block
ids, and only existing `vox-art::grow` species.

**Rejected:** code that runs on a client, shaders and native code. (Scripts were rejected here on 2026-12-01 and accepted on 2026-12-02, when ADR 0003 was accepted with scripts in packs: they run only on the world server, under a restricted authority, section l.)

## b. Names

**Decision:** a pack block is named `<pack id>:<name>`. Base blocks keep plain names. A pack id
matches `[a-z0-9-]{3,32}`; a block name in a pack matches `[a-z0-9_]{1,32}`. A prop id is
`<pack id>:<id>` the same way.

**Why:** base names have no colon (`data/blocks.json:4-28`), so a plain name never equals a pack
name, and two packs can both have a `brick`. A world refuses a list that names one pack id twice.
**Rejected:** plain names (clashes) and `pack/name` (reads like a path).

## c. Ids

**Decision:** every pack a world has ever required gets its own id range, recorded in the world,
never reused.

1. **Base:** ids 1 to 2047 belong to the base (0 is air). The base is the expanded palette a world
   uses: the blocks in `data/blocks.json`, then every shape variant after them (`palette_names_with`;
   block-catalogue.md, section 7). The ids past its names
   are holes the base reserves. A base list past 2047 names is refused.
2. **Ranges:** a pack's range is 255 ids wide and starts at `2048 + 255 * k`, where `k` counts the
   packs the world has reserved so far. The range is fixed when the pack is first required.
3. **Cap:** 64 ranges per world, ever. The highest id is `2047 + 64 * 255 = 18,367`, under
   `u16::MAX` (chunks keep `u16` ids, `crates/vox-core/src/world.rs:58-68`); `vox_core::pack` checks
   this at compile time.
4. **Inside a range** blocks take ids in the pack's `blocks.json` order, from the range's start.

| Ids | Source |
| --- | --- |
| 0 | air |
| 1 to 2047 | base blocks: the expanded palette (the ids past its names are holes) |
| 2048 to 2302 | pack `cave-stone`, five blocks used |
| 2303 to 2557 | pack `lunar-dust`, three blocks used |

- **Adding** a pack appends a range. **Removing** one leaves its range reserved: its cells keep
  their ids and draw as a visible "missing block" (g). **Re-adding** it reuses its own range.
  No chunk, `chunk_state` row or edit-log row is rewritten for add, remove or re-add.
- **A pack's new version** may only append blocks inside its range. A rename, removal or reorder
  of an existing block is refused; the author gives such a pack a new id, which is a new pack.

**Rejected:** a global registry (one allocator every upload and world must ask, and worlds run
offline, AGENTS.md); sorting by pack id (a pack that sorts early shifts every later id); per-chunk
name tables (names repeat in every chunk); hashing names to ids (collisions, not dense).

## d. Saving a world with packs

Today the world keeps its palette in a `meta` row. `WorldState::open` creates `meta(key, value)`,
`chunks(x, y, z, version, data)`, `chunk_state(x, y, z, data)` and `edits(..., old, new)`
(`bins/vox-server/src/world.rs:76-81`). It reads the `palette` row (a JSON list of names), appends
any base name it does not hold, and writes the row back in each flush (`world.rs:105-113`, `:520`).
The ids in `chunks` and `edits` index that list.

- **`chunks`** hold run-length ids. Ranges never move, so no chunk is rewritten.
- **`chunk_state`** holds per-cell state cleared when the cell's block changes
  (`crates/vox-core/src/state.rs:1-4`), not ids.
- **`edits.old` and `.new`** are ids. `restore` replays `new` over a snapshot (`bins/vox-server/src/snapshot.rs:206`), so a
  restore stays right because ids never move.
- **`palette` row:** stays the base names. New **`packs` row**, written with it: a JSON list of `{ id, offset, version, blake3, names, state }`, where `names` is the
  pack's block names in order and `state` is `required`, `removed` or `dropped`.

**Detecting a change at start.** The world resolves its required list (e), then compares it with
the `packs` row:

| Case | What the world does |
| --- | --- |
| A pack id the row has never seen | reserves the next range, adds a row entry |
| Same id, same BLAKE3 | nothing |
| Same id, new BLAKE3 | the new `names` must start with the saved `names`. Else the start is refused, naming the pack |
| A row entry no longer required | state `removed`; the range stays reserved |
| A `removed` or `dropped` entry required again | state `required`, same range, same offset |
| A 65th range, or a pack missing from `--packs` | the start is refused |

**`--drop-pack <id>`** (world closed, as `restore` is run, `snapshot.rs:152`) is refused without a snapshot store, as `restore` is (`snapshot.rs:154-156`). It takes a snapshot first, then sets every cell in that pack's range to air through `World::set`, so their state is cleared (`crates/vox-core/src/state.rs:1-4`). The chunks and `chunk_state` rows and the `packs` row (as `dropped`) are written in one SQLite transaction, and the count is logged. The range stays
reserved, because an older snapshot restored afterwards holds the old ids; those cells draw as
missing until the pack is required again. The edit log is not rewritten: it reaches back only to
the oldest kept snapshot (`snapshot.rs:140-143`), which the drop's own snapshot follows.

**Zone headers and the manifest.** The zone header's `palette_version` stays as it is. It holds the
base palette's length (`snapshot.rs:101`, the manifest's at `:122`), is hashed
(`crates/vox-format/src/zone.rs:146`) and is not read on restore (`snapshot.rs:166` uses the
current length). Changing its meaning would give old and new zones one number for different lists.
Instead `Manifest` (`crates/vox-format/src/store.rs:177-199`) gets a field
`packs: Option<Hash>` (`#[serde(default)]`): the hash of the `packs` row's `{id, offset, blake3}`
list when the snapshot was taken. **Migration:** manifests without the field read as `None`, which
means "no packs"; nothing existing is rewritten, and zone hashes do not change.

## e. Server side

- `--packs <dir>` names a folder of packs, each file `<blake3>.zip` (full BLAKE3-256, not
  vox-format's 16-byte `Hash`, `crates/vox-format/src/store.rs:36-38`, since strangers upload
  these). `vox-host` fills it from the directory over localhost, by hash: `GET /api/world/pack/<blake3>` with `VOX_WORLD_SECRET`, which the edge refuses from outside, as it refuses the other `/api/world/*` routes.

  `<blake3>` is the BLAKE3-256 of `pack.json`'s exact bytes (launcher.md:218). The zip is that `pack.json` plus the files it pins, and loading checks each file's size and SHA-256 against the pins (launcher.md:219,229) before use. The desktop launcher unpacks the zip to `packs/<blake3>/` as launcher.md:206 describes; the browser does not unpack it, it fetches the files (h).
- **The required list** sits in the world's `vox::Settings` entity (JSON text, at most 16 KiB:
  `crates/vox-core/src/entity.rs:19,117-122`) as `"packs": [{ "id", "blake3" }]`. No `world.ron`
  exists today (world-format.md proposes it).
- **It changes only at world start.** The editor may change the setting while the world runs; it
  takes effect at the next start, because ids and tables are built once. The directory's checks
  (h) run when the owner sets it.
- At start the world loads each pack by hash, checks the hash, reads `pack.json`, validates every
  block entry with the base rules and builds the merged palette.

**The merged palette** is built by one function in `vox_core::pack`: `Vec<String>` names by id
(holes filled with `""`) and a merged blocks JSON with the pack entries at their offsets and
inert `{ "name": "" }` placeholders in the holes. Every consumer takes these:

| Consumer | Today | Needs |
| --- | --- | --- |
| `World::new(bounds, palette.len())` and `World::check` (`b > self.kinds`, `crates/vox-core/src/world.rs:448-454`) | `bins/vox-server/src/world.rs:124` and `snapshot.rs:166` | `kinds` = the highest reserved id, so loading a chunk or a restore accepts a removed pack's ids. But an **edit** (checked by `World::check`, the only gate on a client edit: `bins/vox-server/src/world.rs:3030`) may only name an id a currently required pack defines: the world keeps a bitset of defined ids and `ToServer::Edit`, `Fill` and Build check it, refusing others with `Why::NoSuchBlock` (`crates/vox-core/src/world.rs:452-454`). The high `kinds` is for loading chunks and restore only. |
| Far classes, `Classes::from_blocks_json` (id = index + 1, `crates/vox-core/src/octree.rs:65-82`) | `bins/vox-server/src/main.rs:50` | the merged JSON, or pack blocks are missing from distant terrain |
| `sim::Rules::from_palette(&palette, blocks_json)` (`bins/vox-server/src/sim.rs:152-165`) | `world.rs:200` | the merged names and JSON, for burn, snow and water rules |
| `vox_graph::entity::build_palette(&palette)` | `bins/vox-server/src/world.rs:199` | the **defined** blocks only, as `(name, id)` pairs: `build_palette` changes signature to `&[(String, u16)]` and stops deriving `id = index + 1` (`crates/vox-graph/src/entity.rs:38-44`), so no placeholder ever reaches `vox_art::Palette`, which refuses empty and duplicate names (`crates/vox-art/src/palette.rs`, `validate`) |
| Level fill (`vox_core::level::fill(&mut world, level, &cfg.palette)`) | `world.rs:131` | the merged names, so a level may name `pack:name` |
| `vox-host`'s own config: `hosted_config` builds `Config` from the blocks text | `bins/vox-host/src/lib.rs:52-56` | the same merge, per world, from that world's required list |

`--blocks` and `palette_names` (`bins/vox-server/src/main.rs:43-46`) stay the base; the merge runs
after them. A placeholder must be inert in each consumer (step 1 proves it with tests). The merged JSON keeps the base's `block_size` (`vox_core::block_size` reads the top-level key, `crates/vox-core/src/lib.rs:84-93`).

`vox-art` took at most 64 materials and takes 255 colours; step 3b raised `MAX_MATERIALS` to 255 (`crates/vox-art/src/palette.rs:13,17`; the count check is at `:84`), so base + required packs' defined blocks must fit within that: raise `MAX_MATERIALS` to 255 (one colour each keeps the 255-colour ceiling) in its own `vox-art` bead (step 3b), and refuse Build with a logged reason past it (step 4a). Today `vox-server` keeps the `build_palette` result as an `Option` and refuses every Build when it is `None` (`bins/vox-server/src/lib.rs:743-746`, `world.rs:2529`), so that refusal must not be silent.

## f. On the wire

**Decision:** protocol 15 (`PROTOCOL` is 14 at `crates/vox-core/src/wire.rs:43`).

- **`Welcome.palette` stays the base names only** (`wire.rs:226-230`). It is not enlarged: 4,096
  names at about 20 bytes would pass `MAX_MESSAGE` (64 KiB, `wire.rs:101-105`).
- **New `ToClient::Packs { required: Vec<PackRef> }`**, `PackRef { id, version, blake3, offset,
  count }`, appended **last** in the enum (variants are index-stable: "Added last, so older
  messages keep their numbers", `wire.rs:264-269`; the test at `wire.rs:496-504` pins old first
  bytes, and a new one pins this variant's). It is sent after `Welcome` and before any chunk. The
  client does not mesh a chunk until `Packs` has been handled.
- A `PackRef` is typically under 100 bytes and at most about 140, and a world requires at most 16
  packs, so one message is at most about 2.2 KiB; a test pins the worst case under `MAX_MESSAGE`. Past 16, split as `ENTITIES_PER_MESSAGE`
  splits entities (`wire.rs:101`). Names are not sent: the client reads them from the pack.
- **A pack that adds no blocks** (props alone, j) is still announced: a `PackRef` with `count: 0` and `offset: 0`. `PackRef::valid` accepts `offset` 0 exactly when `count` is 0, and refuses `offset` 0 with `count` above 0 and a range with `count` 0. `sane_packs` lets such packs share offset 0 (no range to clash); ids and hashes still may not repeat. The server's `Active::refs` includes them; a client loads them like any pack but merges no blocks from them, and the block count it checks is 0. They still take a range in the world's `packs` row (c), so a pack that later gains blocks keeps its place.

**The client's name map.** Base names still go through the existing remap with its `stone`
fallback (`crates/vox-world/src/client/mod.rs:1325-1327`). Pack ids map by offset: block `i` of
`PackRef` is server id `offset + i` and local id of `<pack>:<name>`. `remap` stays a vector
indexed by server id, sized to the highest range; an id in no required range maps to the missing
block. The far ingest's `kinds` (`crates/vox-world/src/client/receive.rs:385-387`, from
`w.names.len()`) becomes that same size.

The client builds the same merged name vector from `Packs` (base names from `Welcome`, each pack's names at its offset, holes `""`) and uses it for `WorldClient::names` (set from `Welcome` at `crates/vox-world/src/client/mod.rs:1327-1329`), so `block_ids()` (`crates/vox-world/src/client/mod.rs:1222-1224`) and the client's own `World::new` `kinds` (`mod.rs:1325`) cover pack ids. Every list built from `block_ids()` (under `crates/vox-world/src/`: the wheel, `wheel.rs:236`; Inventory, `menu.rs:481`; the editor, `editor/fill.rs:155`, `editor/node.rs:225,229`, `editor/mod.rs:446,631`) skips holes, and the far colour table's `kinds` (`far_tree.rs:290`) is the merged length.

**A client missing a pack refuses to join.** It closes with a clear message ("This world needs
pack `cave-stone` version 2. Install it from the launcher, then join again.") and never falls
back to stone for a pack block. A different hash counts as missing; the bytes are dropped. The
launcher, or a client started without one, fetches by hash from `/api/packs/<blake3>/files/<path>` (h), checks the
BLAKE3, caches, and joins again. The browser fetches `pack.json` and the files it pins from the same route (h) instead of the zip, and checks the BLAKE3 of `pack.json` and each file's SHA-256 pin before use (e).

**Travel.** A client cannot be dropped mid-hop. The destination's `required` packs travel before
the hop: the directory's ticket answer (`POST /api/world/travel`, `bins/vox-directory/src/state.rs:290`)
and its world list (`GET /api/worlds`, `routes.rs:262-266`) carry each world's `[{id, version,
blake3}]`. `ToClient::Travel` and `Prepare` gain that list as a trailing field in protocol 15,
of `PackSource { id, version, blake3 }` and not `PackRef`: the id ranges (`offset`, `count`) belong
to the destination world's own history, so neither the origin world nor the directory knows them.
A `PackSource` has its own `valid()`, and `sane_sources` caps the list at `MAX_PACKS` with no id
and no hash twice. The client takes the ranges from the `ToClient::Packs` the destination sends
after it joins, which keeps full `PackRef`s. If a pack is missing, the client fetches it first, or stays in the
old world and says why, as it does today when the destination is unreachable
(`crates/vox-core/src/travel.rs`, module doc).

## g. Client side

`blocks::setup` builds everything once at start from `data/blocks.json`: the `Palette`, the packed
atlas, five GPU images, the `StandardMaterial`, `BlockMaterial`, `WaterMaterial` and
`FlameMaterial` handles, and `MeshTables` (`crates/vox-world/src/blocks.rs:1019-1053`; the field
doc at `:1023-1024` says "rebuild them if either changes"). Pack blocks need all of that per
world, before the first chunk is meshed:

1. On `Packs`, load each pack (installed, hash-checked) and build a `Palette` of base and pack defs.
2. Rebuild the atlas from base and pack tiles (`load_tile`, `blocks.rs:161-170`), replace the
   images and materials, and rebuild `MeshTables` and `rects`.
3. Rebuild the far rings' colours: `block_colours(pal, &tiles_dir)` (`blocks.rs:315`) reads one
   folder (`far_tree.rs:301`) and needs the pack tile folders too. The cache
   key already has the palette length, names and world (`far_tree.rs:295`), so it refills per world.
4. Add one client-built "missing block" tile (a loud checker, drawn in code, not in
   `data/blocks.json`) for ids in no required range.
5. Only then release the chunks the server sent.

Leaving a world drops the pack tables back to the base set. The atlas is rebuilt on every join to a
world whose list differs from the last one.

## h. Registry (directory)

**Decision:** `vox-directory` keeps packs beside `structures` (launcher.md, "The registry").

| Step | Who | What |
| --- | --- | --- |
| Upload | an account | a zip; the directory runs the checks in i and refuses a bad file at once |
| Review | a moderator | the hard constraints (AGENTS.md, "Hard constraints") and the content |
| Approved | a moderator | the hash may now be required by public worlds |
| Rejected or withdrawn | a moderator | no new public world may require it; a public world that does is marked "needs review" until its owner drops it |

- Each upload is a version. Approval is per hash, so a changed file needs a new approval.
- **Public** means any world the directory lists or routes for anyone (it knows every world from the
  minute-by-minute report, AGENTS.md "Worlds -> directory"). A **workshop or private** world is one
  whose owner is its only authority and which is not listed.
- **Public worlds require approved packs only. A pending pack may be required only by an unlisted
  world its uploader owns.** The owner sets the list in the world's Settings (the editor), the
  world reports it, and the directory enforces this at each report; v1 has no separate route to set
  a list. A report whose list breaks the gate is not refused: the rest of it is processed, the
  stored list stays as it was, the directory logs why, and the answer says `"packs_refused":
  "<why>"`. The pending-in-own-unlisted-world case can only happen once unlisted owned worlds
  exist (today they are atlas tiles, which nothing gives owners). There is no self-approval, so approval by "the owner or a moderator" in launcher.md
  becomes a moderator alone.
- **Serving.** The vox.fail container's disk is wiped at every restart and only SQLite is kept
  (Litestream to R2, `deploy/docker/litestream.yml`), so the directory keeps each uploaded zip as
  a blob in SQLite, `pack_blobs(blake3 PRIMARY KEY, zip BLOB)`, written in the same transaction as
  the `packs` row. The unpacked files under `--packs-dir` (`/var/lib/vox/packs` on Cloudflare) are
  a cache: when a pack's folder is missing, the directory unpacks the blob again, with every check
  of i. Approved packs' files are public at `GET /api/packs/<blake3>/files/<path>` (`pack.json`
  included), with `cache-control: public, max-age=31536000, immutable` and `nosniff`, since the
  name is the hash. A pack that is pending, rejected or unknown answers 404. No session is needed,
  and it is same-origin from the site, so no CORS. **This is the URL clients fetch packs from.**
  There is no public zip route. The `p/<blake3>` and `p/<blake3>/<path>` keys that the Worker's `DL_KEYS`
  read from R2 (`apps/edge/src/worker.ts`) are **not populated yet**: a later sync may fill
  them, and nothing relies on them.
- **Known costs of this choice.** Each blob (up to 16 MiB) grows the WAL on upload, every daily
  Litestream snapshot and every cold-start restore; nothing bounds the total yet, and a rejected
  pack's blob stays because worlds that already had it may keep it. Every file request reaches the
  container (the Worker does not cache it; `immutable` helps browsers only), and a pack rejected
  after approval stays in browsers' caches. A Worker-side cache and the R2 sync are follow-ups.
- **Uploads and moderation** use the directory's authenticated `/api/packs/*`, never
  `/api/world/*`, which the edge refuses from outside. The Worker's `DL` binding is read only
  (`worker.ts:22`), and Litestream's token covers `vox-data` only (`deploy/docker/litestream.yml:6-8`),
  so a sync to the `vox-dl` bucket would need its own write token. That token is new, and not
  needed while the directory serves the files itself.

## i. Untrusted zips and limits

A pack is a stranger's file. Every check runs before the bytes are used: on upload, and again on load.

- **Names:** only these paths are allowed: `pack.json`, `blocks.json`, `blocks/tiles/<n>.png`,
  `blocks/tiles/<n>.height.png`, `blocks/tiles/<n>.glow.png`, `props/catalogue.json`, `props/palette.json`,
  `props/<32 hex>.voxp`, `props/<32 hex>.png`, `triggers.json` and `scripts/<n>.luau` (`<n>` is 1 to 32 of `a-z`, `0-9` and `_`). An unknown file is refused, not ignored, so a hash
  means exactly what was reviewed.
- **Entries:** refuse absolute paths, `..`, backslashes, symlinks, duplicates, non-regular files.
- **Tiles:** exactly 128 x 128 RGBA, as the loader requires (`blocks.rs:31`, `:162-164`). The
  PNG's `IHDR` (first 33 bytes) is checked before any decode, so a small IDAT cannot expand into
  a huge surface.
- **Sizes** are checked before reading:

| Item | Limit |
| --- | --- |
| Pack zip, compressed | 16 MiB |
| Pack, uncompressed in total | 64 MiB |
| Entries in a pack | 1,024 |
| Compression ratio | refused above 100 to 1 |
| `pack.json` | 64 KiB |
| `blocks.json` | 256 KiB, 255 entries |
| One tile PNG | 128 x 128, 96 KiB |
| Props catalogue and palette | 256 KiB each, 256 props |
| `triggers.json` | 64 KiB, 64 triggers |
| One script | 64 KiB, UTF-8 (`vox_format::script::check` rules); 32 scripts in a pack |
| One `.voxp` | 1 MiB |
| One thumbnail | PNG, 256 x 256, 128 KiB |
| Packs required at once | 16; 64 ranges ever |

Tighter than the generic pack caps in launcher.md:227; a content pack must pass both.

Proposals, to tune after measuring.

## j. Props in a pack

A `.voxp`'s voxels are palette indices, and its def's `palette_version` names which palette colours
it (`data/props/README.md:8`, `crates/vox-art/src/prop.rs:282`, `crates/vox-world/src/props.rs:584-588`).
Props therefore do not depend on block ids. A pack ships `props/palette.json` in its own version
space. The client keys palettes by `(pack id, palette_version)`, so a pack's version 1 never
collides with the base's. Prop ids are `<pack>:<id>`. A prop placed in a world whose pack is
removed stays as an orphan (`data/props/README.md`, last paragraph).

A placed prop names its blob by 16-byte hash (`vox_core::entity::Prop::prop`), not by id, so `<pack>:<id>` is the name in the pack's catalogue and the editor, and the hash is what the world and the wire carry. The server adds a required pack's props to its library after the base's (`PropLibrary::add_pack`, from `<pack folder>/props/`), so a `Put` of a pack prop is accepted only while the world requires the pack: a world without the pack has no such hash. The client does the same from each loaded pack (`props::use_packs`, called by `packs::merge_loaded`): a hash a pack lists is read from that pack's folder, not from `data/props/`, and is coloured by the pack's palette, kept under (pack id, `palette_version`); a pack prop whose pack has no such palette uses the fallback ramp, never the base's palette. A hash no pack lists is the base's, as before. A prop whose pack is not loaded draws as any unknown hash does.

## k. What stays out

Code that runs on a client, shaders, biomes (a), replacing base blocks, physics rules (they stay in `vox-core`),
dependencies between packs, and a pack's scripts editing blocks, moving players, sending them through doorways or
ending a raid (section l: a later pack schema would need its own review).

## l. Scripts and triggers in a pack

The design is [scripting.md](scripting.md); this section is what a pack holds and how a world uses it.

**Files.** `scripts/<name>.luau` (Luau source, UTF-8, at most 64 KiB, at most 32 per pack) and
`triggers.json` (at most 64 KiB, at most 64 triggers). `pack.json` pins them by SHA-256 like any
file (`launcher.md`, "pack.json"). A pack that lists either file must say `protocol.min` 17 or more
(triggers exist from wire protocol 17); a pack without them is unchanged.

```json
{ "triggers": [
  { "name": "count-uses", "script": "count", "fn": "on_use", "on": ["use"],
    "watch": { "prop": "<32-hex hash of a prop only this pack defines>" }, "params": { "limit": 5 } } ] }
```

- `name`: 1 to 32 characters, no control characters and **no `/`** (the saved state is keyed by
  it, `p<pack>/<name>/<prop>`, so a `/` could make two keys the same; `triggers.json` is refused).
  `script`: a file stem in `scripts/` (`count` for `scripts/count.luau`: `[a-z0-9_]`, 1 to 32
  characters, the same form a level's trigger uses). `fn`: a global function of the script.
  `params`: a JSON object, at most 4 KiB. Names are unique within the pack (a trigger's state and
  its switched-off flag are kept by pack id and name), and `on` is required, non-empty and
  without repeats (a prop gives two events, so there is no single default).
- `watch.prop`: the 32-hex hash of a prop **in this pack's own `props/catalogue.json`** that **no
  other source defines**: not the base catalogue (the base's Crate, `241fdaa00ada20a4caa7f179bcd42612`,
  is not allowed) and not another required pack. A world has one library of props with no record of
  origin today (`PropLibrary.defs`, `props.rs:96-99`), so the server records each hash's origin,
  and a trigger whose prop is not only this pack's is switched off at load. `on` is
  `["use"]`, `["state"]` or both. Nothing else may be watched: a pack knows no world coordinates
  (no boxes) and channel numbers are world-wide (a pack's channel would clash with the world's).

**How a world uses it.** Nothing is copied into the world. At start, for each required pack the
server reads `scripts/` and `triggers.json` from the pack's folder (as it reads its props,
`PropLibrary::add_pack`), compiles the scripts, and binds each trigger to every prop the world
holds whose hash is `watch.prop` (at most 64 props per trigger and 512 in the world), now and as props
are placed or removed. These are **virtual triggers**: they are not entities, they are not saved in zones or snapshots, and clients do not
receive them (a client that holds the pack has the files). Each binding has a virtual id
(from `0x8000_0000`; a pack trigger itself has one from `0x4000_0000`) that the event index watches.
Their saved state is a row in the world's `trigger_state` table keyed `p<pack id>/<trigger
name>/<prop entity>`. The row is deleted when the prop goes or stops being a prop (a binding that
goes takes its row with it; the open and each flush also prune such rows, but only for packs the
world requires now). A pack the world no longer requires keeps its rows, so re-adding it picks them
up. A row of a trigger that the pack no longer has is not deleted. Whether a trigger is switched
off, and its window of failures, are per `(pack id, trigger name)`, not per prop; the switch-off and
its reason are kept in the row `p<pack id>/<trigger name>`.
A pack's scripts run in **a VM of their own** (4 MiB, `PACK_MEMORY`), apart from the world's own scripts. A world binds scripts from at most 4 required packs (`MAX_SCRIPT_PACKS`; a fifth pack's props load, its triggers are not bound and the log says so), so at worst 24 MiB in all, with the world's own 8 MiB, and each
trigger has its own frozen environment, so a pack cannot starve or tamper with the world's scripts.
Scripts of a required pack are also in the world's *known* set, so an editor's own `Trigger`
entity may name one. **It then runs that source in the world's VM with that editor's rights, not
the pack's**: the editor is choosing to run the pack's code as their own, and a later editor panel
must say so. This is how a world owner reuses a pack's script away from its props, and with the
pack as a hashed, reviewed library, it is the way scripts are shared between worlds for now
(copying one script by use and copy rights waits for the editor's upload message, `vox-n4k.5`;
scripting.md, "What this does not do").

**Rights: a restricted Pack authority.** A pack trigger may read; set the `state` of props of its
own pack within 16 m of the prop it is bound to; show a notice to players within 16 m; call itself
later (`vox.after`); and keep its own state. It may **not** set blocks, move players, send them
through doorways, send on channels, or start or end an objective. **Why not the world owner's
rights:** the owner required the pack for its props, and a moderator reviewed the files for
content (h); neither reviewed it for the power to rebuild or relocate a world. A pack that needs more
needs a new pack schema and its own review. The world's own level scripts and its editors'
triggers have the world's rights (scripting.md, "Authority").

**Checks.**

- `vox-dist` (`crates/vox-dist/src/pack.rs`) **does not change**. It has no content allow-list: it
  checks only resource paths (`pack.rs:208-213`), and a content pack takes any checked path (the
  test `content_pack_takes_any_checked_path`, `:476`). It has no `vox-core` dependency, so it does
  not read the JSON.
- `vox-format` (`crates/vox-format/src/pack.rs`): the allow-list is its `cap_of` (`:295-325`), so
  the two paths and their sizes join it there, and `protocol.min >= 17` is checked when either is
  listed. On upload and on load, `triggers.json` is parsed
  by `vox_core::trigger::PackTriggers::parse` (shape, caps, names), every `script` names a file in
  the pack, every `watch.prop` is a hash in the pack's catalogue (that no other source defines is
  checked when a world loads the pack), and every `.luau` passes the
  `vox_format::script::check` rule (UTF-8, size, no control characters but `\n`, `\t`, `\r`).
- **Luau is not compiled by the directory** (it has no Luau). A script that does not compile is
  found when a world starts: its triggers are switched off with the message in the log, and the
  world still starts (unlike a bad block list, a script gives out no ids). A `triggers.json` that is too large or does not parse does stop the world (`load_scripts`, `bins/vox-server/src/packs.rs`).
- The client's loader (`crates/vox-world/src/packs.rs`, `content_path_ok`, `:521`) accepts these
  two paths and **fetches and verifies them** like every file in the pack (size and SHA-256), so
  its store matches `pack.json`. It never runs them: a script runs only on a world server.
- A moderator reads the scripts as part of review (h).

A world cannot use content packs and signed packs (signed-packs.md) that add blocks together: the
server refuses to open it, because both would claim the same block ids.

## Decisions on review

1. **v1 is blocks and props.** Biomes need per-world tables first (a).
2. **Ids by reserved range, never reused,** in the world's `packs` row; no rewrite of chunks,
   `chunk_state` or the edit log (c, d). Sorting by pack id was rejected.
3. **Persistence** covers SQLite and the snapshot manifest; the zone header field is left alone (d).
4. **Wire:** `Welcome.palette` stays base only; `Packs` is last; a missing pack refuses the join;
   `Travel`, `Prepare` and the directory carry the destination's packs (f).
5. **Consumers** and `vox-host` are listed (e); the **client rebuild** has a section (g).
6. **Removing a pack** keeps its range and draws "missing"; only `--drop-pack` makes air (d).
7. **Gate:** pending packs only in the uploader's own unlisted worlds; moderators approve (h).
8. **Serving:** zips are blobs in the directory's SQLite (Litestream keeps them), unpacked on demand; approved packs' files are public at `/api/packs/<blake3>/files/<path>`, immutable; uploads under `/api/packs/*`. The `/dl/p/...` R2 keys wait for a later sync (h).
9. **The required list** changes only at world start (e).
10. **Scripts and triggers** (2026-12-02): a pack may carry them; they are virtual, bound to props that only the pack defines, run only on the world server, in a VM of the pack's own, with a restricted authority; no schema or version bump (l). A pack is also the way scripts are shared between worlds for now.

## Implementation steps

One bead each, in dependency order, each with its own check. Step 8's fetch depends on step 10, and step 4a depends on step 3b.

1. **Pack parse and merge.** New `crates/vox-core/src/pack.rs` (`//!` doc) and `lib.rs`: names,
   ranges, merged palette and blocks JSON with placeholders, checks of e's consumers on
   placeholders. `cargo test -p vox-core pack`.
2. **Protocol 15.** `crates/vox-core/src/wire.rs`: `PROTOCOL` 15, `PackRef`, `ToClient::Packs`
   last, packs (`PackSource`) on `Travel` and `Prepare`, byte-pin tests, history comment. `cargo test -p vox-core wire`.
3. **Zip checks.** New `crates/vox-format/src/pack.rs`: the path, entry, IHDR and size rules of i,
   pack hash (BLAKE3 of `pack.json`'s bytes, and each file's SHA-256 pin), with tests on hostile zips. The zip reader is native only: the servers and the launcher read zips, and the browser never does (it fetches the unpacked files, h), so no zip reader is needed in wasm. `cargo test -p vox-format pack`.
3b. **vox-art material limit.** `crates/vox-art/src/palette.rs`: `MAX_MATERIALS` (`:11`) goes from 64 to 255, one colour per block, so a world's defined blocks fit under the 255-colour ceiling (`:17`); its test at `:157` follows. Needed by 4a. `cargo test -p vox-art palette`.
4a. **Server palette.** `bins/vox-server/src/` (`world.rs`, `main.rs`, `flags.rs`): `--packs`, the required list from `vox::Settings`, and the merged palette to every consumer in e (`build_palette` as its row there says). Needs steps 1, 2 and 3b. `cargo test -p vox-server`.
4b. **Server persistence and start.** `bins/vox-server/src/` (`world.rs`, `snapshot.rs`) and `crates/vox-format/src/store.rs`: the `packs` row and start checks (d), `Manifest.packs`, and `Packs` sent after `Welcome`. Needs 4a. `cargo test -p vox-server`.

    Built as follows. The row is `[{ id, offset, version, blake3, names, state }]`, lowest offset first, written in each flush with the chunks and also at a start that changed it. A start that holds a saved row refuses one that does not read. `Snapshots::take_with_packs` records `Manifest.packs` (not in `root`; `take` records `None`). A restore builds its world with the merged `kinds` and logs when the snapshot's pack identity is not the world's now. `Packs` is sent in `send_world`, so watchers get it too, and only when some pack is required: a pack of props alone has no range, so (step 9) it goes as a `PackRef` with `offset` 0 and `count` 0. The same id with the same BLAKE3 is also refused when the saved `names` differ from the pack's (`resolve`: "the saved block names do not match the pack"), though the table above says "nothing"; and a pack whose version is not one a `PackRef` takes is refused at load. A row in the 4a shape (`[{ id, offset }]` only) no longer reads, so a local 4a database needs its `packs` row deleted; 4a was not released.
4c. **`--drop-pack`.** `bins/vox-server/src/snapshot.rs` and `world.rs`: the rules in d. Needs 4b. `cargo test -p vox-server`.
    Built as follows: `vox-server --db <db> --drop-pack <id>` runs with the world closed (not with
    `--restore-at`). It is refused without a snapshot store, for a pack the world never held and
    while the pack is required; an already dropped pack is a no-op. It snapshots, sets every cell
    in the pack's range to air through `World::set` (so their state goes too), writes the chunks,
    `chunk_state` and the `packs` row (`dropped`) in one flush, then snapshots again. A crash
    before the flush changes nothing (run it again). A crash after the flush and before the second
    snapshot leaves the database right but the newest snapshot still holding the pack's blocks:
    restoring that snapshot would bring them back into a dropped range, where they draw as the
    missing block and edits refuse them (a known gap).
5. **Host.** `bins/vox-host/src/lib.rs` (`hosted_config`) and the directory's world-to-host pack
   fetch: per-world required list. `cargo test -p vox-host`.
6. **Directory.** `bins/vox-directory/` (new `packs.rs`, `state.rs`, `game.rs`, `routes.rs`):
   upload, states, the gate on set and on report, packs in the travel answer and world list,
   `apps/edge/src/worker.ts` `DL_KEYS` and its test. `cargo test -p vox-directory`, then
   `cd apps/edge && bun test`.
7. **Client: atlas rebuild.** `crates/vox-world/src/`: `blocks.rs`, `far_tree.rs`, `client/receive.rs`, `client/mod.rs` (names and `block_ids()`), `wheel.rs`, `menu.rs`, `editor/fill.rs`, `editor/node.rs`, `editor/mod.rs` (lists built from `block_ids()` skip holes):
   per-world `Palette`, atlas, materials, `MeshTables`, far colours, missing block, remap by
   offset. `cargo check -p vox-client`.
8. **Client: join refusal and travel.** `crates/vox-world/src/client/mod.rs` and
   `bins/vox-client`: handle `Packs`, refuse with the message, stay in the old world on a missing
   pack at travel; use a flag other than `--pack` (launcher.md). The fetch of a missing pack needs step 10. `cargo check -p vox-client`.

    Built as follows (with step 10). **Decision:** the client fetches packs itself, desktop and browser alike, from the directory's public route (h); the launcher does not prefetch in v1. `receive` (`crates/vox-world/src/client/receive.rs`) handles `Packs`: a list that fails `sane_packs` refuses the world; the same list as the last world reuses the built blocks; otherwise it starts a load (`Then::Join`). While a load of the world's own packs runs, `receive` holds back every message the link sent after `Packs` and takes them in again, in order, once the blocks are built, so no chunk is read or meshed against the wrong palette (past 64 MiB held, the world is refused). A refusal made while the batch is read (a `Packs` list that is not sane, or one the loader will not take) drops the rest of the batch, so a later `Ready` cannot undo it. When the load is done, `pack_step` merges (`packs::merge_loaded`, ranges from each `PackRef`'s `offset`), calls `Blocks::rebuild` and `WorldClient::use_merged_names`; the merged list must start with the Welcome's names (the server's base list), or the world is refused. A welcome after a pack world, with no `Packs` before its first chunk, rebuilds the base set (`Then::Base`). **A refusal** is the existing status line: `refuse_world` drops the link and shows the message (and a notice) naming the pack and its version ("This world needs pack `cave-stone` version 1.0.0: ..."); after a portal it also sets the "Can't reach the world" status, and `travel_check` turns the trip back to the world you left. `Packs` comes after the Welcome, which clears `travel`, so the return point is kept as `back` until `Ready` and `refuse_world` puts it back. **Travel:** `Travel` with a `packs` list is kept (`Then::Travel`) and the hop waits; when every pack is here the client reconnects as before, and when one is not it stays in the old world with the message as a notice. `Through` is not asked again while the hop waits. A portal's load gets 45 s (`packs::TRAVEL_S`), under the 60 s life of the ticket the world issued before the fetch; a slow fetch leaves you here with a notice, and what came is kept for the next try. `Prepare` only warms the cache (`Then::Warm`), and only when nothing else is loading. The desktop reads the directory from `--directory` (default `https://vox.fail`; `bins/vox-client/src/lib.rs` reads it too, so `main.rs` is unchanged). `cargo test -p vox-world pack`.
9. **Client: props.** `crates/vox-world/src/props.rs`: palettes keyed `(pack id, palette_version)`,
   `<pack>:<id>` ids. `cargo test -p vox-world props`.

    Built as follows. **Decision (lead):** a pack that adds no blocks is a `PackRef` with `count: 0` and `offset: 0` (f). Wire: `PackRef::valid` and `sane_packs` as in f. Server: `Active::refs` includes such packs (it left them out in step 4b) and `Active::prop_folders` lists each required pack's unpacked folder; `world.rs` passes them to `PropLibrary::add_pack` right after the base props load. Client: `Loaded::props` (`packs::PropFiles`) carries the checked bytes of `props/catalogue.json` and `props/palette.json` when `pack.json` lists them; `merge_loaded` skips `count: 0` refs (their offset is not a range) and calls `props::use_packs`, which a call with no packs clears. `props::blob_path` returns the pack's path for a pack's hash, but only for a blob the pack has (a catalogue that lists a hash with no file leaves it the base's). In the browser `files::want` does nothing for a file already kept, so asking for a pack's blob (the props loader, the editor's ghost, the wheel) cannot put an empty file over it. `cargo test -p vox-core wire`, `cargo test -p vox-server`, `cargo test -p vox-world`.
10. **Fetch.** `crates/vox-world/src/files.rs` (browser: fetch `pack.json` and its files by hash, check the BLAKE3 of `pack.json` and each SHA-256 pin in wasm) and
    the launcher's crate (launcher.md, "Layout"): fetch `/api/packs/<blake3>/files/<path>` (h), verify, cache, retry.
    `cargo check -p vox-world --target wasm32-unknown-unknown`.

    Built as follows. `crates/vox-world/src/packs.rs` (not `files.rs`: the loader is shared, and `files::put` is only the browser's store). A `Loader` never blocks and is polled each frame. For each pack it takes `pack.json` from the store or from `<directory>/api/packs/<blake3>/files/pack.json`, checks that its BLAKE3 is the named hash, parses it with `vox_dist::pack::PackManifest::parse` (which builds for wasm32), and checks that it is a content pack with the named id and version, for this protocol, at most 64 KiB, 1,024 files and 64 MiB, one file at most 1 MiB and a tile at most 96 KiB. Every listed path must be on the allow-list in i (`packs::content_path_ok`); an unknown file refuses the pack. Then each listed file is read from the store or fetched, and kept only if its size and SHA-256 match (a tile PNG's header must also say 128 by 128). The block count must equal the `PackRef`'s `count`. At most four requests run at once (a pack's `pack.json` waits for a free place like a file), a network error is retried once, a request that is silent for 30 s or a load over 120 s fails, and a list over 16 packs or with a pack id or hash twice is refused. The store is `<player folder>/packs/<blake3>/` on the desktop (every file is checked again on each use) and `packs/<blake3>/` in `files::put` in the browser, so the tile reader finds both. With no player folder set, the desktop's folder is the install folder (`files::user_dir`). The desktop fetches on a thread per request with `ureq` (a body cap and a 30 s timeout); the browser queues the URL (`packs::take_requests`) and `bins/vox-client/src/lib.rs` fetches it and calls `packs::deliver`. The launcher's crate is not involved. `cargo test -p vox-world pack`, `cargo check -p vox-client --target wasm32-unknown-unknown`.
