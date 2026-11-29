# Bug sweep for release 0.2 (vox-q6h.18)

A sweep of the 0.2 work on the real client and server: release builds, the real GPU, and the
world shots. It found no crash, no panic in a log, and no failing test. It filed seven beads (vox-q6h.22 to .28, under
`vox-q6h`), two of which need a person to look at a picture before anyone calls them a
regression. Nothing in the tree was changed by hand: no code edits. `apps/site/public/pkg` was
rebuilt by `tools/dev/build_web.sh`, and it is git-ignored.

Scratch output (logs, pictures) is in `/tmp/sweep/`, not in the repo.

## Environment

- Build: `cargo build --release -p vox-server -p vox-client` (EXIT 0).
- GPU: AMD Radeon 890M Graphics (RADV STRIX1, Mesa 26.3.1), Vulkan, `DISPLAY=:0`. Taken from the
  client's own log, not from a flag. No software driver was forced.
- The client's log names the adapter (`bevy_render::renderer` line in the client log).

## (a) Four worlds, default flags, a picture after 20 s

Servers ran with the defaults (fire on, snow on) and two flags the shot script also uses:
`--no-snapshots` and `--trust-moves`. Each client took its picture 20 s after the world was drawn,
with the README's view commands (`tools/dev/screenshots.sh`). Pictures are `/tmp/sweep/<world>/<world>.png`.

| World | View commands | Result | Logs |
| --- | --- | --- | --- |
| void | `goto:0:0:-22;look:0:0` | drawn; a grey column fills the right third of the frame | no panic, problem, error, bad, refused or warn lines |
| yard | `time:10;camera:behind;zoom:9` | drawn; close to the README picture (trees, lanterns, path) | same, clean |
| islands | `look:90:-5` | drawn; close to the README picture (portal, lava, spires) | same, clean |
| sea | `time:20.5` | drawn; the pier's flames and the ground glow differ (bead vox-q6h.23) | same, clean |

The server logs had four lines each (world start, join, leave, save). The client logs had the
system, adapter and connection lines and nothing unusual.

The void was also shot at 3 s with the same view. It matched the 20 s picture, so the difference
from the README is not a timing effect. The void's view is in bead vox-q6h.24.

README comparison (`docs/screenshots/*.png`, all four last changed in commit ecaae6e):

- **yard:** same house, lanterns, path, grass, tree and stone blocks. The framing is slightly
  different. No regression seen.
- **islands:** same portal, lava strips, spires and torches. The lava texture and the ember sparks
  on the ground differ a little. The README predates the block-state drawing (cd41de9).
- **sea:** the pier's flames are four separate flame cards per post with gaps, not one tall flame
  per post. The ground under the pier has less glow. Bead vox-q6h.23 (P2, needs a look).
- **void:** a grey column fills the right third of the frame and the portal is off to the left.
  The README shows the portal centred. Bead vox-q6h.24 (P3, needs a look).

Stale pictures: all four pictures predate the quarter-metre level change (7ed5d02) and later level
and block-state commits. Bead vox-q6h.25 (P3).

Not checked: the far field (distant terrain). None of these four shots looks at distant terrain,
and none of the five README pictures shows the far field, so there was nothing to compare.

## (b) Walking into a trunk and past a crown

Not done in game. The control page's `walk` and `goto` commands move the body, but the client
does not log its position and no picture shows where the body stopped. So this was checked at the
unit level only:

- `crates/vox-world/src/client/controls.rs` test `a_trunk_stops_a_walker_and_a_body_inside_one_walks_out`:
  a trunk cell stops a walker at its face, and a body inside a trunk walks out.
- `crates/vox-world/src/plants.rs` tests: only trunk cells go into the trunk set (the test at
  line ~635), and a crown slows more than cover, and open ground not at all (line ~662).

So the rule is: trunks block, crowns slow. The rule is tested. The in-game walk is not.

## (c) Fire in a real world

Not done live. The Python client (`websockets` installed in a venv under `/tmp/wsenv`) was not
written to place a fire block, because it needs Edit and State encoding by hand. What ran instead:

- `cargo test --release -p vox-server --test fire`: **7 passed, 0 failed** (26.7 s). These run
  over real WebSockets: ignition spreads and burns out, no fire block means no fire, `--fire off`
  burns nothing, a restart continues a fire, a player who joins mid-fire sees what others see,
  `--fire-cap` still burns everything out, and rain puts out an exposed log.

## (d) Start with fire and snow off

`vox-server --db <scratch> --seed data/levels/yard.json --no-snapshots --trust-moves --fire off --snow off`
started, logged `world "yard" (57128 blocks) on ws://127.0.0.1:7811/ws`, and saved on SIGINT. No
errors.

