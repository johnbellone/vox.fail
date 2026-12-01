# Browser measurements

A page that starts the browser client in watch mode on a world and reports how it runs:
time to ready, frame times, wasm memory and the bytes the world sends. Use it to put numbers on
a change to the client (chunks, meshing, streaming, detail profiles) in a real browser.

| File | What it is |
| --- | --- |
| `index.html` | the page: a full-window canvas (`#view`) and a status line |
| `harness.js` | starts the client the way the front page's live view does (`apps/site/src/game/wasm.ts`, `LiveWorld.tsx`): `start({ url, watch: true, detail, canvas, base })`; keeps the numbers; defines `window.stats()` and `window.resetFrames()` |
| `drive.py` | playwright driver: one fresh page per world and detail, warm-up, a measured window, a screenshot, and `measure.json` |

## What `stats()` reports

All times are milliseconds from navigation start.

- `loadMs`: the client's wasm is loaded and initialised. `readyMs`: the client's `vox_ready`
  (the world is in and the client says so). `loadMs` and `readyMs` include the wasm download.
- `windowMs`, `frames`, `fps`, `frameMs` (`p50`, `p95`, `max`): animation frames since the last
  `resetFrames()`. A frame time is the gap between two `requestAnimationFrame` calls, so the
  display's refresh rate caps `fps` (60 on a 60 Hz screen).
- `wasmMemoryMB`: the size of the wasm linear memory (allocated, not what is in use).
  `wasmDownloadMB`: the wasm file as the server sent it (not compressed here). `jsHeapMB`: the
  JavaScript heap (Chrome only).
- `wsMessages`, `wsBytes`, `wsKBps`: what the world sent on its WebSocket in the window.
  `wsBytesSinceLoad`: everything since the page loaded (the join sends the world).
- `adapter`: the WebGPU adapter Chrome gives (`navigator.gpu.requestAdapter().info`).
- `statuses`: the client's status lines; `errors`: anything the client reported as an error.

`drive.py` also counts the socket's frames and bytes from playwright's own websocket events, as a
cross check (`py_ws_bytes`).

## Running it

The page needs the built client and the game's files at the same origin as the page, the way the
site serves them. Stage a folder (the directory serves the same paths from `apps/site/dist`):

```bash
tools/dev/build_web.sh                        # apps/site/public/pkg (the client)
mkdir -p /tmp/measure_serve
ln -sfn "$PWD/apps/site/public/pkg" /tmp/measure_serve/pkg
ln -sfn "$PWD/assets" /tmp/measure_serve/assets
ln -sfn "$PWD/data" /tmp/measure_serve/data
ln -sfn "$PWD/tools/test/measure_web/index.html" /tmp/measure_serve/index.html
ln -sfn "$PWD/tools/test/measure_web/harness.js" /tmp/measure_serve/harness.js
python3 -m http.server 8930 --bind 127.0.0.1 --directory /tmp/measure_serve &

# one world server per level, run from the repository root (they read data/ from there)
cargo build --release -p vox-server
./target/release/vox-server --listen 127.0.0.1:7791 --name sea --db /tmp/sea.db \
  --seed data/levels/sea.json --no-snapshots --trust-moves &

python3 tools/test/measure_web/drive.py /tmp/measure_out \
  --world sea=ws://127.0.0.1:7791/ws --detail browser --detail desktop --seconds 20 --warmup 15
```

The page must sit at the root of its origin: the client fetches `assets/...` relative to the
page's address, so a page at `/measure/index.html` gets 404s for its shaders and never draws.

Use a real display (`DISPLAY=:0`, or Xvfb on a server). Chrome draws WebGPU only with a GPU
it can reach; `drive.py` passes the flags that expose it on Linux
(`--enable-unsafe-webgpu --enable-features=Vulkan,UseSkiaRenderer --use-angle=vulkan
--ignore-gpu-blocklist`). Set `CHROME` to point at another Chrome.

`--detail` is the client's `Start.detail` (`browser`, `desktop` or `mobile`). The default is
`browser`, which is what a desktop browser gets from the site.

## Limits

- One machine per run, and the server and the browser share it. Nothing here includes network
  latency: the world is on `127.0.0.1`.
- A window is a fixed time after ready. The watch camera orbits its spawn, so the chunks in view
  change over the window.
- Frame times are the browser's frame gaps, not GPU time. Read them with the display's refresh
  rate in mind.
- Memory is what the page can see: the wasm memory size and the JavaScript heap. It is not a
  count of mesh vertices or indices, which the client does not expose to the page.
