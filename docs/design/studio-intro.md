# Studio intro (built): "Machine Ink" at the game's start, and its six candidates

A short intro, about four seconds, before the desktop game starts, showing the studio's name,
**Machine Ink**. This page describes six candidates, built as prototypes so they can be seen side
by side; one (or a mix) is then chosen and moved into the client's start.

## Drawn live, not played

Each candidate is drawn by the engine, not played from a video file:

- Bevy has no video player; a video would need ffmpeg or GStreamer as a new dependency.
- A live intro is made of the game's own quarter-metre blocks, stays sharp at any window size,
  weighs nothing on disk, and can differ a little each launch (a seed).
- A video of it for trailers is still easy: the lab records one (below).

## The lab

- `bins/vox-client/src/intro/mod.rs`: the harness every candidate uses (and the game's intro): a clock (fixed 30 frames a
  second while recording), recording, skipping on any key, mouse or gamepad button, sound cues,
  a seed, the studio's colours, blocks, a merged mesh of coloured cells, a 5 × 7 block font for the
  wordmark and the red dot that ends the logo. Its module doc lists everything.
- `bins/vox-client/examples/intro_template.rs`: the smallest intro, to copy.
- `bins/vox-client/examples/intro_<name>.rs`: one per candidate; one that fails to build never
  stops the others.
- `tools/dev/intro_lab.sh [names…]`: records each to `target/intro-lab/<name>.mp4`, its sound cues
  mixed in, and an eight-frame contact sheet, `target/intro-lab/<name>.sheet.png`.

Run one live: `cargo run --release -p vox-client --example intro_<name>`.

## Rules for every candidate

- **Length:** 4 to 5 seconds (`Intro::seconds`), with the full wordmark readable and still for at
  least the last second.
