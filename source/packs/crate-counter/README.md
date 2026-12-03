# Crate counter (example content pack)

The example content pack with a script (docs/design/scripting.md, "Example content pack";
docs/design/content-packs.md, section l). It adds one prop only this pack defines, a counter
box with a dial, and a trigger. When a player uses the counter, a Luau script counts the uses
of that counter, keeps the count in the world's saved state, and tells the player the count.

## Files

- `props/counter.json`: the recipe of the counter (the source format is in `source/props/README.md`).
- `props/palette.json`: a copy of `source/props/palette.json`, the palette the recipe's materials come from.
- `triggers.json`: one use trigger, `count-uses`, that runs `count` and watches the counter.
  Its `watch.prop` is the placeholder `00000000000000000000000000000000`, not the counter's
  hash. Replace it with the real hash (step 2 below) before the file goes into a pack.
- `scripts/count.luau`: the script. It adds one to `ctx.state.uses` and calls
  `vox.notice("Opened " .. ctx.state.uses .. " times.", ev.player.id)`.

## Building it into a pack

The test `bins/vox-server/tests/pack_script.rs` does every step below. Step 1 calls the same
library function the command runs. Run it with
`cargo test -p vox-server --test pack_script`; it works in a temp folder and commits nothing.

1. Build the prop. From the repository root, run
   `cargo run -p vox-props -- --source source/packs/crate-counter/props --out <folder>/props`.
   This writes `catalogue.json`, `palette.json`, and a `<hash>.voxp` and `<hash>.png` for the
   counter. The counter's hash is the one `catalogue.json` gives for `counter`.
2. Write `triggers.json` with that hash in place of the placeholder. Copy
   `scripts/count.luau` into `scripts/`.
3. Write `pack.json` at the top of the pack folder: `"schema": 1`, `"id": "crate-counter"`,
   a `"version"`, `"kind": "content"`, a `"name"`, `"protocol": { "min": 17, "max": <the wire protocol> }`,
   and a `"files"` list with the `path`, the SHA-256 and the size of every other file in the
   folder. The folder must hold exactly the listed files. The minimum of 17 is needed because
   scripts and triggers exist from wire protocol 17.
4. Name the folder by the BLAKE3 hash of the bytes of `pack.json`. Put it in the world's
   `--packs` folder. The world requires the pack by `{ "id": "crate-counter", "blake3": <that hash> }`
   in its `"packs"` list.

No command in this repository writes `pack.json` or the folder name yet; steps 2 to 4 are what
the test does in code.

## What to look for in play

Use the counter in a world that requires the pack. The first use says "Opened 1 times.", the
next "Opened 2 times.", and so on. The count is saved per counter.

Not checked here: how the counter looks in the game (its thumbnail), and the script's behaviour
on a live world outside the test.