## (e) Flag values

There is no `--help` flag. The usage is in the header comment of `bins/vox-server/src/main.rs`.

- `--fire-cap 0` and `--fire-cap 5000`: refused, with the message "--fire-cap takes a number of
  cells from 1 to 4096, not 0" (and 5000).
- `--fire maybe`: refused, "--fire takes off or on, not maybe".
- All three print through `panic!` (`main.rs:57`): a `thread 'main' panicked` line, a
  RUST_BACKTRACE note, exit 101. Refused, but as a panic, not a usage error. Bead vox-q6h.22 (P3).
- The unit test `flags::fire_flags` in `bins/vox-server/src/flags.rs` covers the same values. It
  was not run in this sweep (only `--test fire` and `--test world` were).

## (f) Old protocol

- Live: a Hello with protocol 12, from the Python client, got `Bye` with the text "this world
  speaks version 13; please update", then the socket closed.
- `cargo test --release -p vox-server --test world`: **31 passed, 0 failed**, including
  `older_versions_are_refused_for_hello_and_watch` (protocol 12 refused for hello and watch).

## (g) Web build

- `cargo check -p vox-client --target wasm32-unknown-unknown`: **EXIT 0** with three warnings,
  each filed:
  - unused variable `glow_k` at `crates/vox-world/src/blocks.rs:318`: bead vox-q6h.26 (P3);
  - unneeded `mut` at `bins/vox-client/src/lib.rs:108` and an unused `getrandom` dependency at
    `bins/vox-client/Cargo.toml:27`: bead vox-q6h.27 (P3).
- `tools/dev/build_web.sh`: `wasm-bindgen` is installed (`~/.cargo/bin/wasm-bindgen`), so the
  script was run: **EXIT 0**. It built the `wasm-release` profile in 2 m 09 s and wrote
  `apps/site/public/pkg` (git-ignored). Two warnings: the unused `glow_k` again, and wasm-bindgen's
  "target_features custom section is missing, likely due to `strip = true`" (`Cargo.toml:51`):
  bead vox-q6h.28 (P3). The browser build was not loaded in a browser; only the build was run.

## (h) Performance

Not measured. The client's FPS value is only shown in the HUD (`update_fps` in
`bins/vox-client/src/lib.rs`); it is not logged. The frame-log mode (`VOX_FRAME_LOG`) exists, but
there is no baseline build from before 0.2 to compare with, so no before-and-after numbers.

## (i) Edge cases

Not run as live tests:

- fire placed next to a prop in a world with no plots;
- fire on a chunk border;
- a server restart while fire burns (the test `restart_continues_the_fire` covers this in the
  fire suite, which passed).

## Not measured, or unresolved

- The in-game walk into a trunk (b).
- A live fire placement from a real client (c). The fire suite over real sockets passed.
- Frame times before and after 0.2 (h).
- Edge cases (i), except the restart case covered by the suite.
- Whether the sea's flame and glow change (vox-q6h.23) and the void's view (vox-q6h.24) are
  intended. Both need a person to look.
- The far field at a distance.

## Beads filed

| Bead | Priority | Summary |
| --- | --- | --- |
| vox-q6h.22 | P3 | A bad `--fire`, `--fire-cap` or `--snow` value panics instead of printing usage |
| vox-q6h.23 | P2 | Sea: pier flames and ground glow differ from the README picture (needs a look) |
| vox-q6h.24 | P3 | Void: the README's portal view has a pillar across the frame (needs a look) |
| vox-q6h.25 | P3 | README screenshots predate the 0.2 level and block-state changes |
| vox-q6h.26 | P3 | Unused `glow_k` in `blocks.rs` (wasm32 check warning) |
| vox-q6h.27 | P3 | Unused `mut` and unused `getrandom` dependency in `vox-client` (wasm32 check warnings) |
| vox-q6h.28 | P3 | wasm-bindgen warns the `target_features` section is missing (`strip = true`) |


## Follow-up: bisecting the two picture differences (lead)

- **Sea (vox-q6h.23):** the same sea view was rendered at the branch base f2f4441, at 1d801d1 and at
  HEAD. All three show the same four flame cards per post and the same weaker pier glow, so it is
  **not a 0.2 regression**: the README picture predates later main commits. Closed.
- **Void (vox-q6h.24):** `data/levels/void.json` last changed in 7ed5d02, which the branch base
  already contains, so the changed framing is not from 0.2 work either. Closed; the pictures need
  re-shooting (vox-q6h.25).
