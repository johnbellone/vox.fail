// The measurement harness: starts the browser client in watch mode on ?world=, the way the
// front page's live view does (apps/site/src/components/LiveWorld.tsx, apps/site/src/game/wasm.ts),
// and keeps the numbers that window.stats() reports. Plain script, no build step.
//
// Timings are in milliseconds from navigation start (performance.now()). Frame times are the gaps
// between animation frames (requestAnimationFrame) since the last resetFrames(). Network counts
// are the bytes the world sent on its WebSocket since the same reset.
(() => {
  const params = new URLSearchParams(location.search);
  const world = params.get("world");
  const detail = params.get("detail") || "browser";
  const status = document.getElementById("status");

  const state = {
    adapter: null,
    errors: [],
    loadMs: null,
    readyMs: null,
    statuses: [],
    wasmMemory: null,
    wasmDownloadBytes: null,
  };

  // frame gaps and socket counts since the last resetFrames()
  let frameGaps = [];
  let lastFrame = null;
  let windowStart = null;
  let wsBytes = 0;
  let wsMessages = 0;
  let wsBytesAll = 0;

  // the bytes of one message: binary frames are ArrayBuffers (or Blobs), text is counted by UTF-8 length
  const payloadBytes = (d) => {
    if (typeof d === "string") return new TextEncoder().encode(d).length;
    if (d instanceof Blob) return d.size;
    if (d && typeof d.byteLength === "number") return d.byteLength;
    return 0;
  };

  // count what the world sends. Wrapped before the client opens its socket, and the client
  // still gets every message: this only listens.
  const NativeWebSocket = window.WebSocket;
  window.WebSocket = class extends NativeWebSocket {
    constructor(...args) {
      super(...args);
      this.addEventListener("message", (e) => {
        const n = payloadBytes(e.data);
        wsMessages += 1;
        wsBytes += n;
        wsBytesAll += n;
      });
    }
  };

  const tick = (now) => {
    if (lastFrame !== null) frameGaps.push(now - lastFrame);
    lastFrame = now;
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);

  // what the page's callbacks hear (game/wasm.ts declares them; the client calls them)
  window.vox_status = (text) => {
    state.statuses.push([Math.round(performance.now()), text]);
    if (status) status.textContent = text;
  };
  window.vox_ready = () => {
    if (state.readyMs === null) state.readyMs = performance.now();
    if (status) status.textContent = "";
  };
  window.vox_error = (text) => {
    state.errors.push(String(text));
    if (status) status.textContent = String(text);
  };

  const round = (x) => (x === null || x === undefined || !Number.isFinite(x) ? null : Math.round(x * 100) / 100);
  const mb = (bytes) => (bytes === null ? null : round(bytes / (1024 * 1024)));

  // the value at fraction q of sorted xs (nearest rank); null when there are none
  const quantile = (sorted, q) => (sorted.length === 0 ? null : sorted[Math.min(sorted.length - 1, Math.ceil(q * sorted.length) - 1)]);

  async function describeAdapter() {
    if (!navigator.gpu) return { error: "navigator.gpu is missing" };
    try {
      const a = await navigator.gpu.requestAdapter();
      if (!a) return { error: "requestAdapter returned null" };
      const i = a.info || {};
      return { vendor: i.vendor || "", architecture: i.architecture || "", device: i.device || "", description: i.description || "" };
    } catch (e) {
      return { error: String(e) };
    }
  }

  async function run() {
    if (!world) {
      state.errors.push("no ?world= in the page address (a ws:// URL of a world)");
      return;
    }
    state.adapter = await describeAdapter();
    let client;
    try {
      client = await import("/pkg/vox_client.js");
      // the wasm-bindgen init resolves with the module's exports (memory included)
      const exports = await client.default();
      state.wasmMemory = exports && exports.memory ? exports.memory : null;
    } catch (e) {
      state.errors.push("loading the client: " + e);
      return;
    }
    state.loadMs = performance.now();
    // how big the wasm was on the wire (resource timing: the transfer size is 0 for a cache hit)
    const wasm = performance.getEntriesByType("resource").find((r) => r.name.endsWith("/pkg/vox_client_bg.wasm"));
    if (wasm) state.wasmDownloadBytes = wasm.encodedBodySize || wasm.decodedBodySize || null;
    // the same config the live view sends (game/wasm.ts loadClient), with watch on
    client.start(JSON.stringify({ base: location.origin, detail, canvas: "#view", url: world, watch: true }));
  }

  // the numbers so far; resetFrames() starts a new window (after the world is in and warm)
  window.stats = () => {
    const now = performance.now();
    const sorted = frameGaps.slice().sort((a, b) => a - b);
    const n = sorted.length;
    const total = sorted.reduce((s, x) => s + x, 0);
    const windowMs = windowStart === null ? null : now - windowStart;
    const heap = performance.memory ? performance.memory.usedJSHeapSize : null;
    return {
      world,
      detail,
      adapter: state.adapter,
      userAgent: navigator.userAgent,
      loadMs: round(state.loadMs),
      readyMs: round(state.readyMs),
      windowMs: round(windowMs),
      frames: n,
      fps: n > 0 && total > 0 ? round((n * 1000) / total) : null,
      frameMs: {
        p50: round(quantile(sorted, 0.5)),
        p95: round(quantile(sorted, 0.95)),
        max: n > 0 ? round(sorted[n - 1]) : null,
      },
      wasmMemoryMB: state.wasmMemory ? mb(state.wasmMemory.buffer.byteLength) : null,
      wasmDownloadMB: mb(state.wasmDownloadBytes),
      jsHeapMB: mb(heap),
      wsMessages,
      wsBytes,
      wsKBps: windowMs && windowMs > 0 ? round(wsBytes / 1024 / (windowMs / 1000)) : null,
      wsBytesSinceLoad: wsBytesAll,
      statuses: state.statuses.slice(-6),
      errors: state.errors.slice(),
    };
  };

  // start a new measurement window: frame gaps and socket counts from now on
  window.resetFrames = () => {
    frameGaps = [];
    lastFrame = null;
    wsBytes = 0;
    wsMessages = 0;
    windowStart = performance.now();
  };

  run();
})();
