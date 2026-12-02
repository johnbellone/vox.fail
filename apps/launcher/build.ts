// Builds the launcher's page into dist/, which the Tauri app loads (frontendDist in
// bins/vox-launcher/tauri.conf.json). Run it before `cargo build`: generate_context! reads dist/.
//
//   bun run build            once
//   bun run build --watch    again on every change

import { rm } from "node:fs/promises";
import { watch as watchDir } from "node:fs";
import path from "node:path";

const root = import.meta.dir;
const out = path.join(root, "dist");
const entry = path.join(root, "src/index.html");

async function build() {
  const started = performance.now();
  await rm(out, { recursive: true, force: true });
  const result = await Bun.build({
    entrypoints: [entry],
    outdir: out,
    minify: true,
    sourcemap: "linked",
    naming: { entry: "[name].[ext]", chunk: "chunks/[name]-[hash].[ext]", asset: "static/[name]-[hash].[ext]" },
    define: { "process.env.NODE_ENV": JSON.stringify("production") },
  });
  if (!result.success) {
    for (const log of result.logs) console.error(log);
    return false;
  }
  console.log(`built the launcher page into dist/ in ${Math.round(performance.now() - started)} ms`);
  return true;
}

const ok = await build();
if (process.argv.includes("--watch")) {
  let timer: Timer | undefined;
  watchDir(path.join(root, "src"), { recursive: true }, () => {
    clearTimeout(timer);
    timer = setTimeout(() => void build(), 100);
  });
  console.log("watching src/ …");
} else if (!ok) {
  process.exit(1);
}
