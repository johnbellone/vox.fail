# Design: the block catalogue (photo textures, shapes, working blocks, circuits)

Status: **built** · 2026-12-01, built on the branch released as 0.4.0 · phases P1 to P9 are in:
the texture pipeline, the 160 base blocks with 148 CC0 materials, shapes, working blocks, circuits,
`Charged` and the reaction table, protocol 17 (shipped after main's 15 and 16). What is left out: the PNG tiles of the 128 px browser
fallback are not moved onto the pack (they stay in git and in the page); `Chunk` has no palette
accessor yet (section 9); blocks that a pack adds get no circuit or reaction rows; the block wheel is
off, so the Blocks screen and the nine quick slots are the way to choose; the measurements of P9.3
are in `docs/design/block-catalogue-measurements.md`, written by the lead. The text below is the
design as it was written, with its phases. A lead turns each phase into beads for
`vox-writer` (see [AGENTS.md](../../AGENTS.md), "Models and subagents"). Every step below is sized
as one bead: at most eight files to read, a few to change, one acceptance command.

Related: [block-state.md](block-state.md) (state kinds, the sim tick, fire; `Wet` is the model for
a new kind), [block-scale.md](block-scale.md) (the quarter-metre block),
[chunk-streaming.md](chunk-streaming.md) (meshing and streaming),
[ground-relief.md](ground-relief.md) (what `block.wesl` already does on tops),
[props.md](props.md) (props are a different thing: their own finer voxels),
[cloudflare-hosting.md](cloudflare-hosting.md) (the edge and R2),
[signed-packs.md](signed-packs.md) (signed signed packs: how the texture files are
published, fetched and checked).

## Summary

Vox has 25 blocks with 128 px procedural tiles. This design grows that into a catalogue that
matches the standard version of the best-known block game **by function** (every kind of block a
builder expects: stone family, woods, ores, colour sets, glass, ice, slabs and stairs, doors,
levers, lamps that respond, wires and logic), with **our own names** and **photo textures** from
CC0 sources. It also makes blocks react to each other (fire and water, heat and ice, charge and
metal) on the server's sim tick, deterministically, as fire does today.

Four pieces, built in this order: a texture pipeline and the block texture pack on the signed
signed packs of [signed-packs.md](signed-packs.md) (P1 to P3); retexturing the 25
(P4); the new full cubes (P5); then shapes (P6), working blocks and circuits (P7) and reactions
(P8).

## 1. Status and owner decisions

These are fixed. Do not reopen them in a bead; ask the lead.

1. **CC0 only.** Every texture comes from a CC0 source. The sources manifest records the licence
   for each asset. An asset whose licence we cannot show is not used.
2. **Parity scope: everything.** Full cubes; shapes (slabs, stairs, fences, walls, panes, doors,
   trapdoors); working blocks (doors that open, levers, buttons, pressure plates, lamps that
   respond); and a circuit system (power sources, wires, delays, logic), simulated
   deterministically on the server like fire.
3. **Our own names.** Never the other game's names or coined terms, and never its textures. The
   other game's coined terms for its mechanics and dimensions do not appear in data, code, docs or
   art. Real material and plant names (granite, slate, oak) are fine. The other game may be named only as
   the reference we match by function, never as a source of names or art.
4. **One photo texture covers 1 m.** A block is 0.25 m, so a texture spans 4 x 4 blocks. UVs
   come from the place in the world and carry across merged faces.
5. **The current 25 blocks keep their ids and names** and are retextured with photos. The first
   25 names keep their places in `data/blocks.json` (an id is the block's index + 1;
   `vox_core::palette_names`), and the test in `crates/vox-core/src/lib.rs` pins them in order. A
   name is never renamed or removed. Past the first 25, a new block may sit anywhere in the file,
   because a saved world does not depend on the file's order: it keeps its own palette by name. A
   block with `"hidden": true` (`sodden_dirt`, for one) is in the palette like any other, but stays
   off the block wheel and the Blocks screen (`hidden_names` in `crates/vox-world/src/wheel.rs`).
   The server stores the palette in the world's database (the `meta` key `palette`, read in
   `WorldState::open` in `bins/vox-server/src/world.rs`), appends each name it lacks at the end and
   keeps the ids in its chunks; the client maps the names in `Welcome` to its own ids by name (`remap` in
   `crates/vox-world/src/client/mod.rs`, an unknown name draws as `stone`). So a later addition,
   base or variant, never moves an id in an existing world. Step P4.9 pins this with tests. In a
   fresh world the ids follow the expanded list: the bases in file order, then the variants
   (section 7).
6. **A new state kind `Charged` (6)** and a **data-driven reaction table**
   (`data/reactions.json`) run on the server's sim tick. The wire protocol goes **14 to 15**.
   The reactions include: fire meeting wet goes out and steams; snow or ice meeting heat melts
   and wets; magma meeting water becomes obsidian or basalt; charge runs along metal and through
   wet blocks (the circuit solver does this, section 8); charge next to something burnable ignites
   it.

Choices made while drafting, which the owner may reverse (each is
marked **recommendation**): orientation lives in the block id (section 7); the tint of the colour
sets is a table entry, not a baked layer (section 5); the Worker serves the texture files from R2
(section 6); circuits solve on a `Use` at once and use the sim tick only for timing (section 8).

## 2. Research

Verified by the lead before this document was written. "To check" marks anything a bead must
confirm before relying on it.

**Texture formats in Bevy 0.20.1**

- Bevy loads pre-compressed **KTX2** (BCn, ASTC, ETC2, Zstandard supercompression) in pure Rust
  (`bevy_image` `ktx2.rs`, with `ruzstd` through the default feature `zstd_rust`). It works on
  wasm32.
