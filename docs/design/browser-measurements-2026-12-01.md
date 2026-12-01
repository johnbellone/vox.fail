# Browser measurements, 2026-12-01

The first real-browser numbers for the quarter-metre client (beads `vox-cti.1`, `vox-2go.6`). They
were taken with the page in `tools/test/measure_web/` (see its README): it starts the browser client
in watch mode on a world, the way the front page's live view does, then records frame times, wasm
memory and what the world sends.

## Setup

- **Browser:** Chrome 158.0.8127.88 on Linux, with real WebGPU (`--enable-unsafe-webgpu
  --enable-features=Vulkan,UseSkiaRenderer --use-angle=vulkan`). The adapter Chrome gave: vendor
  `amd`, architecture `rdna-3`.
- **Machine:** AMD Ryzen AI 9 HX PRO 370 w/ Radeon 890M (24 threads), Advanced Micro Devices, Inc. [AMD/ATI] Strix [Radeon 880M / 890M] (rev d1). A shared development
  machine, so the load average at the start of each run is listed.
- **Worlds:** local `vox-server` on localhost for the sea, yard, islands and void levels; no network
  latency, no Cloudflare in between. The release client built with `tools/dev/build_web.sh` (the wasm
  download is 55.59 MB uncompressed).
- **Method:** one fresh page per world and detail profile, 15 s warm-up, then a 20 s measured
  window. A frame time is the gap between two `requestAnimationFrame` calls, so the display's 60 Hz
  caps fps.

## Results

| World | Detail | Ready (s) | fps | Frame ms p50 / p95 / max | Wasm memory (MB) | Sent since load (MB) | Load avg |
| --- | --- | --- | --- | --- | --- | --- | --- |
| sea | browser | 1.51 | 59.6 | 16.7 / 16.8 / 50 | 162 | 1.16 | 6.94 |
| yard | browser | 1.37 | 60.0 | 16.7 / 16.7 / 33.4 | 96 | 0.53 | 5.19 |
| islands | browser | 1.31 | 59.9 | 16.7 / 16.8 / 50 | 98 | 1.09 | 3.35 |
| void | browser | 1.65 | 51.5 | 16.7 / 33.3 / 216.7 | 402 | 0.71 | 2.66 |
| sea | desktop | 1.71 | 59.6 | 16.7 / 16.7 / 66.7 | 164 | 0.97 | 8.82 |
| yard | desktop | 1.37 | 57.0 | 16.7 / 16.8 / 199.9 | 107 | 0.53 | 8.2 |
| islands | desktop | 2.45 | 59.9 | 16.7 / 16.7 / 50 | 99 | 0.92 | 5.38 |
| void | desktop | 1.34 | 59.4 | 16.7 / 16.7 / 66.6 | 837 | 0.71 | 5.45 |

Pictures of the `browser` profile: `browser-measurements-2026-12-01/{sea,yard,islands,void}-browser.png`;
the raw numbers are in `browser-measurements-2026-12-01/measure.json`.

## What they say

- On this GPU the browser client holds 60 fps in every world with the `browser` detail profile, and
  joins in 1.3 to 1.7 s after the wasm is loaded. The world the join sends is small: 0.5 to 1.2 MB.
- The void is the outlier: 51.5 fps with a 33 ms p95 and a 217 ms worst frame in the `browser` profile.
- **Wasm memory (allocated, not in use)** is 96 to 162 MB for the sea, yard and islands, but 402 MB in
  the void under `browser` and 837 MB under `desktop`. The void is the 25 km world, so its far field
  is the thing to look at next; the allocation grows when the allocator is given room, so this is an
  upper bound and not a leak finding.
- The `desktop` profile draws and keeps more than `browser` but is within noise on frame time here,
  because this GPU is not the limit.

## Not measured (owner steps)

- **A weak GPU.** A phone, an integrated GPU on battery, or any browser without hardware WebGPU. This
  is the machine that decides whether streaming has to come first (`vox-2go.6`'s question), and it is
  not this one. Run `tools/test/measure_web/drive.py` there and add a row.
- **A real network.** Join time over the internet and through the Cloudflare Worker and container.
- **Other browsers.** Only Chrome was run (Safari and Firefox have WebGPU too).
- **Memory in use** (not allocated): the page reports the size of the wasm memory, not its use.
- **The editor end-to-end test** (`tools/test/editor_e2e.py`, bead `vox-tol.6.2`) was **not run**. It
  needs the directory with a signed-in editor on the yard and playwright with a browser that has WebGPU;
  the measurement session ran out of time before reaching it. Steps are in the script's docstring.