- **The logo:** the wordmark, `intro::wordmark(intro::STUDIO)` in the block font, every cell a
  block, 62 × 7 cells (15.5 m × 1.75 m), spelled MACHINE INK, never changed; then **the red
  dot**, `intro::logo_dot(STUDIO)`: 2 × 2 VERMILION cells on the baseline, one empty column after
  the K. The whole logo is 65 × 7 cells (`intro::logo_size`, 16.25 m); centre and frame with that.
  The dot always arrives last, as the full stop that finishes the logo, with its own small moment
  (each candidate's section says how).
- **Colours:** only `intro::colours` (INK, PAPER, STEEL, VERMILION) and shades of them;
  VERMILION is the dot's, and appears elsewhere only in small amounts.
- **Sound:** real recordings only (the project's hard rule: no synthesised sound). Use only files
  already in `assets/sounds/`: `thud.wav`, `knock.wav`, `pop.wav`, `splat.wav`, `firework.wav`,
  `applause.wav`. New sounds (a pen nib on paper, a drop of ink, a press) are recorded later.
- **Deterministic:** everything follows `IntroClock::t` (never `Time`) and randomness comes from
  `intro::Rng::new(seed.0)`, so a recording is the same every run.
- **No new dependencies, no assets:** blocks, lights, Bevy's gizmos, and the lab's own shaders
  (below).

## The candidates

### 1. Ink drop (`ink_drop`)

A single drop of ink falls onto a sheet of paper, seen from above at a slant. It hits (`splat`);
the splash throws out exactly as many ink blocks as the wordmark has cells, on seeded paths. Time
slows and the blocks hang in the air; then each flies to its own cell of the wordmark, which
stands upright on the paper, while the camera swings from above to face it. A few stray drops land
as small flat splats on the paper in front of the word. **The dot:** once the word stands, one
last drop falls from above into the dot's place, red as it lands (`pop`), and sits there as the
logo's full stop. 0 – 0.8 s the fall; 0.8 – 1.6 s the splash and the hang; 1.6 – 3.0 s the
gathering; 3.0 – 3.6 s the red drop; then the logo holds.

### 2. Plotter (`plotter`)

A pen plotter built of STEEL blocks: a gantry across a sheet of paper, a carriage that runs along
it, a pen that dips. The plotter prints the wordmark lying flat on the paper, one row of the word
at a time, back and forth (serpentine), each pass laying that row's ink blocks as the pen passes
over their cells; a soft `pop` (low volume) at the start of each pass, a `knock` when the
carriage parks. The pen has a VERMILION cap. The camera shows the whole machine from a
three-quarter view while it prints, then eases round to look down on the finished word. **The
dot:** after the last pass the carriage runs to the dot's place, the pen dips once more and
leaves the dot in VERMILION (`knock`), then the gantry parks out of view. 0.2 – 3.0 s the seven
passes; 3.0 – 3.4 s the dot; then the logo holds.

### 3. Squid (`squid`)

A small mechanical squid, the studio's possible mascot: a STEEL body (mantle) of blocks, two
VERMILION eyes, eight tentacles of short block chains that wave (a phase per tentacle, seeded).
It drops into view onto paper-coloured ground, landing softly, pulses (the mantle squeezes in) and squirts a
jet of ink (`splat`); the jet's blocks fly in an arc and settle into the wordmark standing beside
it. **The dot:** a last, small squeeze sends one VERMILION blob (the colour of its eyes) in a
high arc to the dot's place (`pop`); the squid blinks (eyes shut for about 0.15 s) and bobs
gently. 0 – 1.0 s it arrives; 1.0 – 1.3 s the squeeze; 1.3 – 2.7 s the jet becomes the word;
2.8 – 3.3 s the red blob; then it holds.

### 4. Inked (`inked`)

A comic page before it is coloured. A small scene of blocks (a few terraced hills, a tree, a
doorway, all made with `Kit::block` or `cells_mesh`) sits on paper, drawn first only as INK
outlines (Bevy gizmos round each block's edges; the blocks themselves PAPER coloured and nearly
flat-lit, so it looks like line art). The outlines draw in from left to right. Then colour floods
the scene block by block from the centre outward (each block's material eases from PAPER to its
colour: muted greens, browns, STEEL; no red, so the dot is the only one), and the wordmark, also
drawn first as outlines, fills with INK. **The dot:** outlined with the word, it is the last
thing to fill, in VERMILION (`knock`). The camera barely moves: a slow push in, settling before
the hold. 0 – 1.2 s the lines; 1.2 – 2.6 s the colour; 2.6 – 3.2 s the word fills; 3.3 s the
dot; then it holds.

### 5. Letterpress (`letterpress`)

A printing press made of STEEL blocks: a heavy platen holding the wordmark as raised type
(backwards seen from below, as type is) hangs over a sheet of paper. It drops fast and hits
(`thud`, a little camera shake), holds, and lifts away to show the word printed on the paper in
INK: flat cells lying on the paper. **The dot:** a small hand stamp with a 2 × 2 VERMILION face
and a STEEL knob presses down in the dot's place (`knock`) and lifts away, leaving the red dot.
The camera starts at a low three-quarter view of the whole press and rises to look down at the
printed sheet. 0 – 1.0 s the drop; 1.0 – 1.6 s the lift; 1.6 – 2.4 s the camera rises; 2.4 s
the dot; then it holds.

### 6. Big bang (`big_bang`)

The owner's idea. A black screen (pure black, a little darker than INK); a beat of nothing.
Then a single point of light flares (`firework`) and the universe bursts out of it in voxels:
glowing blocks thrown outward on seeded paths, white-hot (PAPER, emissive) at first and cooling
through VERMILION to STEEL as they fly. The expansion slows and matter clumps: the blocks swirl
into a few small spiral galaxies and star clusters drifting in the dark. Then the galaxies are
drawn in and stream, block by block, into the wordmark, which ends standing in PAPER-coloured
blocks with a soft glow, a field of faint leftover stars behind it. **The dot:** the
singularity. A single ember stays where the flash was, glowing faintly through everything; at
the end it travels to the dot's place and settles there as a VERMILION glow (`knock`): the
universe began at the point that ends the logo. This candidate inverts the
palette (light on dark), so emissive PAPER, VERMILION and STEEL are allowed; the camera has HDR
and bloom for the glow (as `vox-client`'s own camera does). 0 – 0.4 s black; 0.4 s the flash;
0.4 – 1.6 s the expansion; 1.6 – 2.8 s the galaxies form and turn; 2.8 – 3.8 s they become the
word; 3.8 – 4.2 s the ember becomes the dot; then it holds to 5.0 s.

## Shaders

Four effects, each used by the candidates that suit them (every candidate now uses at least one).
They live in the library, `bins/vox-client/src/intro/fx/` (a module each, `intro::fx::paper` and
so on, made in the examples and moved there once the game needed them), and
`assets/shaders/intro_*.wesl`. Shaders never read Bevy's `globals.time`: the intro passes
`IntroClock::t` in a uniform, so recordings stay the same every run.

- **Paper and ink** (`intro::fx::paper`, `intro_paper.wesl`): bump and normal mapping without
  textures. A third mode, brushed metal (streaks along a chosen axis that smear the highlights),
  is the plotter's steel; ink has a wetness, glossy when it lands and matte once dry. Paper gets a fibre grain (a few centimetres, tilted normals from noise, a faint
  tooth in the roughness); ink gets a wet, glossy surface with fine ripples; and a print can be
  pressed into the paper (the logo's cells as a height field: a deboss with soft edges). For Ink
  drop, Plotter, Squid and Letterpress.
- **Liquid ink** (`intro::fx::liquid`, `intro_liquid.wesl`): ray marching a signed distance
  field of up to 32 spheres joined smoothly (metaballs) inside a box, shaded as wet black ink with
  a sharp highlight and a rim. A drop that falls and splashes as liquid, then snaps to voxels.
  For Ink drop and Squid's jet (three materials of 28 balls, so the whole jet stays liquid).
- **Toon** (`intro::fx::toon`, `intro_toon.wesl`): cel shading in two or three flat bands with
  halftone (Ben-Day) dots in the ink colour printed in the darker bands, on a screen-space grid.
  Its strength follows each block's colour as it floods in, so the page starts as plain line art.
  For Inked.
- **Nebula** (`intro::fx::nebula`, `intro_nebula.wesl`): ray marching a volume of layered
  noise inside a large sphere seen from inside: dim gas in the palette's colours, lit from the
  flash's point, brightening and fading with the intro. For Big bang.

## In the game (built)

The owner chose **Ink drop** (2026-11-30). The desktop client plays it at every start
(`bins/vox-client/src/intro/ink_drop.rs`, started from `vox_client::app` through
`intro::play_in_game`); the browser never does.

- It draws over the world rather than before it: its camera renders on a layer of its own
  (`intro::LAYER`, 30) after the world's, clearing to paper, while the world connects and loads
  beneath it. The world's camera is the UI's (`IsDefaultUiCamera`), so the HUD stays under the
  intro and appears with the world.
- Everything it spawns is `intro::scoped()` and its systems are in `intro::IntroSystems`: when it
  ends (as the logo's hold ends) or on the first key, click or gamepad button, everything it made
  is removed and its systems stop.
- It takes the input while it plays (`hold_input`, before the game reads its actions): a press
  skips it and reaches nothing else (no block broken by the click, no menu opened by Esc), and no
  walking or turning reaches the world the player cannot see yet.
- It frames the logo by its camera's real aspect (`intro::distance_to_fit_view`), since the game's
  window can be any shape; the lab's is 16:9.
- Its ambient light is its camera's own (`AmbientLight` on the camera), since the world sets the
  global one; its light and camera are on its layer, so neither touches the world.
- Left out with `--no-intro` or `VOX_NO_INTRO=1`, in watch mode, and when the run is for a
  picture (`VOX_SCREENSHOT`) or frame times (`VOX_FRAME_LOG`).
- `INTRO_CAPTURE=<dir>` records the game's intro and two seconds of the world after it.

Not yet: a shorter cut after the first launch, following the game's sound setting, and real
recordings of its own sounds (it uses `splat.wav` and `pop.wav` from `assets/sounds`).