- Bevy's built-in `basis-universal` feature does **not** compile for `wasm32-unknown-unknown`
  (Bevy issue #17657, open). `bevy_basisu_loader` (third party) has web support through
  Emscripten JavaScript glue; its release 0.6.1 targets Bevy 0.18 and its main branch
  0.20.0-rc.1; it is experimental. **Decision: do not use Basis.** We pre-encode one file set per
  GPU format.
- Our atlas is built in code (`blocks.rs`, `Image::new_uninit`), so the format can be chosen at
  run time from the GPU's `CompressedImageFormats` (`bevy_image`).
- wgpu default limits: `max_texture_dimension_2d` 8192, `max_texture_array_layers` 256.

**Browser support for compressed textures (WebGPU, caniuse)**

| format | where it works |
| --- | --- |
| `texture-compression-bc` | Chrome and Edge on desktop, 144 and later. Not Safari, not Firefox. |
| ASTC and ETC2 | Chrome on Android 121 and later; Safari and iOS 26 and later; Chrome on desktop only partly (Linux, Intel Gen12 and later). |
| none | Firefox. An uncompressed fallback is required. |

**Memory for about 150 textures with three arrays and mips**

| size | compressed (about 3 B/px: BC7 colour, BC5 normal, BC7 data) | uncompressed, packed (about 10 B/px: RGBA8 colour, RG8 normal, RGBA8 data) |
| --- | --- | --- |
| 1024 | about 600 MB | not planned |
| 512 | about 150 MB | not planned |
| 256 | about 38 MB | about 131 MB |
| 128 | not needed | about 33 MB |

Plan: desktop 512 by default and 1024 as "ultra"; browsers with compression 256; Firefox and
mobile 128.

**Sources (CC0 only, the owner's decision)**

- ambientCG: CC0 1.0. API `https://ambientcg.com/api/v2/full_json`; zips in 1K to 8K, JPG or PNG.
- Poly Haven: CC0. API `https://api.polyhaven.com/files/<id>`; maps Diffuse, `nor_gl`,
  Displacement, `arm`; 1k to 8k; an md5 per file.
- cgbookcase and ShareTextures: CC0, but the licence is checked per asset (to check, and the check
  is recorded in the manifest).

**Hosting**

- Cloudflare R2: $0.015 per GB-month, the first 10 GB free, no egress fees. The project already
  has an R2 bucket for Litestream (`vox-data`, `deploy/cloudflare-setup.sh`).
- Workers static assets: 25 MiB per file; 20,000 files free, 100,000 paid.
- Git LFS on GitHub (10 GiB storage and bandwidth free): rejected. Hugging Face: rejected
  (machine-learning oriented).
- Originals at 4K are about 115 to 270 MB per ambientCG material zip.

**What the code does today (read for this design)**

- `crates/vox-world/src/blocks.rs`: `TILE` is 128 px, `PAD` 8, 8 columns, 5 mips. `build_atlas`
  makes five RGBA8 images (colour, normal from the height map, roughness and metal, glow, and
  heights with bump, relief and soak in G, B, A) and `setup` adds them as Bevy images.
  `BlockMaterial = ExtendedMaterial<StandardMaterial, BlockExt>`; `BlockExt` has bindings 100 to
  107 (parameters, atlas size, height texture and sampler, relief, relief origin, water, snow).
  WebGPU allows 12 uniform buffers a stage and the material uses them all (comment in
  `blocks.rs`). The packed vertex is 20 bytes (`block_vertex.wesl`): the face number in bits 0
  to 2, the wet level in 3 to 4, the shading in 8 to 15, the place across the face in blocks in
  16 to 27, the mood in 28 to 31; bits 5 to 7 are unused (to check in `pack_face` and
  `with_mood`).
- `assets/shaders/block.wesl`: repeats the tile across a merged face, parallax by the height map,
  re-samples colour, glow, roughness and the normal map with unwrapped derivatives, then wet, ground
  relief, snow and char.
- `crates/vox-core/src/state.rs`: `Kind` is 1 to 5 (`Burning`, `Char`, `Snow`, `PlantChar`,
  `Wet`); `Kind::from_u8` returns `None` for an unknown one, and readers skip it.
  `MAX_STATES_PER_CHUNK` is 4096. A change of a cell's block id clears every state at that cell
  (`World::set`).
- `crates/vox-core/src/wire.rs`: `PROTOCOL` is 14. `ToServer` has `Edit`, `Fill` and others;
  `ToClient` has `Edits`, `ChunkState`, `State`. `MAX_MESSAGE` is 64 KiB. The welcome message
  carries the palette names (`ToClient::Welcome.palette`).
- `bins/vox-server/src/world.rs`: `sim_run` runs, per 500 ms tick, fire, then snow, then wet.
  Fire's block changes are ordinary edits under the reserved player id `wire::FIRE_PLAYER`.
  `STATE_PER_TICK` is 2048 state keys a tick. `bins/vox-server/src/sim.rs` has `roll(seed, tick,
  cell, salt)`, `MAX_BURNING` (16384) and the `--fire-cap` flag (1 to 4096,
  `bins/vox-server/src/flags.rs`).
- `bins/vox-server/src/doors.rs` is about **portal doorways**, not doors made of blocks. New code
  for block doors must not reuse that module or `DoorState`.
- `crates/vox-core/src/body.rs`: `Body::travel(solid: impl Fn(Cell) -> bool, ..)` tests whole
  cells. `STEP_UP` is 0.525 m (two blocks).
- `bins/vox-client/src/lib.rs` (`start`, wasm): fetches `data/blocks.json` and every tile's PNG
  and height PNG before the world starts, through `crates/vox-world/src/files.rs` (`put`,
  `read`, `want`).

## 3. Block list

Names are ours. "Function" says what a builder uses the block for, in plain words. "Source" is the
photo category to try first (an ambientCG or Poly Haven category; **every id is "to choose"** and
every category is "to check" until a bead looks it up). Flags: **B** burns, **S** soaks rain (has
a `soak`), **G** glows, **C** conducts charge. New blocks are appended to `data/blocks.json` in
the order of these groups. Shapes (slab, stairs and so on) are not rows: they come from families
(section 7).

### 3.1 Existing 25 (ids and names stay; retextured in P4)

| name | function | source | flags |
| --- | --- | --- | --- |
| grass | grass-topped earth | Grass or Ground | S |
| dirt | plain earth | Ground | S |
| stone | plain rock | Rock | S |
| cobblestone | rough rock, mortarless | Rocks or PavingStones | S |
| bricks | fired clay bricks | Bricks | |
| planks | default wood boards | Planks or Wood | B |
| log | default tree trunk (bark sides, rings top) | Bark and Wood | B |
| sand | loose sand | Ground (sand) | S |
| gravel | loose gravel | Gravel | S |
| snow | snow cover block | Snow | S |
| leaves | default tree leaves | Leaves or Grass | B |
| glass | clear window | procedural stays (alpha) | |
| concrete | plain grey poured block | Concrete | |
| metal | plain metal block | Metal | C |
| tile | glossy tile | Tiles | |
| lamp | always-lit lamp | Metal or Plaster, plus glow | G |
| water | liquid | procedural stays (own shader) | C |
| obsidian | glassy dark rock | Rock | S |
| basalt | dark banded rock | Rock | S |
| magma | glowing hot rock | Lava or Rock, plus glow | G |
| ash | fine ash | Ground | S |
| crystal | glowing crystal | Rock (crystal), plus glow | G |
| fire | the hearth block, flame drawn by its own shader | procedural stays | G |
| pearl | pale glossy block | Marble | |
| lumen | soft glowing panel | Plaster, plus glow | G |

### 3.2 Natural (P5)

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| gritty_dirt | earth that grass does not grow on | cube | Ground | S |
| mud | wet soft earth | cube | Ground (mud) | S |
| clay | grey-brown clay block | cube | Ground (clay) | S |
| red_sand | red desert sand | cube | Ground | S |
| sandstone | sand pressed to rock | cube | Rock (sandstone) | |
| red_sandstone | the same, red | cube | Rock | |
| path | trodden earth strip, a little lower than a full block | the path shape of dirt (3.8; the block is `dirt_path`) | Ground | S |
| moss | thick moss | cube | Moss or Grass | B S |
| ice | clear ice | cube, see-through | procedural alpha plus Ice | |
| dense_ice | dense opaque ice | cube | Ice | |
| straw_bale | a bale of dry grass | cube | Straw or Fabric | B |

### 3.3 Stone family (P5)

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| granite | pink-speckled rock | cube | Rock | S |
| limestone | pale layered rock | cube | Rock | S |
| slate | dark deep rock | cube | Rock | S |
| marble | white veined rock | cube | Marble | |
| tuff | grey volcanic rock | cube | Rock | S |
| polished_stone | smooth stone | cube | Rock or Concrete | |
| stone_bricks | cut stone bricks | cube | Bricks or PavingStones | |
| worn_stone_bricks | cracked cut bricks | cube | PavingStones | |
| moss_cobblestone | cobblestone with moss | cube | Rocks plus moss | S |
| moss_stone_bricks | stone bricks with moss | cube | PavingStones plus moss | S |
| etched_stone | decorated stone block | cube | Rock | |
| smooth_basalt | smooth basalt | cube | Rock | |
| sandstone_bricks | cut sandstone | cube | Bricks | |

### 3.4 Woods (P5)

Six kinds: the default (`planks`, `log`, `leaves` above) and five more.

Each new species `<s>` is `birch`, `spruce`, `acacia`, `cherry`, `walnut` (plain tree names; the
species list is the lead's to change). Per species:

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| `<s>_log` | trunk, bark on the sides, rings on the ends | cube | Bark and Wood | B |
| `<s>_planks` | boards | cube | Planks or Wood | B |
| `<s>_leaves` | foliage | cube | Leaves | B |

Species planks are the base of the wood shape families (fence, gate, door, trapdoor, slab, stairs,
button, plate; section 7).

### 3.5 Ores and mineral blocks (P5)

There is no inventory yet (see block-state.md, "server-side inventory ... not built"), so an ore is
a decorative block in a stone, until items exist.

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| coal_ore, iron_ore, copper_ore, gold_ore, azurite_ore, diamond_ore, emerald_ore, cinnabar_ore | rock with a visible mineral | cube | Rock plus a mineral overlay made in the pipeline | |
| coal_block | solid coal | cube | Rock (dark) | B |
| iron_block, copper_block, gold_block | polished metal blocks | cube | Metal | C |
| diamond_block, emerald_block, azurite_block | gem blocks | cube | Marble or Rock, tinted | |

An "overlay" is a mask the build script lays over a stone photo with the mineral's colour. It is
made from our own noise, not from a game's art (see section 4, step P1.4).

### 3.6 Colour sets (P5)

Three neutral photo materials, each shown in 16 colours by a **tint** (section 5): the colour
list is white, light_grey, grey, black, brown, red, orange, yellow, lime, green, cyan,
light_blue, blue, purple, magenta, pink.

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| cloth_`<colour>` | soft woven block, 16 colours | cube | Fabric | B |
| stucco_`<colour>` | smooth poured block, 16 colours (the existing `concrete` stays as its grey) | cube | Concrete or Plaster | |
| clay_`<colour>` | glazed fired block, 16 colours | cube | Tiles or Clay | |
| plain_clay | unglazed fired block | cube | Clay | |

### 3.7 Glass, panes and ice (P5, P6)

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| glass (existing) | clear window | cube | procedural | |
| glass_`<colour>` | tinted window, 16 colours | cube, see-through | procedural alpha, tint | |
| `<glass>_pane` | thin window | pane (P6) | same | |
| ice, dense_ice | see 3.2 | cube | | |

### 3.8 Shape families (P6; see section 7)

| family | applies to | function | variants in the id |
| --- | --- | --- | --- |
| slab | stone family, woods' planks, bricks, sandstone, metal blocks | half a block high | bottom, top |
| stairs | the same | step up | 4 facings x bottom or top |
| fence | woods' planks | post and rails, connects to neighbours | none (connections come from neighbours) |
| wall | cobblestone, moss cobblestone, stone bricks, worn stone bricks, moss stone bricks, bricks, sandstone, sandstone bricks | thick fence of stone | none |
| pane | glass, tinted glass (no metal grate block yet) | thin plate, connects | none |
| carpet | cloth colours | one sixteenth of a block high | none |
| gate | woods' planks | a door in a fence | 4 facings x open or shut |
| door | each wood, plus metal | a panel; connected panels open together (see Scale below) | 4 facings x open or shut x hinge side |
| trapdoor | each wood, plus metal | a hatch in a floor or wall | 4 facings x bottom or top x open or shut |
| path | dirt (the block is `dirt_path`) | a strip 15 sixteenths high; it covers only its bottom face | none |

### 3.9 Working blocks (P7)

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| lever | a switch you flip; stays on or off | small, 6 attach sides x on or off | Metal and Wood | |
| button_wood, button_stone | a push button; gives a short pulse | small, 6 attach sides x pressed or not | Wood, Rock | |
| plate_wood, plate_stone, plate_metal | a pressure plate; on while something stands on it | one sixteenth high x pressed or not | Wood, Rock, Metal | |
| switch_lamp | a lamp that lights while charged (the existing `lamp` stays always lit) | cube | Metal plus glow | G (when charged) |
| lantern | a hanging light | small | Metal plus glow | G |
| torch | a wall or floor light | small, 5 attach sides | Wood plus glow | G |

### 3.10 Circuit parts (P7)

| name | function | shape | source | flags |
| --- | --- | --- | --- | --- |
| generator | a block that is always charged | cube | Metal | C G |
| wire | carries charge, weaker with each block | one sixteenth high on the floor, connects | Metal (copper) | C |
| relay | passes charge on after a delay of some sim ticks (delays of 1, 2, 4 or 8 sim ticks) | cube, 4 facings x its delays | Metal | C |
| inverter | charged when its input is not | cube, 4 facings | Metal | C |
| gate_and, gate_or, gate_xor | logic: two inputs, one output | cube, 4 facings | Metal | C |
| sensor | charged when a player is within 8 blocks (`circuit::SENSOR_RANGE`) | cube | Metal | C |

Also conducting, from the data tags and not as blocks of their own: any block with the `conducts`
tag (metals, `water`), and any block whose top is `Wet` (section 9).

### 3.11 Left out of this design (a later catalogue document)

Needs items, climbing, entities or a second sim: ladders, vines, rails, beds, chests,
crops and farmland, pistons, dispensers, bells and musical blocks, explosives, power-dust items, flowing-water and lava-flow mechanics beyond what `fluid` does today. They are named so
nobody adds them to a bead by accident.

## 4. Texture pipeline (P1)

**Goal.** From a list of CC0 materials, build deterministic, tileable maps at four sizes and pack
them for the engine. The build is a Python tool in `tools/assets/` (the project's asset builders
are Python: `build_blocks.py`). Nothing is copied by hand.

**Files**

| path | what | in git |
| --- | --- | --- |
| `data/materials/sources.json` | the manifest: one entry per material | yes |
| `tools/assets/materials.py` | read, validate and write the manifest and index | yes |
| `tools/assets/fetch_materials.py` | download originals, check md5 and licence | yes |
| `tools/assets/build_materials.py` | originals to maps, fallback PNGs, packs, index | yes |
| `assets/blocks/materials/<name>.{colour,normal,height,rough}.png` | the 128 px fallback | yes |
| `data/materials.json` | the material index: one row per material (section 5) | yes |
| `build/materials/` | originals and packs while building | no (git-ignored) |

**Manifest entry** (all fields required unless marked):

```json
{ "name": "granite", "source": "ambientcg", "asset_id": "<to choose>",
  "licence": "CC0-1.0", "licence_url": "<page>", "retrieved": "2026-12-01",
  "files": [{ "kind": "colour", "url": "<url>", "md5": "<hex>", "bytes": 0 }],
  "normal_convention": "gl", "tileable": true, "overlay": null, "notes": "" }
```

- `source` is one of `ambientcg`, `polyhaven`, `cgbookcase`, `sharetextures`. The last two also
  carry `licence_checked: { "url", "date" }`.
- `normal_convention` is `gl` (green up, Poly Haven `nor_gl`) or `dx`. The build flips `dx` to `gl`.
  Our packs are `gl`, and the shader expects GL: `block.wesl` negates green after decoding,
  because the tangent frame's +y runs down the image (+v), as the atlas's normals did.
- A material made by the build from our own noise (the ore overlays, the glass tints) has
  `"source": "own"` and no files.

**Build steps for one material.** Read the original, take or derive the four maps (colour sRGB;
normal; height; roughness from the roughness map, from the `arm` map's green, or from a gloss map
inverted; the build packs height, roughness and the glow mask into one `data` map), check that it tiles (edge difference report; a failure is a warning, not an error),
resize with a Lanczos filter to 1024, 512, 256 and 128, renormalise normals after resizing, and
write the 128 px PNGs. Packs are then built per size and per format (below).

**Packs.** One file per (size, format, array): a KTX2 **array** texture, one layer per material in
the order of `data/materials.json`, with all mips and Zstandard supercompression. There are
three arrays: `colour` (RGBA; sRGB; alpha for glass), `normal` (RG) and `data` (linear: R height,
G roughness, B glow mask, A unused; the glow mask is 0 for a material that does not glow).
Formats: `bc` (colour BC7 sRGB, normal BC5, data BC7 linear), `astc` (ASTC 4x4: colour sRGB,
normal and data linear), `etc2` and `raw` (colour RGBA8 sRGB, normal RG8, data RGBA8 linear; the
128 and 256 fallbacks). The encoder is chosen by the spike in step P1.6: candidates are KTX-Software's
`ktx` tool and `basisu` (both to check for array input, BC7 and ASTC output and Zstandard).
Packs go to `build/materials/` and, once uploaded, to R2 (section 6). A pack is named by the
BLAKE3 hash of its bytes and listed in a small `packs.json` manifest.

**Hard limits the build enforces.** At most 256 layers per array (wgpu's default
`max_texture_array_layers`); every licence is CC0; every manifest md5 matches; no file over 25 MiB
goes in a Workers asset directory.

## 5. Engine (P2)

**What changes.** The atlas (`build_atlas`) is replaced by texture arrays. Everything in the world
that uses `BlockMaterial` keeps working: parallax, normal mapping, glow, wet, snow, char,
relief, face merging.

**Texture arrays in `BlockExt`'s own bindings.** Four of the standard material's six texture slots
hold an atlas today. The new arrays are bound by `BlockExt` itself, from binding 108 up, each a
texture and a sampler. There are **three**: `colour` (RGBA; sRGB; alpha for glass), `normal` (RG)
and `data` (linear: R height, G roughness, B glow mask, A unused), plus the small table texture
below. The `StandardMaterial` inside
`BlockMaterial` then has no textures (the shader's `STANDARD_MATERIAL_FLAGS_*_TEXTURE_BIT`
checks and `pbr_bindings::*_texture` reads in `block.wesl` are replaced by array reads). The
existing height texture at 102 and 103 is removed; the `data` array's R channel replaces it.
Settled by P2.1. Bevy 0.20.1
accepts `#[texture(N, dimension = "2d_array")]` on `BlockExt`: the derive takes `2d_array`
(`bevy_render_macros-0.20.1/src/as_bind_group.rs:1614`). A one-layer file gets no array view from
Bevy's loader (`bevy_image-0.20.1/src/ktx2.rs:288`, which sets the dimension only for more than one
layer), so `materials::decode_array` sets `D2Array` itself. The texture limit is per shader stage
and counts every texture binding in the pipeline layout, whether the shader reads it or not. WebGPU's
default is 16 (`wgpu-types-29.0.4/src/limits.rs:383`). Bevy requests the adapter's limits when its
priority is `Functionality` (`bevy_render-0.20.1/src/renderer/mod.rs:322-332`, on any backend), so
on WebGPU the adapter reports the default 16 unless the browser grants more. The count for the
block pass on WebGPU, in the game's real setup:

- **View group, about 5.** Two shadow maps, the cube-array and the 2d-array
  (`bevy_pbr-0.20.1/src/render/mesh_view_bindings.rs:276` and `:296`; the other shadow textures are
  webgl-only). The tonemapping LUT, when `TONEMAP_IN_SHADER` is set
  (`mesh_view_bindings.rs`, near line 390, `TONEMAPPING_LUT_TEXTURE_BINDING_INDEX`). Two cube
  textures for the environment map, because the game puts a `GeneratedEnvironmentMapLight` on its
  camera (`crates/vox-world/src/outdoors.rs:1110`, `portals.rs:733`) and there are no binding
  arrays (`bevy_pbr-0.20.1/src/light_probe/environment_map.rs:161-171`). The area-light and DFG
  LUTs need the `area_light_luts` and `dfg_lut` features of `bevy_pbr`, which the workspace does
  not turn on. SSAO, transmission, atmosphere, irradiance volumes and decals add more only when
  their keys are on; the prepass (bindings 20 to 23) adds up to four.
- **Material group, 10.** `StandardMaterial`'s six texture slots
  (`bevy_pbr-0.20.1/src/pbr_material.rs`; they stay in the layout even with no texture in them),
  the three arrays and the table texture. Today it is 7: the six slots plus `BlockExt`'s height
  texture at binding 102, which P2 removes.

So about 5 + 10 = **15 of 16**: it fits, with one to spare. P2.8 counts the real total on a browser
device (lead-run). If it is over, the fallback is to drop the table texture for a table packed
into a uniform, or to fold the glow out of the `data` array. The uniform-buffer limit (12, all
used) is why the new per-material numbers are in a **table texture** and not a new uniform.

**The material table.** `data/materials.json` has one row per *material slot*: the array layer, a
tint (rgb), bump depth, relief, soak, metallic and glow strength (the glow mask itself is the
`data` array's B channel).
It is read at start and uploaded as a small RGBA8 texture (`layer_tex`), one row per field, one
column per slot. A block's face names a slot, not a layer, so `cloth_red` and `cloth_blue` share
one photo layer and differ by their tint. **Recommendation:** tint as a table entry, because baking
the 48 coloured layers (3 sets x 16) would add about a third to every pack's download and memory
(against about 150 photos) for no new detail. The table also carries what the atlas's heights texture holds in G, B, A today (bump,
relief, soak), which are per tile there.

**Variants (P5.6).** A material can be a `variant` of another (`of`, a non-variant earlier in the manifest). It has its own row, so its own tint and values, and the row's `layer` is its base's, so the two read the same photos. The arrays and packs hold only the bases, one layer each. The table is three texels a row: texel `(2, slot)` is `[layer, 0, 0, 0]`, and the shader samples every array at that layer, not at the slot. `slot(name)` is the row, so a face still names a slot. A row's `average` (the far-field colour) is its photo's linear average times the row's tint, for bases and variants alike, so a tinted block looks tinted from far off too. The manifest holds at most 256 materials, the engine's row limit.

**Vertex.** The packed vertex keeps its 20 bytes. The `tile` attribute (two 16-bit fractions,
the corner of a tile in the atlas) becomes the **material slot** (16 bits) and a spare. The
"place across the face in blocks" bits (16 to 27) are no longer needed for the texture (below) and
stay as they are until step P6.3 reuses them.

**World UVs, 1 m per texture.** `block.wesl` takes the UV from the fragment's position, not
from the corner of the face: for a top face `uv = pos.xz / 1 m`, for the sides the horizontal
axis and `pos.y`. The mesh's own positions are chunk-local and a chunk is 32 blocks, a
multiple of the 4 blocks a texture covers, so the local position gives the same phase as the world
position, with no precision loss far from the origin (the Void is 25 km across; to check that the
vertex positions are chunk-local in `mesh_cells`). The array sampler uses repeat addressing, so
no 8 px border or clamp is needed and **merging still works**: two faces merge when they have the
same slot, light and mood, and the texture continues across the join because the UV is a function
of position. The parallax march no longer clamps inside a tile rectangle; it wraps. Its depth
parameter is in tile fractions, so it must be re-scaled by four to look as deep as today (judged
by looking at screenshots, step P2.8).

**Format choice at run time.** `crates/vox-world/src/materials.rs` (new, with a `//!` doc) reads
the GPU's `CompressedImageFormats` (how to get them in the main world at start is **to check**:
Bevy's own `ImagePlugin::finish` reads `RenderDevice`) and picks in this order: `bc`, `astc`,
`etc2`, `raw`. The pick and the size give the pack names.

**Size per device.** `Detail` in `crates/vox-world/src/detail.rs` gets a `texture_px` field and an
override key. Defaults from the research: desktop 512 (1024 as "ultra"); browser 256 when a
compressed format is available, else 128; mobile 128. A flag or setting changes it. The first
frame uses the 128 fallback (in git, always present); a larger pack, when it arrives, is swapped
in place. Only one size is kept in memory.

**Also touched.** `block_colours` (the far field's colour table) reads each tile's average
from PNGs today; it must read the average from the index (the build writes it). The water
material takes `colour.clone()` from the atlas as its base texture; it needs its own small
texture once the atlas is gone. `Blocks::rects` and `MeshTables` hold atlas rectangles; they hold
material slots instead.

## 6. The block texture pack (P3)

Hosting no longer has a design of its own here. Every asset set is a signed **signed pack**
([signed-packs.md](signed-packs.md)): a manifest of files named by hash, signed by a
publisher the directory approves, hosted anywhere, checked by the client file by file. The
block textures are one such pack. This section says what is particular to them.

**Words.** In section 4 and P1.7, a "pack" is a built texture array file (one size, one format,
one map). In the signed-pack design that file is an **entry** of a signed pack. P1.7's
`packs.json` stays a list the build writes; it is not shipped, because the signed manifest
replaces it.

**The official texture pack** is named `vox-textures` and signed with the official key (owner,
offline; `vox-pack sign`). Its entries, for each size, format and map, are `texture` entries
with the `px` and the format tag, and its `materials` entry is the material index (`data/materials.json`).
The array files are named like `textures/colour.256.bc.ktx2`, which is what `pack_names(size,
format)` (P2.3) gives. The index and the arrays belong to one pack so that a layer number always
means the same material. Block definitions in the base pack `vox` name materials; the client
finds the slot in the index of the texture pack the world lists. A world with no `signed_packs` key lists
`vox` and `vox-textures` by default (signed-packs.md, section 6); a world with its own list
that leaves `vox-textures` out draws the 128 fallback. How several texture packs combine is left
open (signed-packs.md, section 12). In an entry, the format tag is `ktx2-` and the format name
of section 4 (`ktx2-bc`), while the file name carries the bare name (`colour.256.bc.ktx2`).

**Hosting, from the research, as decided:**

- **In git:** the sources manifest, the index, the 128 px fallback PNGs and the build scripts.
- **R2, private bucket:** the originals (about 115 to 270 MB per 4K ambientCG zip; the owner
  uploads).
- **R2, served by the Worker:** the signed manifest and the files, named by hash at
  `/packs/<hash>`, with `Cache-Control: public, max-age=31536000, immutable` (signed-packs.md,
  sections 4 and 9; steps R7.1 and R7.2). **Recommendation**, kept from before: the edge Worker
  serves them from an R2 binding, so there is one origin and no CORS to set up. The alternative
  is a public bucket on its own subdomain; the owner decides. Because the client checks every
  file's hash, any host or mirror may serve the same names.
- **Steam depot:** the desktop sizes (512 and 1024, the `bc` format and the `raw` fallback) ship in
  the depot in the cache layout (signed-packs.md, step R8.1), so a desktop player downloads
  nothing at run time. Browser players fetch the entries for their device and size.
- **Who does what:** an agent writes `vox-pack`, the Worker route and the client fetch. **The
  owner builds, signs and uploads** the pack with the offline key and creates the buckets; those
  need the key and Cloudflare credentials, which never go in the repository (AGENTS.md, "Working
  here"). CI only verifies.

**Browser download:** the signed manifest of `vox-textures`, then the three arrays for the chosen
size and format, and nothing else from the pack. They arrive after the world starts; until then
the 128 fallback draws. The client's pack fetch is its own streamed path (signed-packs.md,
steps R4.4 and R4.5), so the world is not held up. The verified bytes are given to `files::put`
under `packs/<id hex>/` (the pack id, not its name; signed-packs.md, section 9), and
`load_pack` (P2.5) reads them from there.

**Protocol.** The list of packs in `Welcome` is part of protocol 15 (shipped as protocol 17, after main's 15 and 16), the same bump as `Use` and
`Charged` (section 8). Step R4.1 of the signed-pack design owns the bump; P7.1 adds to it.

## 7. Shapes (P6)

**Where orientation lives. Recommendation: in the block id.** Every orientation or open/shut
variant is its own block id. The alternative, a state kind, was weighed and rejected:

| | id variants (chosen) | state kind (rejected) |
| --- | --- | --- |
| Capacity | ids are `u16`; chunks store them paletted | `MAX_STATES_PER_CHUNK` is 4096; a wall of stairs fills a chunk |
| Edits, undo, fill, prediction | work unchanged (`ToServer::Edit`, `Fill`, `vox-core::predict`) | a second message and a second prediction path |
| Persistence and joining | the chunk blob carries it | rides a separate `ChunkState` after the chunk |
| Far field and octree | an id maps to its base block | needs state in far tiles, which 0.2 left out |
| The invariant "a block change clears its states" | not involved | rotating a block must write the state again |

The price of id variants is a longer palette. Variants are **generated, not written by hand**:
`data/shapes.json` lists the families (section 3.8) and which base blocks get which; a pure
function in `vox-core` expands `data/blocks.json` plus the families into the full ordered name
list (`<base>_<family>` and a suffix for the variant, for example `_n_bottom`), the same on the
server and the clients. Base blocks stay in `data/blocks.json` (never renamed or removed; section 1, item 5). The expanded list is
the bases in file order, then the variants in a fixed order (the families in the order of
`data/shapes.json`, each family's bases in file order, each base's variants in the order the
family lists them). That order sets ids only in a fresh world. A saved world keeps its own
palette by name and appends the names it lacks (section 1, item 5), so a base added after the
variants exist, such as the doors, levers and lamps of P5 and P7, does not move any variant's id.
The welcome message carries the palette names;
whether the expanded palette fits under `MAX_MESSAGE` (64 KiB) is **to check** (count it after P5); if not, the
welcome carries the base names and both sides expand (the function is shared for exactly that).
Variants inherit their base block's rules (`burn`, `soak`, `snow_hold`, tags): `Rules::from_palette`
in `bins/vox-server/src/sim.rs` looks blocks up by name in `data/blocks.json`, so it must look up
the base of a variant (step P6.2).

**The shape table.** A shape is a list of boxes in sixteenths of a block (the unit the snow state
already uses for depth), for example a bottom slab is one box from y 0 to 8. Each shape also has
six "face covered" bits (does this block fully cover this side?), which let the mesher cull
the faces a neighbour hides. A full cube has all six. Connected shapes (fence, wall, pane, wire,
stair corners) have a base shape and a function from the four or six neighbours to the boxes: the
neighbours are read when meshing and when colliding, not stored.

**Mesher** (`blocks.rs`, `mesh_cells_roofs`). A shaped block emits faces from its boxes, at the
positions in the box, in the same packed vertex (positions are floats; the vertex's
"place across the face" bits, no longer needed by the UVs, are not used for shapes). Shaped
faces do not merge (they are few) and cull against a neighbour only when its covered bit says so.
Corner shading (the mesher's ambient occlusion from neighbours) for partial faces is **to check**;
start by shading a shaped face as a full one.

**Collision** (`vox-core/src/body.rs`). `Body::travel` takes `solid: impl Fn(Cell) -> bool`, whole
cells. Shapes need boxes. **Plan:** a new `vox-core::shape` module holds the table; `body.rs`
gets a `travel` that takes `boxes(cell) -> Option<&[Box16]>` beside the old one (the old one stays
as a thin wrapper so callers keep compiling); `blocked` tests the box against sub-cell boxes;
`slide` places the box against a box face rather than a cell face (it uses `floor` of cell
borders today). `STEP_UP` is 2.1 blocks, so slabs and stairs are walked up without a jump; fences
and walls are full-height posts and are met where they are drawn (see Scale below). The server tests no solidity (see block-state.md section
1), so no server change is needed for collision.

**Picking and placing.** `vox-core/src/ray.rs` casts through cells and stops at the first solid
one; for shapes it must then test the cell's boxes. Placing a stair, slab, door, lever and so on
chooses the variant id on the client from the way the player faces and where on the face the
ray hit; the server only checks that the id is in the palette (it already does, `Why::NoSuchBlock`)
and, for doors, nothing more: each panel cell is complete on its own (section 8).
The block wheel lists base blocks and shape families, not every variant (`vox-world/src/wheel.rs`
already pages its list).

**Far field.** A shaped block counts as its base block (full) in far tiles and in the octree. A
slab pillar looks too heavy from 100 m; nobody looks at it from there.

**Scale (decided 2026-12-02, after P6.1's review).** Blocks are a quarter of a metre and the
player steps up 0.525 m (`body::STEP_UP`, 2.1 blocks), so the reference game's one-block shapes do
not carry over by size: a one-cell fence is walked over and a two-cell door is half a metre tall.
So: **fences and walls** are a full-height post (with rails to connected neighbours) in every
cell, and a fence is built as tall as wanted by stacking cells, like any wall here; collision is
the drawn boxes (no taller collision box). **Doors and trapdoors** are thin panel cells
(3/16 thick); a door is a grid of panel cells of one base (a person-sized door is about 4 wide by
8 tall), and using any cell opens or shuts every connected panel cell of that base and orientation,
up to a cap (section 8). **Gates** are two rails, 2/16 thick, through the cell's middle. A gate
is not a connected shape yet, so a fence arm does not reach a gate's rail (P6.9 to look at). The door variants are facing x open or shut x hinge side; there is no
lower or upper half.

## 8. Working blocks and circuits (P7)

**What a player does.** A new message `ToServer::UseBlock { id, cell }` (protocol 15; shipped as protocol 17, after main's 15 and 16). The server
checks reach (as an edit does, `Why::TooFar`), that the cell holds a usable block, and rights
(decided 2026-12-02: doors, gates, trapdoors and buttons may be used by anyone who can
reach them; levers need the same build rights as an edit, since they change a circuit lastingly;
`bins/vox-server/src/works.rs`). It then acts: flips a door or gate open or shut, flips a lever,
presses a button that is up (not one already down, and not with `--circuits off`); a plate is never used by hand. The result comes back as ordinary `Edits` (the id changed) and `State` (power).
`UseBlock` is a new variant at the end of `ToServer`, after the scripts' `Use { prop }` (older messages keep their numbers; protocol 17).

**Toggles are block id swaps.** Door open, lever on, button pressed are different ids (section 7).
Because `World::set` clears a cell's states when the id changes, the solver sets `Charged` again right
after the swap in the same step (a test pins this; otherwise a powered door would close the tick
after it opened).

**Doors are panel grids.** A door is a grid of connected panel cells of one base and facing (a
person-sized door is about 4 wide by 8 tall); a client places each cell with its own edit. Using
one cell opens or shuts the connected grid: the server flood-fills from the used cell through
panel cells of the same base and facing, up to a cap of 64 cells, and swaps each cell it reaches
to its open or shut variant. If the grid is bigger than the cap, only the 64 nearest cells toggle,
ordered by distance from the used cell, then by cell order, so the result is always the same.
A panel next to a different base or facing is not part of the grid. A broken grid needs no
cleanup: each cell is a complete panel, so the sim removes nothing. The swaps are ordinary edits
under a reserved player id (`wire::CIRCUIT_PLAYER`, next to `FIRE_PLAYER`, logged as "circuit").
Block doors never touch `doors.rs`.

**The circuit.** The kinds are in `data/circuits.json` (generators, conductors, relays,
inverters, logic gates, sinks such as lamps and doors, and sources such as levers, buttons, plates,
sensors) and are pure rules in `vox-core::circuit`:

- **The solver owns every change of `Charged`.** Nothing else writes it (a reaction may read it,
  section 9). A solve works out the strength of every cell a source reaches and gives the changes
  as set (new strength) and clear (a cell that held `Charged` before and is not reached now). So
  a lever turned off clears every `Charged` it made, and a cell charged by one source stays
  charged while another reaches it.
- A source gives `Charged` its strength. A conductor passes strength minus one to its neighbours
  (the largest wins), so a wire's reach is bounded and a loop cannot run forever. The strength
  range is 1 to `CHARGE_MAX` = 15 (`vox-core::circuit`); it fits in the state's `u16`.
- **Conductors are tags the solver reads.** A block with the data tag `conducts` (metals,
  `water`) is a conductor. So is a cell with `Wet` at 4 or more (`WET_NO_CATCH`'s number in
  `sim.rs`; the same threshold, so one fact about wetness). The solver reads `Wet` through a small
  trait of its own (section 10, step P7.4).
- A relay passes its input on after a number of ticks set by which relay id it is (1, 2, 4 or 8 ticks); an inverter and
  the gates are pure functions of their inputs one tick later. Delays are what makes clocks
  possible; they count sim ticks (500 ms).
- **Order.** Each tick: fire, snow, wet (as now), then circuits, then reactions (section 9). Fixed
  order, so a replay agrees. Circuits and reactions do not wait for fire: `sim_one` runs only when
  something burns, but `circuit_one` runs when the world has a source or a charged cell, and
  `reaction_one` when the awake set is not empty. `sim_step` returns early only when fire, snow,
  wet, circuits and reactions are all off (`sim_step`'s guard names all five).
- **Deterministic.** The solve is double-buffered like fire: it reads the world as it is at the
  start of the tick and writes after, in cell order. No wall clock, no random numbers without
  `sim::roll`, no floats.
- **Caps, like fire's.** `MAX_CHARGED` = 16384 cells charged at once in a world (as `MAX_BURNING`), and at most
  `MAX_SOURCES` = 4096 sources a solve (cut in cell order); `--circuit-cap N` (1 to 16384,
  default 4096) bounds the `Charged` states set a tick, and clears are never capped, so no charge
  outlives its source; `--circuits off|on` (default on). A network that would
  exceed a cap is solved in a later tick, in a fixed rotation.
- **Responsiveness. Recommendation:** a `Use` solves the network it touches at once, inside the
  message handler (bounded by the same cap), and the sim tick only advances timed parts (relays,
  button release, plate checks). Without this a switch would answer up to 500 ms late. Whether the
  server loop in `bins/vox-server/src/world.rs` can run a solve between ticks is **to check**; if
  not, `Use` queues the solve for the next loop pass.
- **Pressure plates** are on while a player stands on them (`works::stands_on`). The server keeps
  each player's last pose (`ToServer::Pose`), and the tick reads those poses once per 500 ms tick
  (`sim::TICK_MS`), not as they move. A plate is one block across (a quarter metre, `vox_core::BLOCK_M`),
  so a player who moves more than a block between two ticks can cross it unpressed. Only players
  press plates for now; props do not.
- **Persistence.** `Charged` is derived: on open the server clears it and solves from the sources
  (a lever's `on` id, a generator, a held plate, an inverter whose input is off), so there is no
  stale power. It is also stored with the other states for chunk joins.
- **Two limits, and what happens at each.** (1) A chunk holds at most `MAX_STATES_PER_CHUNK`
  (4096) states of all kinds together (`state.rs`). A long wire, with snow and wet states in the
  same chunk, can fill it, and `kindle` then refuses. The solver treats a refused cell as not
  charged in that solve, so the refused cells stay uncharged; cells past them in another chunk can
  still charge. The server logs it once to stderr (not on every tick). (2) Timers are not saved: a relay's pending output, a
  button's release and a plate's check are in memory. On open they are not restored: every relay
  and plate is read from its inputs as if just placed, so a delay starts again, and a pressed button is
  released. A clock made of inverters starts by itself (an inverter
  with no input outputs charge). A loop with no source and no inverter in it was dead before the
  reopen and stays dead.

**On the wire.** `Kind::Charged = 6` in `vox-core::state` (new kinds go last). Its changes ride
`ToClient::State` and `ChunkState` like any state (coalesced, `STATE_PER_TICK` 2048 keys a tick,
shared with the other kinds; circuits that charge many cells will crowd it, so step P7.11
measures it). Its block id changes are ordinary `Applied` edits. `Kind::from_u8` returns `None` for
a kind the build does not know, so an older client would skip `Charged`; the protocol goes to 15
anyway because the palette, `Use` and shapes make an older client wrong in other ways.

**Drawing.** A charged block draws lit. Face bit 6 of the packed face means "charged"
(`CHARGED_BIT` in `blocks.rs`; bit 5 is the shaped flag). `with_mood` sets it from the cell's
`Charged` state (`state_mood` in `client/chunks.rs`), and the chunk remeshes when a charge turns
on or off, as for char, snow and wet (`state_marks`; a stronger charge is the same bit).
`block_vertex.wesl` folds it into the vertex colour's blue, with the sky flag. `block.wesl` then
lights a charged face: a material with a glow mask (a lamp, a lantern) adds its glow at
`CHARGED_GLOW` (3.0) where the mask is; any other material (wire, stone, a gate) is only warmed by
`CHARGED_WARM` (0.6) of its own colour, so its texture still reads. A flat warm light over every
face washed the texture out. The switch lamp has its own material, `switch_lamp_brass`: a copy of
`lamp_brass` with glow 0.0, so it is dark until it is charged. Doors and levers show their state
by their id.
Sounds: four real CC0 recordings from ESC-50, credited in `assets/sounds/README.md`: a door, gate
or trapdoor (`door_creak.wav`), a lever (`lever_click.wav`), a button pressed (`button_click.wav`),
and a pressure plate pressed (`thud.wav`, which the giant tomato also uses). `blocks.rs` sets which
one each block plays and `works_sound.rs` plays it. The official pack (`tools/assets/pack_official.sh`)
and `deploy/steam/client-assets.txt` ship all four.

## 9. Charged and reactions (P8)

**One table, data-driven.** `data/reactions.json` is read by `vox-core::reaction` (parse, check)
and run by `bins/vox-server/src/reactions.rs` (new) in `sim_run` after circuits. `vox-core` cannot
see the server's `Change` type, so `reaction.rs` defines its own row and outcome types and the
server maps an outcome to its own `Change`. A row looks like:

```json
{ "id": "water_puts_out_fire", "salt": 107, "chance": 255,
  "when":   { "state": "burning" },
  "near":   { "where": "self", "state": "wet", "min": 8 },
  "then":   [ { "clear": "burning" }, { "set_state": "char", "value": 128 } ] }
```

- `when`: the cell's predicate: a block name or a **tag**, a state kind with a minimum or
  maximum, or both. Tags are a list on each block in `data/blocks.json` (`"tags": ["burnable",
  "metal", "heat", "cold", "conducts", "liquid"]`; the first list is a starting point). A tag may
  also come from the block's data (`burn` implies `burnable`).
- `near`: where a predicate must hold, `where` being `self` (the cell itself; no `count`),
  `faces` (6), `above`, `below` or `ten` (fire's ten cells, `REACH` in `sim.rs`), and `count` the
  least number of matching neighbours (0 means any; not used with `self`).
- `then`: actions on the cell or, with `on: "near"`, on the neighbours that matched, or with `on: "below"`, on the cell below the cell (a snow block's ground; P8.6): `set_block`,
  `set_state`, `clear`, `ignite` (calls fire's `ignite`). No action sets `Charged`: reactions read
  it and never write it (section 8).
- `chance` is out of 256: the row fires when `sim::roll(seed, tick, cell, salt)`, a byte of 0 to
  255, is below it. `salt` is unique per row (the loader refuses duplicates) and lies in 100 to
  255. Salts below 100 belong to fire, snow and wet (`sim.rs` rolls with 1, 2, 3 to 12, 13 and 20
  to 25; `snow.rs` with 40 to 42; `wet.rs` with 50 and 51), and the loader refuses a row whose salt is lower than 100, because a collision would correlate
  two rolls without any error.
- **Rows are tried in file order and the first match for a cell wins in a tick.** A cell is
  decided from the world at the start of the tick and the changes are applied after, as fire
  does, so there is no direction bias.

**Starting rows** (the owner's list, thresholds from today's code):

| row | when | near | then |
| --- | --- | --- | --- |
| fire out in wet | `Burning` | `Wet` at 8 or more on the cell itself | clear `Burning`, `Char` 128; the client draws steam (new: derived on the client when a `Burning` state disappears while the cell is `Wet`; the client has no such puff today; no new message, step P8.8) |
| wet blocks fire | burnable, not burning | `Burning` neighbour and cell `Wet` at 4 or more | no ignition. (Today's `WET_NO_CATCH` and `WET_OUT` constants in `sim.rs` move into the table in P8.5 with the same numbers, behind golden tests) |
| snow melts | block `snow` | a `heat` neighbour (fire block, `Burning`, magma) | set air, set the block below `Wet` |
| ice melts | `ice` (row `ice_melts`), `dense_ice` (row `dense_ice_melts`); both tagged `cold` | a `heat` neighbour | set `water` |
| magma meets water | `magma` | `water` neighbour | set `obsidian` when the water is above, `basalt` when beside (**recommendation**; the owner said "obsidian or basalt") |
| charge ignites | `Charged` | `burnable` neighbour | `ignite` (the solver alone spreads charge: section 8) |
| dirt turns to mud | `dirt` | `Wet` at 10 (dirt's soak, 0.6 times 16) on the cell itself | set `sodden_dirt` (a hidden block, off the block wheel, that looks like `mud`; its `Wet` stays on the cell) |
| mud dries to dirt | `sodden_dirt` | `Wet` at 0 on the cell itself (`min 0, max 0`; a missing state reads as 0) | set `dirt` |

A `near` minimum of 0 is allowed so that "dry" can be written; `min` above `max` is still refused. A block
change clears the cell's states, but a reaction's change keeps its `Wet` when the new block has a soak.

**As built (P8.5, P8.9).** The fire rows are `water_puts_out_fire` (salt 107) and `wet_blocks_fire`
(salt 108). Fire owns both: `reactions.rs` skips them (`sim::owns_row`), so each change is applied
once, by fire. `Rules` reads the thresholds from their `near` `wet` minimums (`take_wet_thresholds`,
called when the world opens); with no such row the constants `WET_OUT` (8) and `WET_NO_CATCH` (4)
apply. The schema has no "prevent", so `wet_blocks_fire` is a threshold carrier: its `then` (clear
`burning`) is valid but never run, and the "no burning neighbour" part is fire's own check. The
schema also cannot test two `near` checks, so the faces-burning check stays in `sim.rs`.
The determinism test (600 ticks, one seed) passes. The restart tests pass: a save at tick 1, with
ice and snow still waiting on their 64/256 rolls, and a save at tick 300 both continue as the
straight run does. The awake set is not saved; it is rebuilt from the world when the world opens and
after a snapshot restore (`Reactions::rebuild`): every cell where some row's `when` and `near` both
hold joins it, the check a tick makes without the roll (fire's two wet rows are skipped,
`sim::owns_row`). So a dry dirt top does not wake at open. A cell whose conditions hold no longer is
dropped on its first examination, so a live run and a restarted one examine the same cells that can
change. No database format changed. **Not exact past the cap:** while
the awake set is larger than `--reaction-cap` per tick, the rotating window starts again at the
first cell after a reopen, so a change can come on a different tick, though each roll is the same.
Open reads each loaded block's id once when reactions are on (skipping empty chunks; returning at once
when no row runs) and runs a row's check only on a cell whose block a row names, or, for a row whose
`when` is a state alone, only on the cells a chunk lists states for; a state-only `when` must ask for
1 or more. A chunk whose palette (`Chunk::palette`) holds no candidate id is skipped without a cell read; a chunk that does hold one is read cell by cell. **Charged is not covered:** it is cleared on open by design (section 8), so a
charged wire pending at a restart resumes only once circuits solve it again; the restart test leaves
it out.

**Caps and cost.** Only an **awake set** is examined: a cell joins it when it or a cell one of its
checks reads changes (block or state): the six faces and the four `ten` diagonals, both ways
(`Reactions::wake`). The same idea as fire's `Fire::wake`. `--reaction-cap N` bounds the cells
examined per tick (a rotating window, as `--fire-cap`); `MAX_AWAKE` (65,536) bounds the set;
`--reactions off|on` (default on). A world with `weather: none` still runs
reactions. Reactions that make a block change are ordinary edits under a reserved player id
(`wire::REACTION_PLAYER`, logged as "reaction") and a snapshot restore undoes them like fire's.
A reaction never changes a **block** inside a claimed plot. Each `set_block` outcome (a melt, a
turn to mud, a snow melt) goes through the plot rule with no igniter, `may_burn` in
`bins/vox-server/src/world.rs`, without fire's on-switch; an `ignite` goes through the same check with
fire's on-switch. A refused change is dropped, and its cell stays awake while its condition holds
(bounded by the cap). Each action is checked on its own, so in a row with `set_block air` and
`set_state wet` below, the air can be refused while the wetness goes on. State changes (`set_state`,
`clear`) are allowed everywhere.

**Determinism test.** As in block-state.md section 6: the same seed and the same injected `Env`
sequence give identical `ChunkStates` and block bytes after 600 ticks; a restart continues
identically.

**Protocol 15.** One bump, owned by step R4.1 of the signed-pack design (`Welcome` carries the
world's packs). Step P7.1 adds `Use`, `Kind::Charged` and the new reserved player ids under 15
and does not bump again; it depends on R4.1. If a release is cut between the two, P7.1 bumps to
16 (signed-packs.md, section 6; shipped as protocol 17, after main's 15 and 16). The doc comment on `PROTOCOL` in `wire.rs` lists each version;
R4.1 writes the line for 15 and P7.1 extends it: the block catalogue (`ToServer::UseBlock`,
`Kind::Charged`, shapes in the palette). Older readers skip an unknown
kind (`Kind::from_u8`), but the protocol check refuses an older protocol anyway, so the server,
the site's wasm and the desktop client ship together, as for 0.2.

**P7 and P8 order.** The owner's list puts `Charged` in P8. Circuits need it first, so the kind
is added in P7 (step P7.1); P8 adds the reaction table and the rows that use it.

## 10. Phases

Every step is one bead. "Read" is at most eight files. "Change" lists files (new files are
marked **new**). "Depends on" names the steps that must be done first. The acceptance command
prints a pass or fail. A phase ends with a review bead (sonnet, `vox-reviewer`) that the lead
creates after its writer beads. Steps in one phase may run in parallel only when their "Change"
lists do not overlap and neither depends on the other.

Standing rules for every step:

1. In `data/blocks.json` no block is renamed or removed, and the first 25 keep their places (the
   test in `crates/vox-core/src/lib.rs`, step P4.1). Saved worlds keep their palette by name, so a
   later block may be inserted (step P4.9 tests that a saved world keeps its ids; section 1, item 5).
2. Run `cargo check --workspace` and `cargo clippy -p <crate>` (no new warnings) before reporting
   a Rust step done.
3. Prose uses plain, short sentences and says "you" to players.
4. An acceptance line holds one `cargo test` filter per command and chains commands with `&&`
   (`cargo test` takes one test name). A step whose result needs a GPU or a person's eye is marked
   **Lead-run**: the writer runs its scripted part, which must exit non-zero on failure, and
   reports the rest as "not run".

### P1: pipeline

1. **P1.1 Manifest and validator.**
   Depends on: nothing.
   Read: this document section 4; `tools/assets/build_blocks.py` lines 1-30; `.gitignore`.
   Change: **new** `tools/assets/materials.py` (load, validate, write the manifest and index; the
   fields of section 4), **new** `tools/assets/test_materials.py`, **new**
   `data/materials/sources.json` (`{"version": 1, "materials": []}`), `.gitignore` (add `/build/`
   with the leading slash, so it ignores only the repository's own `build/` and no other directory
   named `build`; check with `git ls-files | grep -c '^build/'`, which must print 0).
   Acceptance: `python3 tools/assets/test_materials.py` -> prints `OK` (tests: a good entry
   passes; a non-CC0 licence, a missing md5, a duplicate name and an unknown source each fail).
2. **P1.2 ambientCG fetcher.**
   Depends on: P1.1.
   Read: `tools/assets/materials.py`; section 2 (the API address).
   Change: **new** `tools/assets/fetch_materials.py` (ambientCG only: `--dry-run` prints the plan;
   downloads to `build/materials/originals/`; checks size and md5 when the manifest has them;
   refuses a non-CC0 licence in the API answer), `tools/assets/test_materials.py` (an offline test
   with a canned API answer).
   Acceptance: `python3 tools/assets/test_materials.py && python3
   tools/assets/fetch_materials.py --dry-run` -> `OK`, then exit 0 and a plan (an empty one for an
   empty manifest).
3. **P1.3 Poly Haven fetcher.**
   Depends on: P1.2.
   Read: `tools/assets/fetch_materials.py`; `tools/assets/materials.py`; section 2.
   Change: `tools/assets/fetch_materials.py` (add Poly Haven: the files answer, the md5 per file),
   `tools/assets/test_materials.py`.
   Acceptance: `python3 tools/assets/test_materials.py` -> `OK`.
4. **P1.4 Maps from an original.**
   Depends on: P1.1.
   Read: `tools/assets/materials.py`; `tools/assets/build_blocks.py` lines 1-30 and its noise
   helpers (its `rng` and noise functions, for the ore overlays); section 4.
   Change: **new** `tools/assets/build_materials.py` (`maps`: original to colour, normal (flip
   `dx`), height, roughness at 1024, 512, 256 and 128; a tiling report; the `own` kind for
   overlays and tints, from noise), `tools/assets/test_materials.py` (synthetic images made in the
   test: sizes, normal unit length, a flipped green channel, a tile test).
   Acceptance: `python3 tools/assets/test_materials.py` -> `OK`.
5. **P1.5 Fallback PNGs and the index.**
   Depends on: P1.4.
   Read: `tools/assets/build_materials.py`; `tools/assets/materials.py`; `data/blocks.json`
   lines 1-10; section 5 (the table's columns).
   Change: `tools/assets/build_materials.py` (`fallback`: write
   `assets/blocks/materials/<name>.*.png` at 128 px; `index`: write `data/materials.json` with
   layer, tint, bump, relief, soak, metallic, glow and the average colour in linear light, from
   `blocks.json` and the manifest; both take an output directory, so P1.9 can write elsewhere),
   `tools/assets/test_materials.py`.
   Acceptance: `python3 tools/assets/test_materials.py` -> `OK`.
6. **P1.6 Encoder spike (decision, not code). Lead-run (needs the encoder installed).**
   Depends on: P1.4.
   Read: section 4 "Packs"; `tools/assets/build_materials.py`.
   Change: **new** `docs/design/block-catalogue-spike-encoder.md` (which tool; for each of these
   a line that starts with `command: ` and one that starts with `bytes: `: the encoder's command
   line and the size it produced for one test layer at 512 in BC7, BC5, BC4, ASTC and with
   Zstandard, and for a two-layer array with all mips; and a line `bevy-reads: yes` or
   `bevy-reads: no` for whether Bevy 0.20.1 reads the array (run the P2.1 test on it)).
   Acceptance: `test "$(grep -cE '^(command|bytes): ' docs/design/block-catalogue-spike-encoder.md)" -ge 2
   && grep -qE '^bevy-reads: (yes|no)' docs/design/block-catalogue-spike-encoder.md && echo pass` ->
   `pass`. (This proves the document has the facts, not that they are right; the lead or the owner
   runs the tool. A writer without the encoder reports "not run" and the later steps wait.)
7. **P1.7 Packs.**
   Depends on: P1.5, P1.6.
   Read: `tools/assets/build_materials.py`; the spike document; section 4.
   Change: `tools/assets/build_materials.py` (`pack`: per size and format, array KTX2 per map, hash
   names, `packs.json`; the 256-layer and 25 MiB checks), `tools/assets/test_materials.py` (the
   checks fail on 257 layers; hash names are stable across two runs).
   Acceptance: `python3 tools/assets/test_materials.py` -> `OK`.
8. **P1.8 Licence ledger and check command.**
   Depends on: P1.1.
   Read: `tools/assets/materials.py`; `data/materials/sources.json`.
   Change: `tools/assets/build_materials.py` (`check`: manifest valid, every file present or
   fetchable, every md5, every licence CC0; `credits`: write `assets/blocks/materials/CREDITS.md`
   from the manifest: name, source, asset id, licence, link), `tools/assets/test_materials.py`.
   Acceptance: `python3 tools/assets/build_materials.py check` -> exit 0 on the empty manifest and
   `OK`.
9. **P1.9 Fixture set for the engine's tests.**
   Depends on: P1.5, P1.7.
   Read: `tools/assets/build_materials.py`; `tools/assets/materials.py`; section 5 (the table's
   columns).
   Change: `tools/assets/build_materials.py` (`fixture`: three materials made from noise by the
   `own` kind, `fix_stone`, `fix_wood` and `fix_glow` (the last has a glow mask above 0), and run through
   `maps`, `fallback`, `index` and `pack` into `crates/vox-world/testdata/materials/`: their 128 px
   PNGs, a `materials.json` of three rows, and the `raw` 128 packs with their `packs.json`), the
   generated files under `crates/vox-world/testdata/materials/`, `tools/assets/test_materials.py`
   (the fixture build is stable across two runs and the index has three rows).
   Acceptance: `python3 tools/assets/test_materials.py && test -s
   crates/vox-world/testdata/materials/materials.json` -> `OK`, exit 0. The engine steps of P2
   test against this set, not against `data/materials.json`, which changes with every material added.
10. **P1.10 Data map packing.**
   Depends on: P1.9.
   Read: `tools/assets/build_materials.py`; `tools/assets/test_materials.py`; section 4 "Packs";
   the spike document, "Notes for P2".
   Change: `tools/assets/build_materials.py` and `tools/assets/test_materials.py` (`pack` writes
   three arrays, `colour`, `normal` and `data`, in place of one per map; `data` carries height in
   R, roughness in G and the glow mask in B, with the mask 0 for a material that does not glow;
   the P1.9 fixture is regenerated, and a test checks the three pack names and the data channels
   of `fix_glow` and `fix_stone`).
   Acceptance: `python3 tools/assets/test_materials.py` -> `OK`.

### P2: engine

All of P2 tests against the fixture set of P1.9. Nothing in P2 needs the real photos.

1. **P2.1 Spike: arrays in Bevy.**
   Depends on: P1.6 (its encoder makes the test file; if P1.6 is "not run", this step waits).
   Read: `crates/vox-world/src/blocks.rs` lines 1060-1135; `crates/vox-world/Cargo.toml`; section 5;
   the spike document.
   Change: **new** `crates/vox-world/src/materials.rs` (`//!` doc; only a test and a function that
   decodes a KTX2 array with `Image::from_buffer`), `crates/vox-world/src/lib.rs` (one `mod`
   line), **new** `crates/vox-world/testdata/array2.ktx2` (a two-layer 8 x 8 array with 4 mips,
   made with the command line in the spike document), `docs/design/block-catalogue.md` (settle the
   two "to check" items on `dimension = "2d_array"` and the texture-count limit, in section 5).
   Acceptance: `cargo test -p vox-world materials:: && cargo check -p vox-client --target
   wasm32-unknown-unknown --lib` -> the test asserts 2 layers and 4 mips and passes, then the check
   finishes (the wasm32 target installed: to check).
2. **P2.2 Material index in Rust.**
   Depends on: P1.9, P2.1.
   Read: `crates/vox-world/testdata/materials/materials.json` (P1.9);
   `crates/vox-world/src/blocks.rs` lines 39-135 (`BlockDef`, `Palette`); section 5.
   Change: `crates/vox-world/src/materials.rs` (`MaterialIndex`: parse, `slot(name)`, rows; tested on
   the fixture), `crates/vox-world/src/blocks.rs` (`BlockDef` gets an optional `material`, `tint`
   and `tags`, all `#[serde(default)]`; the old `top`, `side`, `bottom` still read).
   Acceptance: `cargo test -p vox-world materials:: && cargo test -p vox-world blocks::` -> ok.
3. **P2.3 Format and size choice.**
   Depends on: P2.1.
   Read: `crates/vox-world/src/materials.rs`; `crates/vox-world/src/detail.rs` (profiles, `Detail`,
   `OVERRIDE_KEYS`, `with_overrides`); section 5.
   Change: `crates/vox-world/src/materials.rs` (`pick_format(CompressedImageFormats)`,
   `pack_names(size, format)`), `crates/vox-world/src/detail.rs` (`texture_px`, key `tex`, per
   profile as in section 2; clamp to 128, 256, 512 or 1024).
   Acceptance: `cargo test -p vox-world detail:: && cargo test -p vox-world materials::` -> ok
   (tests: BC, then ASTC, then ETC2, then raw; each profile's default; an override clamps).
4. **P2.4 Array bindings in `BlockExt`.**
   Depends on: P2.2, P1.10.
   Read: `crates/vox-world/src/blocks.rs` lines 135-360 and 1019-1215; section 5.
   Change: `crates/vox-world/src/blocks.rs` (`BlockExt` gets the three arrays and the table texture
   from binding 108, and loses its height texture at 102 and 103; `setup` builds the three arrays
   and the table texture on the CPU from the 128 px fallback PNGs the index lists (the fixture in
   tests), the `data` array laid out as P1.10 writes it; the old atlas is still built, kept until
   P4.7).
   Acceptance: `cargo check -p vox-world && cargo test -p vox-world blocks::` -> ok (a new test:
   from the fixture, the arrays have three layers and the table has three columns).
5. **P2.5 Packs from `files`.**
   Depends on: P2.3, P2.4, P1.10.
   Read: `crates/vox-world/src/materials.rs`; `crates/vox-world/src/files.rs`;
   `crates/vox-world/testdata/materials/` (P1.9); section 5.
   Change: `crates/vox-world/src/materials.rs` (`load_pack`: bytes read through `files::read` to
   the three array images, named by `pack_names` (colour read as sRGB, normal and data as linear); when a pack is missing or does not decode, the
   fallback of P2.4 stays and `crate::note!` says why).
   Acceptance: `cargo test -p vox-world materials::` -> ok (the fixture's `raw` 128 packs load; a
   corrupt one leaves the fallback).
6. **P2.6 Vertex: slot.**
   Depends on: P2.2.
   Read: `crates/vox-world/src/blocks.rs` lines 440-575 and 887-960 (`MeshData`, `Tiles`,
   `MeshTables`); `assets/shaders/block_vertex.wesl`.
   Change: `crates/vox-world/src/blocks.rs` (`Tiles` holds a slot per face; `MeshData::tile` carries
   the slot; the merge key is slot, light, mood), `assets/shaders/block_vertex.wesl` (passes the
   slot in `uv_b`).
   Acceptance: `cargo test -p vox-world blocks::` -> ok (the reference-mesher tests that compare
   faces still pass, with the slot in place of the rectangle; if one compares rectangles, the step
   updates it).
7. **P2.7 Shader: arrays and world UVs.**
   Depends on: P2.4, P2.6.
   Read: `assets/shaders/block.wesl` (whole, in pieces); `assets/shaders/block_vertex.wesl`;
   `crates/vox-world/src/blocks.rs` lines 1130-1215.
   Change: `assets/shaders/block.wesl` (UV from chunk-local position, 1 m a texture; colour,
   normal, height, roughness and glow read from the arrays in place of the atlas and the
   `pbr_bindings` reads; the per-slot numbers keep their old constants until P2.8),
   `crates/vox-world/src/blocks.rs` (the parameters).
   Acceptance: `cargo check -p vox-world && cargo test -p vox-world blocks::` -> ok. **Lead-run:**
   a shader is compiled only when the client runs on a GPU, so its first real check is
   `tools/dev/state_shots.sh` in P4.6 (the script exits non-zero when the client fails to start,
   and prints the client's last lines). A shader fault found there goes back as a fix bead.
8. **P2.8 Shader: the table and parallax.**
   Depends on: P2.7.
   Read: `assets/shaders/block.wesl`; `docs/design/ground-relief.md` (the relief part only);
   `crates/vox-world/src/blocks.rs` (the table texture from P2.4).
   Change: `assets/shaders/block.wesl` (tint, bump depth, relief, soak, metallic and glow from the
   table texture by slot; the parallax march wraps and its depth is re-scaled by four),
   `crates/vox-world/src/blocks.rs` (the table's row layout, as a function with a test).
   Acceptance: `cargo check -p vox-world && cargo test -p vox-world blocks::` -> ok (a test of the
   row layout). **Lead-run:** as P2.7, the look is judged in P4.6.
9. **P2.9 Memory and swap.**
   Depends on: P2.5.
   Read: `crates/vox-world/src/materials.rs`; `crates/vox-world/src/detail.rs`;
   `crates/vox-world/src/blocks.rs` lines 1019-1100.
   Change: `crates/vox-world/src/materials.rs` (a system that, when a larger pack arrives, builds
   the new arrays, swaps the handles in `BlockMaterial` and drops the old; one size in memory),
   `crates/vox-world/src/blocks.rs` (hook).
   Acceptance: `cargo test -p vox-world materials::` -> ok (a test of the swap's state machine
   with fake packs, no GPU).

P2.7 to P4.6 change what the client draws and the old atlas is no longer read by the shader after
P2.7, so the client does not look right between P2.6 and P4.6. Land P2.7 to P4.7 on one branch and
merge it when P4.6 has been looked at.

### P3: the block texture pack

P3 builds the texture pack on the pack system of [signed-packs.md](signed-packs.md). Its
steps depend on that document's R steps (R1 and R2 for the pack code and the tool, R4 for the
client's fetch). The buckets and the Worker route that the old P3 held are steps R7.1 and R7.2
there, and the upload script is `vox-pack upload --dry-run` (R2.3).

1. **P3.1 Lay out the texture pack.**
   Depends on: P1.7, R2.1.
   Read: section 6; `tools/assets/build_materials.py` (the `pack` command's output names);
   `crates/vox-world/testdata/materials/` if P1.9 has landed; signed-packs.md, sections 2 and 8.
   Change: **new** `tools/assets/pack_materials.sh` (`--fixture` uses the P1.9 fixture; otherwise
   `build/materials/`. It copies the array files to `textures/<map>.<px>.<format>.ktx2` in
   `build/packs/vox-textures/`, adds `materials.json` and the credits file, then runs `vox-pack
   build` with the name `vox-textures` (it writes the unsigned `build/packs/vox-textures.manifest`)
   and `verify --unsigned` with the folder. It never signs: the owner does. A `textures/` file
   gets kind `texture`, its `px` and the tag `ktx2-<format>`: signed-packs.md, section 8).
   Acceptance: `bash -n tools/assets/pack_materials.sh && bash tools/assets/pack_materials.sh
   --fixture && cargo run -q -p vox-pack -- list --unsigned build/packs/vox-textures.manifest` ->
   exit 0 and a list with the fixture's `texture` entries and a `materials` entry.
2. **P3.2 Fetch the entries for this device, then swap.**
   Depends on: P2.5, P2.9, R4.5, P3.1.
   Read: `bins/vox-client/src/lib.rs` lines 770-830; `crates/vox-world/src/signed_packs.rs` (R4.3 and
   R4.4); `crates/vox-world/src/materials.rs`; `crates/vox-world/src/detail.rs`; section 6.
   Change: `crates/vox-world/src/materials.rs` (once the world's `Welcome` lists `vox-textures`,
   ask `packs::select` for the entries of the chosen `px` and format, and the `materials` entry;
   `load_pack` reads them from the pack's directory; a failure keeps the fallback and says so with
   `crate::note!`), `bins/vox-client/src/lib.rs` (the hook, after the world starts).
   Acceptance: `cargo test -p vox-world materials:: && cargo check -p vox-client --target
   wasm32-unknown-unknown --lib` -> ok, then finishes (a test with a fake fetcher: the right
   entries are asked for and a corrupt file leaves the fallback).
3. **P3.3 Fallback in the page and the stage list.**
   Depends on: P1.5.
   Read: `deploy/steam/client-assets.txt`; `tools/dev/build_web.sh`; `apps/site/README.md`;
   section 6.
   Change: `deploy/steam/client-assets.txt` (add `assets/blocks/materials/`, with a comment
   saying where it is read; the pack's own files are step R8.1), `tools/dev/build_web.sh` (copy
   the fallback PNGs the way it copies the tiles today; to check how).
   Acceptance: `grep -n "assets/blocks/materials" deploy/steam/client-assets.txt` -> a line;
   `bash -n tools/dev/build_web.sh` -> exit 0.

### P4: retexture the 25

1. **P4.1 Guard: ids are append-only.**
   Depends on: nothing.
   Read: `data/blocks.json`; `crates/vox-core/src/lib.rs` (`palette_names`); this document
   section 3.1.
   Change: `crates/vox-core/src/lib.rs` (a test: the first 25 names are exactly the list in
   section 3.1, in order, and names are unique).
   Acceptance: `cargo test -p vox-core palette` -> ok.
2. **P4.2 Choose and record sources: natural and stone (grass, dirt, sand, gravel, snow, stone,
   cobblestone, bricks, obsidian, basalt, ash).**
   Depends on: P1.3, P1.8, P4.1.
   Read: `data/materials/sources.json`; `tools/assets/fetch_materials.py`; section 3.1.
   Change: `data/materials/sources.json` (entries; every id looked up through the API, licence
   CC0, md5 recorded), `data/blocks.json` (each block's `material`, `top`, `side` and `bottom`
   point at material names; nothing else changes).
   Acceptance: `python3 tools/assets/build_materials.py check` -> `OK`.
3. **P4.3 Choose and record sources: wood and green (planks, log, leaves).** As P4.2 for those
   three. Depends on: P4.2. Acceptance as P4.2.
4. **P4.4 Choose and record sources: built (concrete, metal, tile, lamp, pearl, lumen, crystal,
   magma).** As P4.2; lamp, magma, crystal and lumen also get a glow mask in the `data` map in the pipeline.
   Depends on: P4.2. Acceptance as P4.2.
5. **P4.5 Special blocks.** Glass, water and fire keep procedural art through `"source": "own"`
   entries made by `build_materials.py`; their `blocks.json` entries point to them.
   Depends on: P4.2.
   Read: `tools/assets/build_blocks.py` (glass, water, fire tiles); `tools/assets/build_materials.py`.
   Change: `tools/assets/build_materials.py` (own kinds for glass, water, fire),
   `data/materials/sources.json`, `data/blocks.json`.
   Acceptance: `python3 tools/assets/build_materials.py check` -> `OK`.
6. **P4.6 Build and look. Lead-run (the look).**
   Depends on: P4.2 to P4.5, P2.7, P2.8.
   Read: `tools/assets/build_materials.py`; `tools/dev/state_shots.sh`.
   Change: `assets/blocks/materials/*` (generated by the tool: the 128 px fallback and
   `CREDITS.md`), `data/materials.json` (generated).
   Acceptance: `python3 tools/assets/build_materials.py fallback && python3
   tools/assets/build_materials.py index && cargo test -p vox-world` -> ok. The lead then runs
   `tools/dev/state_shots.sh` (it exits non-zero when the client fails) and looks at the pictures
   in `/tmp/shots/`: this is the first look at the shader of P2.7 and P2.8, so the depth of the
   parallax and the tint are judged here.
7. **P4.7 Retire the atlas path; water and far colours.**
   Depends on: P4.6.
   Read: `crates/vox-world/src/blocks.rs` (`build_atlas`, `block_colours`, `setup`, the water
   material); `crates/vox-world/src/materials.rs`; `data/materials.json`.
   Change: `crates/vox-world/src/blocks.rs` (remove `build_atlas` use in `setup`; the water has its
   own base texture; `block_colours` reads the index's average colour from `data/materials.json`),
   tests that used the atlas.
   Acceptance: `cargo test --workspace` -> ok.
8. **P4.8 Retire the old tiles.**
   Depends on: P4.7.
   Read: `deploy/steam/client-assets.txt`; `bins/vox-client/src/lib.rs` lines 805-820;
   `crates/vox-world/src/blocks.rs` (`load_tile` users).
   Change: `bins/vox-client/src/lib.rs` (stop fetching tile PNGs), `deploy/steam/client-assets.txt`
   (drop `assets/blocks/tiles/` once nothing reads it), `crates/vox-world/src/blocks.rs` (remove
   the old tile loader and its tests, or keep them for the editor if a user of `load_tile`
   remains: to check with `grep -rn load_tile`).
   Acceptance: `cargo test --workspace && cargo check -p vox-client --target
   wasm32-unknown-unknown --lib` -> ok, then finishes.
9. **P4.9 A saved world keeps its ids.**
   Depends on: nothing (it can run first).
   Read: `bins/vox-server/src/world.rs` lines 71-135 (`open`: the stored `palette`) and the test
   helpers `open` near line 3790; `crates/vox-world/src/client/mod.rs` lines 1300-1335 (the
   `remap`).
   Change: `bins/vox-server/src/world.rs` (a test `palette_keeps_stored_order`: open a world with
   the palette `stone, dirt`, set a cell to `stone`, close it; open it again with `dirt, stone,
   glass`; the world's palette is `stone, dirt, glass` and the cell still reads as `stone`),
   `crates/vox-world/src/client/mod.rs` (the three `remap` lines become `fn remap_palette(local:
   &Palette, names: &[String]) -> Vec<u16>` so a test can call it; a test `remap_palette_by_name`:
   a Welcome palette in another order maps each name to the local id, and an unknown name to
   `stone`).
   Acceptance: `cargo test -p vox-server palette_keeps_stored_order && cargo test -p vox-world
   remap_palette_by_name` -> ok.

**As built (P4, 2026-12-02).** Decisions made while retexturing, judged on the GPU by the lead:

- **Sources.** 23 ambientCG CC0 materials at 4K PNG (8K exists and is not needed: the largest
  output is 1024 px a metre), fetched by `fetch_materials.py` with md5s recorded; 26 materials in
  all (`data/materials/sources.json`, credits in `assets/blocks/materials/CREDITS.md`).
- **Faces name materials.** `top`, `side`, `bottom` and `side_covered` may name a material (grass:
  a grass top, dirt sides); the mesher takes a face's own material slot before the block's
  `material`. A block's own `material` decides its index row; a face-only user (such as `log_cut`)
  takes the first naming block's values.
- **Glass, water and fire** are `own` materials made from `build_blocks.py`'s art (kinds `glass`,
  `water`, `fire`; seeds 141, 191, 261). Their faces keep the legacy tile names, because the
  standard-material path (glass blending, water, flames) still reads the atlas; their `material`
  names the own material (far colours, the index). `check()` skips face checks for glass, liquid
  and flame blocks. The atlas holds only these legacy tiles now.
- **Glow masks.** A manifest `glow_mask` (`full` or `bright`) makes `glow.png` where a source has
  no emission map: lamp and lumen `full`, crystal `bright` (the 70th to 90th percentile of
  luminance ramps up); magma uses its own emission map. Colour layers are encoded RGBA (glass
  keeps its alpha; water's is dropped).
- **Roughness.** A manifest `roughness_mean` rescales a photo's roughness map to the block's
  authored roughness (detail kept): Grass004's own map averaged 0.26 against an authored 0.92.
- **Normals.** Photo normal maps are much steeper than the old height-derived ones; at full
  strength grass and gravel sparkled in the sun. `block.wesl` scales the slope by the material's
  bump (bump / 1.5, as the parallax depth is) and by `NORMAL_STRENGTH` = 0.5.

### P5: the full cubes

One step per group. Each step: add the sources (lookup through the API, CC0 checked), append the
blocks to `data/blocks.json` with `material`, `roughness`, `bump`, `relief`, `soak`, `burn`
(copy the numbers of the nearest existing block and say so), and `tags`; run the tests.
Read: `data/blocks.json`; `data/materials/sources.json`; this document's table for the group;
`tools/assets/build_materials.py`. Change: `data/materials/sources.json`, `data/blocks.json`.
Depends on: P4.6 (and P5.6 for P5.7 and P5.8).
Acceptance for all: `python3 tools/assets/build_materials.py check && cargo test -p vox-core
palette && cargo test -p vox-server sim::` -> ok (`sim::` catches a `burn` entry that no longer
reads).

1. **P5.1 Natural (3.2).**
2. **P5.2 Stone family (3.3).**
3. **P5.3 Woods (3.4), the first three species.** (`birch`, `spruce`, `acacia`.)
4. **P5.4 Woods, the other two species.** (`cherry`, `walnut`.)
5. **P5.5 Ores and mineral blocks (3.5),** including the overlay materials (`own`).
6. **P5.6 Tint support in the pipeline and the table.** Read: `tools/assets/build_materials.py`;
   `data/materials.json`; `crates/vox-world/src/materials.rs`; `assets/shaders/block.wesl`.
   Change: `tools/assets/build_materials.py` (a `tint` field written to the index),
   `crates/vox-world/src/materials.rs` (reads it), `assets/shaders/block.wesl` (multiplies colour
   by the slot's tint, if P2.8 has not already). Acceptance: `cargo test -p vox-world
   materials::` -> ok.
7. **P5.7 Colour sets (3.6):** `cloth_*`, `stucco_*`, `clay_*`, `plain_clay` (needs P5.6).
8. **P5.8 Tinted glass and ice (3.7, 3.2).** Glass colours use `tint` over the glass alpha material.
9. **P5.9 The wheel and palette size.** Read: `crates/vox-world/src/wheel.rs` (`block_wheel`,
   `pages`); `crates/vox-core/src/lib.rs` (`palette_names`); `crates/vox-core/src/wire.rs`
   (`Welcome`); `data/blocks.json`. Change: `crates/vox-world/src/wheel.rs` (group by a block's
   `group` field, `#[serde(default)]`, so a page is one group), `data/blocks.json` (a `group`
   per new block), `crates/vox-core/src/wire.rs` (a test that a `Welcome` with the full palette is
   under `MAX_MESSAGE`). Acceptance: `cargo test -p vox-core wire:: && cargo test -p vox-world
   wheel::` -> ok.

### P6: shapes

1. **P6.1 The shape table.**
   Depends on: nothing.
   Read: section 7; `crates/vox-core/src/body.rs` lines 1-60; `crates/vox-core/src/lib.rs`
   (module list).
   Change: **new** `crates/vox-core/src/shape.rs` (`//!` doc; `Box16`, `Shape` with boxes and
   six covered bits; the built-in full cube; no data yet), `crates/vox-core/src/lib.rs`
   (`pub mod shape`).
   Acceptance: `cargo test -p vox-core shape::` -> ok (a full cube covers all six sides; a bottom
   slab covers only the bottom).
2. **P6.2 Families and palette expansion.**
   Depends on: P6.1.
   Read: `crates/vox-core/src/lib.rs` (`palette_names`); `bins/vox-server/src/sim.rs` lines
   120-215 (`Rules::from_palette`); `data/blocks.json` lines 1-10; section 7.
   Change: **new** `data/shapes.json` (slab, stairs first), `crates/vox-core/src/shape.rs`
   (parse; `expand(base_names, families) -> names`; the order of section 7; the base of a name),
   `crates/vox-core/src/lib.rs` (`palette_names` returns the expansion), `bins/vox-server/src/sim.rs`
   (`Rules::from_palette` looks up a variant's base for `burn`, `soak`, `snow_hold`).
   Acceptance: `cargo test -p vox-core shape:: && cargo test -p vox-server sim::` -> ok (a stair
   of planks burns as planks does; the expansion starts with the base names unchanged, has no
   duplicate, and is the same on two calls; a world saved with the old palette and opened with the
   expanded one keeps every old id, which P4.9 already pins by name).
3. **P6.3 Mesher: boxes.**
   Depends on: P6.1, P2.6.
   Read: `crates/vox-world/src/blocks.rs` lines 575-880 (the mesher) and 887-960; `crates/vox-core/src/shape.rs`;
   `assets/shaders/block_vertex.wesl`.
   Change: `crates/vox-world/src/blocks.rs` (`MeshTables` holds the shape per id; a shaped block
   emits faces from its boxes; culls by covered bits; does not merge), `assets/shaders/block_vertex.wesl`
   (positions, and the unit of a shaped face's place: sixteenths when bit 5 of the face word is
   set; nothing else).
   Acceptance: `cargo test -p vox-world blocks::` -> ok (new tests: a cube above a bottom slab
   keeps its bottom face, and the slab keeps its top face; two slabs side by side do not merge; a
   full cube's output is byte for byte what it was).
4. **P6.4 Collision.**
   Depends on: P6.1.
   Read: `crates/vox-core/src/body.rs` (whole, in pieces); `crates/vox-core/src/shape.rs`;
   `crates/vox-world/src/client/controls.rs` (the `travel` call: to check the path; `grep -rn
   "\.travel(" crates bins`).
   Change: `crates/vox-core/src/body.rs` (`travel_shaped`; `blocked` and `slide` against boxes;
   `travel` becomes the wrapper), `crates/vox-world/src/client/controls.rs` (use it).
   Acceptance: `cargo test -p vox-core body::` -> ok (new tests: a player walks onto a bottom slab
   without a jump; a top slab blocks the head; a stack of fence cells taller than the step-up (three cells) stops a walk; the
   existing tests are unchanged).
5. **P6.5 Picking and placing.**
   Depends on: P6.2, P6.1.
   Read: `crates/vox-core/src/ray.rs`; `crates/vox-core/src/shape.rs`;
   `crates/vox-world/src/client/controls.rs` (`placed_block` at line 537 and its caller near line
   510: the place click); `crates/vox-world/src/client/mod.rs` lines 1265-1285 (`edit`);
   `crates/vox-world/src/wheel.rs` lines 254-360.
   Change: `crates/vox-core/src/ray.rs` (hit test against boxes), `crates/vox-core/src/shape.rs`
   (`choose_variant(base, facing, hit_point) -> name`, pure), `crates/vox-world/src/client/controls.rs`
   (the place click calls `choose_variant` and looks the name up), `crates/vox-world/src/wheel.rs`
   (families as entries).
   Acceptance: `cargo test -p vox-core ray:: && cargo test -p vox-core shape:: && cargo test -p
   vox-world wheel::` -> ok.
6. **P6.6 Connections: fence, wall, pane, stair corners.**
   Depends on: P6.2, P6.3, P6.4.
   Read: `crates/vox-core/src/shape.rs`; `data/shapes.json`; `crates/vox-world/src/blocks.rs`
   (the mesher's neighbour reads); `crates/vox-core/src/body.rs`.
   Change: `crates/vox-core/src/shape.rs` (`connect(family, neighbours) -> boxes`),
   `data/shapes.json` (fence, wall, pane, carpet), `crates/vox-world/src/blocks.rs` (calls it),
   `crates/vox-core/src/body.rs` (calls it).
   Acceptance: `cargo test -p vox-core shape::` -> ok (a fence between two fences has two rails; a
   stair with a stair beside it turns the corner).
7. **P6.7 Shape data for the catalogue.**
   Depends on: P6.6, P5.9.
   Read: `data/shapes.json`; `data/blocks.json`; section 3.8.
   Change: `data/shapes.json` (which base blocks take which families), nothing else.
   Acceptance: `cargo test -p vox-core shape::` -> ok (a test that every family base exists and the
   expanded list has no duplicate and fits a `u16`).
8. **P6.8 Far field and the sim.**
   Depends on: P6.2.
   Read: `crates/vox-world/src/blocks.rs` (`block_colours`); `bins/vox-server/src/far.rs` (how a
   tile gets its block ids); `crates/vox-core/src/shape.rs`.
   Change: `bins/vox-server/src/far.rs`, `crates/vox-world/src/blocks.rs` (a variant counts as its base).
   Acceptance: `cargo test -p vox-server far:: && cargo test -p vox-world blocks::` -> ok.
9. **P6.9 Look. Lead-run (needs a GPU).**
   Depends on: P6.3, P6.6.
   Read: `tools/dev/state_shots.sh`; `crates/vox-world/src/blocks.rs` (shading).
   Change: `crates/vox-world/src/blocks.rs` (shading of shaped faces, if the screenshots show a
   problem), **new** a scene in `tools/dev/state_shots.sh` (stairs, slabs, a fence, a pane).
   Acceptance: `bash -n tools/dev/state_shots.sh` -> exit 0 (the writer's part). The lead runs
   `tools/dev/state_shots.sh` (exits non-zero when the client fails or the scene's blocks are not
   found) and looks at the pictures.

### P7: working blocks and circuits

P7's base blocks (doors, levers, buttons, plates, lamps, circuit parts) are appended after the
shape variants exist. That is safe because saved worlds keep their ids by name (section 1,
item 5; P4.9).

1. **P7.1 `Use`, `Charged`, reserved players (under protocol 15; shipped as protocol 17, after main's 15 and 16).**
   Depends on: R4.1 (which owns the bump to 15) and P5.9 (all three change
   `crates/vox-core/src/wire.rs`; never run them at once).
   Read: `crates/vox-core/src/wire.rs` lines 30-60, 134-200, and its tests that pin message
   numbers; `crates/vox-core/src/state.rs` lines 1-50; sections 8 and 9.
   Change: `crates/vox-core/src/wire.rs` (under `PROTOCOL` 15, which R4.1 set: extend its doc
   line and do not bump; `ToServer::UseBlock { id, cell }` last; `CIRCUIT_PLAYER` and `REACTION_PLAYER` next to `FIRE_PLAYER`; tests that pin the new
   message's number and round trip), `crates/vox-core/src/state.rs` (`Kind::Charged = 6`,
   `from_u8`; a doc line).
   Acceptance: `cargo test -p vox-core` -> ok (`from_u8(6)` is `Charged`, and `from_u8(7)` still
   returns `None`).
2. **P7.2 The server handles `Use`.**
   Depends on: P7.1.
   Read: `bins/vox-server/src/world.rs` lines 3023-3140 (the `Edit` case); `crates/vox-core/src/world.rs`
   lines 320-345 (`Why`); `crates/vox-core/src/entitle.rs` (to check what rights exist);
   `bins/vox-server/src/doors.rs` lines 1-15 (so it is not reused).
   Change: **new** `bins/vox-server/src/works.rs` (`//!` doc; reach and plot checks, the toggle
   table from `data/works.json`), **new** `data/works.json` (toggle pairs by name; empty at first),
   `bins/vox-server/src/world.rs` (the `Use` case), `bins/vox-server/src/lib.rs` (`mod works`).
   Acceptance: `cargo test -p vox-server works::` -> ok (too far is refused; a toggle sends one
   `Edits`; an unknown block does nothing).
3. **P7.3 Client: use.**
   Depends on: P7.1.
   Read: `crates/vox-world/src/input/mod.rs` lines 30-60 (`Action`: the `Place` action is
   documented as "place the block in your hand, or use what you aim at");
   `crates/vox-world/src/client/controls.rs` (the place click, near line 510);
   `crates/vox-world/src/client/mod.rs` lines 1265-1285 (`edit`: the model for a send with a reach
   check); `docs/design/controls-and-hud.md` (the use action).
   Change: `crates/vox-world/src/client/mod.rs` (`use_block(cell)`: the reach check of `edit`, then
   `ToServer::UseBlock`), `crates/vox-world/src/client/controls.rs` (a place click on a block that
   `data/works.json` lists as usable calls `use_block` instead of `edit`; the usable names are in
   the palette's data, not hard-coded). It adds no key: `Place` already means "use what you aim at".
   A separate key would be the lead's decision.
   Acceptance: `cargo test -p vox-world use_block` -> ok (tests named `use_block_*`: too far sends
   nothing; in reach sends one `Use`).
4. **P7.4 Circuit rules.**
   Depends on: P6.1 (not P6.2), P7.1.
   Read: section 8; `crates/vox-core/src/state.rs`; `crates/vox-core/src/world.rs` lines 355-420;
   `bins/vox-server/src/sim.rs` lines 1-70.
   Change: **new** `crates/vox-core/src/circuit.rs` (`//!` doc; the kinds; a trait `Grid` with
   `block(cell)`, `wet(cell)` and `charged(cell)`, which the server implements over the world and
   its states; its own `Rules` type, read from `data/circuits.json` and block names, and its own
   `Change` (`Charge { cell, strength }` and `Clear { cell }`), because `vox-core` cannot use the
   server's `Rules` and `Change` in `sim.rs`, and the server maps these;
   `solve(&dyn Grid, &Rules, tick) -> Vec<Change>`; `CHARGE_MAX` and `MAX_CHARGED` chosen and
   documented there), **new** `data/circuits.json`, `crates/vox-core/src/lib.rs`.
   Acceptance: `cargo test -p vox-core circuit::` -> ok (a wire of length n loses one strength per
   block; a loop settles; a relay delays by its set number of ticks; the same input gives the same
   output twice; **a lever turned off clears every `Charged` it made, including through three
   `Wet` cells**; a cell reached by two sources stays charged when one goes off).
5. **P7.5 Circuit in the tick.**
   Depends on: P7.2, P7.4.
   Read: `bins/vox-server/src/world.rs` lines 1185-1260 (`sim_step`, `sim_run`) and the config
   struct (`grep -n "fire_cap" bins/vox-server/src/*.rs`); `bins/vox-server/src/flags.rs`
   lines 1-120; `crates/vox-core/src/circuit.rs`.
   Change: `bins/vox-server/src/world.rs` (`circuit_one(tick)` after wet; it runs when the world
   has a source or a charged cell, not only when something burns; it maps the solver's changes to
   states and, for a sink such as a door, an edit under `CIRCUIT_PLAYER`; sets `Charged` again
   after a swap; `sim_step`'s early-return guard becomes `!fire && !snow && !wet && !circuits &&
   !reactions` once P8.4 adds the last, so for now it adds `!circuits`), `bins/vox-server/src/flags.rs`
   (`--circuits`, `--circuit-cap`), `bins/vox-server/src/works.rs`.
   Acceptance: `cargo test -p vox-server circuit` -> ok (a lever, three wires and a lamp: the lamp
   is charged after one solve; a door opens when charged and stays open; with fire, snow and wet
   all off the circuit still runs; **a lever turned off clears every `Charged` it made, through
   wet cells too**; 600 ticks with the same seed give identical `ChunkStates` bytes).
6. **P7.6 Doors are panel grids.**
   Depends on: P7.5, P6.7.
   Read: `data/works.json`; `bins/vox-server/src/works.rs`; section 8 "Doors".
   Change: `bins/vox-server/src/works.rs` (using a panel toggles its connected grid of one base and facing, up to 64 cells),
   `data/works.json`, `data/shapes.json` (door, trapdoor, gate), `data/blocks.json` (door bases per
   wood and one metal; appended).
   Acceptance: `cargo test -p vox-server works::` -> ok (a 4x8 door opens as one; a grid bigger
   than 64 cells opens only the 64 nearest, ordered by distance then cell order, the same every
   time; a panel next to a different base or facing is not included).
7. **P7.7 Levers, buttons, plates, lamps.**
   Depends on: P7.5, P4.6.
   Read: `data/works.json`; `data/circuits.json`; `data/blocks.json` lines 1-10; section 3.9.
   Change: `data/blocks.json`, `data/works.json`, `data/circuits.json`, `data/materials/sources.json`
   (the sources for the new blocks, CC0 checked).
   Acceptance: `python3 tools/assets/build_materials.py check && cargo test -p vox-server works::
   && cargo test -p vox-server circuit` -> ok.
8. **P7.8 Relay, inverter, gates, sensor.**
   Depends on: P7.4, P7.7.
   Read: `crates/vox-core/src/circuit.rs`; `data/circuits.json`; section 3.10.
   Change: `crates/vox-core/src/circuit.rs`, `data/circuits.json`, `data/blocks.json`,
   `data/shapes.json`.
   Acceptance: `cargo test -p vox-core circuit::` -> ok (an inverter on a clock gives an
   alternating output; an and gate needs both).
9. **P7.9 Drawing the charge.**
   Depends on: P7.1, P2.7.
   Read: `crates/vox-world/src/blocks.rs` (`with_mood`, `pack_face`); `assets/shaders/block_vertex.wesl`;
   `assets/shaders/block.wesl` (the mood part); `crates/vox-world/src/client/chunks.rs` (`state_marks`,
   line 261); `crates/vox-world/src/client/receive.rs` (state application, near line 94, where
   `Char`, `Snow` and `Wet` set a remesh).
   Change: `crates/vox-world/src/blocks.rs` (a charged bit in the mood, in a free face bit),
   `assets/shaders/block_vertex.wesl`, `assets/shaders/block.wesl` (adds glow when charged),
   `crates/vox-world/src/client/chunks.rs` and `crates/vox-world/src/client/receive.rs` (a change of
   `Charged` marks the chunk for remesh, as `Wet` does).
   Acceptance: `cargo test -p vox-world blocks:: && cargo test -p vox-world client::chunks::`
   -> ok (a charged cell sets the bit; a change of `Charged` marks its chunk). **Lead-run:** the
   glow is looked at with `tools/dev/state_shots.sh`.
10. **P7.10 Persistence and load.**
    Depends on: P7.5.
    Read: `bins/vox-server/src/world.rs` (open and load: `grep -n "fn open\|sim_tick"`);
    `bins/vox-server/src/snapshot.rs` (the restore flag).
    Change: `bins/vox-server/src/world.rs` (on open, clear `Charged` and solve from sources; relays
    and plates start as if placed and a pressed button is released, as section 8 says; a restore
    does the same).
    Acceptance: `cargo test -p vox-server circuit` -> ok (a world saved with a charged lamp
    and reopened has it charged after the first tick, not before; a clock of inverters runs again
    after a reopen).
11. **P7.11 Wire load and the chunk cap.**
    Depends on: P7.5.
    Read: `bins/vox-server/src/world.rs` lines 1460-1500 (`STATE_PER_TICK` and its use);
    `crates/vox-core/src/state.rs` lines 30-60 (`MAX_STATES_PER_CHUNK`, `kindle`).
    Change: `bins/vox-server/src/world.rs` (tests; a note in the code if the cap needs a per-kind
    share), `bins/vox-server/src/works.rs` or the circuit mapping (a refused `kindle` counts as
    not charged and is noted once, section 8).
    Acceptance: `cargo test -p vox-server state_per_tick && cargo test -p vox-server
    charged_chunk_full` -> ok (a charge of more cells than `STATE_PER_TICK` is sent over several
    ticks and arrives whole; a wire that would pass 4096 states in a chunk stops at the cap and
    does not panic).
12. **P7.12 Sounds (lead's step).** The lead supplies real CC0 recordings (door, lever, button,
    plate) in `assets/sounds/` with credits in `assets/sounds/README.md`; a writer then wires
    them. No synthetic sounds. Depends on: P7.5.

### P8: Charged and reactions

1. **P8.1 Schema and loader.**
   Depends on: P7.1.
   Read: section 9; `crates/vox-core/src/state.rs`; `bins/vox-server/src/sim.rs` lines 1-120.
   Change: **new** `crates/vox-core/src/reaction.rs` (`//!` doc; the row types and an outcome type
   of its own (it cannot use the server's `Change`; the server maps an outcome), parse, checks:
   unique `salt` and `salt` in 100 to 255, known blocks and tags and state names, `chance` in
   range, `near.where` one of `self`, `faces`, `above`, `below`, `ten`, no action that sets
   `Charged`), **new** `data/reactions.json` (`{"version": 1, "reactions": []}`),
   `crates/vox-core/src/lib.rs`.
   Acceptance: `cargo test -p vox-core reaction::` -> ok (a duplicate salt is refused; a salt of 99
   is refused; an unknown tag is refused; an empty table loads).
2. **P8.2 Tags.**
   Depends on: P8.1, P2.2.
   Read: `data/blocks.json`; `crates/vox-world/src/blocks.rs` lines 39-135; `bins/vox-server/src/sim.rs`
   lines 120-215.
   Change: `data/blocks.json` (`tags` on the existing blocks: `burnable` implied by `burn`,
   `metal` on `metal`, `heat` on `fire` and `magma`, `liquid` on `water`, `conducts` on `metal` and
   `water`, `cold` on `snow`), `bins/vox-server/src/sim.rs` (`Rules` reads tags),
   `crates/vox-world/src/blocks.rs` (the same field; shared with P2.2: no second definition).
   Acceptance: `cargo test -p vox-server sim:: && cargo test -p vox-world blocks::` -> ok.
3. **P8.3 The engine, one row.**
   Depends on: P8.1, P8.2.
   Read: `crates/vox-core/src/reaction.rs`; `bins/vox-server/src/sim.rs` lines 430-480 (`step`'s
   style); `bins/vox-server/src/world.rs` lines 1185-1260.
   Change: **new** `bins/vox-server/src/reactions.rs` (`//!` doc; `Reactions::step(world, rules,
   tick, seed, cap) -> Vec<Change>`, mapping the core's outcomes to the server's `Change`;
   double-buffered; first match wins), `bins/vox-server/src/lib.rs`
   (`mod`), `data/reactions.json` (the magma-meets-water row).
   Acceptance: `cargo test -p vox-server reactions::` -> ok (magma with water above becomes
   obsidian and beside becomes basalt; no water, no change; the same seed gives the same result).
4. **P8.4 Awake set, caps, flags.**
   Depends on: P8.3, P7.5.
   Read: `bins/vox-server/src/reactions.rs`; `bins/vox-server/src/sim.rs` (`Fire::wake`,
   `MAX_BURNING`, the window rotation); `bins/vox-server/src/flags.rs` lines 1-120;
   `bins/vox-server/src/world.rs` lines 1185-1215 (`sim_step`).
   Change: `bins/vox-server/src/reactions.rs` (awake set; `MAX_AWAKE`, chosen and documented;
   rotating window), `bins/vox-server/src/flags.rs` (`--reactions`, `--reaction-cap`),
   `bins/vox-server/src/world.rs` (`reaction_one(tick)` after circuits, run when the awake set is
   not empty and not gated on fire; `sim_step`'s guard gets `&& !self.cfg.reactions`, so it
   returns early only when fire, snow, wet, circuits and reactions are all off).
   Acceptance: `cargo test -p vox-server reactions::` -> ok (with the cap at 1 every awake cell is
   looked at within n ticks; a quiet world examines nothing; with fire, snow, wet and circuits off
   a reaction still runs).
5. **P8.5 Fire and wet into the table.**
   Depends on: P8.4.
   Read: `bins/vox-server/src/sim.rs` lines 20-35 and the code that uses `WET_NO_CATCH` and
   `WET_OUT` (`grep -n WET_ bins/vox-server/src/*.rs`); `bins/vox-server/src/wet.rs` lines 1-40;
   `docs/design/block-state.md` section 4 (Wetness).
   Change: `data/reactions.json` (the two fire and wet rows; the first reads the cell itself,
   `"where": "self"`, as `WET_OUT` does today), `bins/vox-server/src/sim.rs` (read the
   thresholds from the table; the constants stay as the defaults the table is checked
   against), its tests.
   Acceptance: `cargo test -p vox-server sim:: && cargo test -p vox-server wet::` -> ok, with the
   existing golden tests (`GOLDEN_ROLL`, the wet and fire ones) unchanged.
6. **P8.6 Snow and ice melt.**
   Depends on: P8.4.
   Read: `data/reactions.json`; `bins/vox-server/src/reactions.rs`; `bins/vox-server/src/snow.rs`
   lines 1-60 (to keep the sweeps apart: the ground snow field is not touched).
   Change: `data/reactions.json` (snow and ice rows), `bins/vox-server/src/reactions.rs` (tests).
   Acceptance: `cargo test -p vox-server reactions::` -> ok (an ice block next to fire becomes
   water; a snow block under a fire block becomes air and the ground below is `Wet`).
7. **P8.7 Charge ignites.**
   Depends on: P8.4, P7.5.
   Read: `data/reactions.json`; `bins/vox-server/src/reactions.rs`; `crates/vox-core/src/circuit.rs`;
   `bins/vox-server/src/sim.rs` (`Fire::ignite`).
   Change: `data/reactions.json` (the one row: `Charged` next to a `burnable` ignites it),
   `bins/vox-server/src/reactions.rs` (the `ignite` action and the plot rule; the engine only
   reads `Charged`), tests.
   Acceptance: `cargo test -p vox-server reactions::` -> ok (a charged wire next to planks ignites
   them; in a plot the igniter may not build in it does not; no reaction writes `Charged`: after
   600 ticks with the lever off no cell holds it).
8. **P8.8 Steam on the client.**
   Depends on: P8.5.
   Read: `crates/vox-world/src/fire_draw.rs` (how flames are drawn); `crates/vox-world/src/client/receive.rs`
   (state application, near line 94). The client has no snow puff or any steam today (a search
   for "puff" in `crates/vox-world/src` finds none), so this is a new small effect.
   Change: `crates/vox-world/src/client/receive.rs` (when a `Burning` state clears on a cell that
   is `Wet`, or ice becomes water, record a steam event), `crates/vox-world/src/fire_draw.rs`
   (draw the steam for a short time), nothing on the wire.
   Acceptance: `cargo test -p vox-world steam` -> ok (tests named `steam_*`: the event is made for
   `Burning` clearing on a `Wet` cell and not for a plain burn-out). **Lead-run:** how it looks.
9. **P8.9 Determinism and caps.**
   Depends on: P8.7, P7.5.
   Read: `bins/vox-server/src/world.rs` (the tests that drive `sim_run`: `grep -n "sim_run" ...`);
   `bins/vox-server/src/reactions.rs`.
   Change: `bins/vox-server/src/world.rs` tests or `bins/vox-server/src/reactions.rs` tests.
   Acceptance: `cargo test -p vox-server reactions::` -> ok (600 ticks, same seed, same
   `ChunkStates` and block bytes; a restart in the middle continues identically).

### P9: final

1. **P9.1 Player help.** Depends on: P7.12, P8.9. Read: `docs/help/` (the list; one page for the
   format), `data/blocks.json`, `data/works.json`, `data/circuits.json`, `data/reactions.json`.
   Change: **new** `docs/help/blocks-and-circuits.md` (what the families are, how to use a door and
   a lever, what charge does; every key from the code, not from memory), the help index if one
   exists. Acceptance: `tools/dev/check_links.sh` -> no broken link.
2. **P9.2 Documents.** Depends on: P9.1. Read: `README.md` (its block list, if any); this
   document. Change: `README.md`, `AGENTS.md` (layout rows for `shape`, `circuit`, `reaction`,
   `materials`; the protocol number "14" to "15" where it is stated; a line in "Design
   documents"; Bevy version wording left alone), this document (status becomes "built" with what
   is cut). Acceptance: `tools/dev/check_links.sh && grep -n "PROTOCOL: u32 = 15"
   crates/vox-core/src/wire.rs` -> no broken link, then a line.
3. **P9.3 Memory and frame time. Lead-run (real hardware).** Depends on: P4.8, P6.9. Read:
   `docs/design/render-hot-path.md`; `tools/dev/far_bench.sh`; `bins/vox-client/src/measure.rs`
   (to check). Change: **new** `docs/design/block-catalogue-measurements.md` (texture memory at
   128, 256, 512 and 1024 on the desktop; the browser's 256 and 128; remesh cost with shapes;
   versus the research table). Acceptance: `test -s docs/design/block-catalogue-measurements.md`
   -> exit 0. (Measured by the lead or the owner on real hardware; a writer without a GPU reports
   "not run".)
4. **P9.4 CI.** Depends on: P1.8. Read: `.github/workflows/ci.yml`. Change:
   `.github/workflows/ci.yml` (in the `docs` job, which already runs the repository's script and
   Python tests, add two steps: `python3 tools/assets/test_materials.py` and `python3
   tools/assets/build_materials.py check`; not in `gate`, which only checks that the other jobs
   passed). Acceptance: `grep -n "build_materials.py check" .github/workflows/ci.yml` -> a line;
   actionlint passes if installed.
5. **P9.5 Release notes.** Depends on: P9.2. Read: `docs/releases/` (the newest file, for the
   format); this document. Change: **new** `docs/releases/<next>.md` (the lead names the
   version). Acceptance: `tools/dev/check_links.sh` -> no broken link.
6. **P9.6 Review.** The lead creates a `vox-reviewer` bead per phase and one for the whole.
   Findings of `blocker` and `major` go back to writers.

## 11. Risks and open points

- **Texture count and array support** (P2.1 settles): if Bevy 0.20.1 cannot bind a 2D array
  through `AsBindGroup` in `BlockExt`, the fallback is a sliced atlas with 1 m tiles and manual
  wrap in the shader (more code, no new dependency).
- **Shaders are first seen in P4.6.** P2.7 and P2.8 compile only on a GPU, and the real photos
  exist only after P4.6, so a shader fault shows up there. The P2.7 to P4.7 branch keeps that from
  reaching `main`.
- **Palette size on the wire** (P5.9, P6.2): the expanded palette's names against the 64 KiB message cap.
- **State bandwidth and the chunk cap** (P7.11): `Charged` changes share `STATE_PER_TICK`, and
  `Charged` shares `MAX_STATES_PER_CHUNK` with the other kinds.
- **Timers on reopen** (section 8): delays start again and pressed buttons are released.
- **The first frame.** The 128 fallback must be in the page's first download; 26 MB uncompressed
  (the research table) is large. Whether to ship the `raw` 128 colour map only at first and the
  rest later is open.
- **Licences.** cgbookcase and ShareTextures are per asset; any doubt means the asset is out.
- **No inventory.** Ores and items are decoration until items exist.
- **Props' `use`** (props.md, not built) overlaps in spirit with `Use` here. They share no code;
  the `Use` message is for blocks and a prop's use, when built, may add a field or a second variant.
- **Names.** The block names in section 3 were chosen to be plain material words. The lead reviews
  them against the naming rule before P5 begins.
