// The Report form's diagnostics (diagnostics.ts) and the client's build facts (wasm.ts).

import { beforeEach, expect, test } from "bun:test";
import { DIAGNOSTICS_MAX, adapterText, browserLines, clientLine, diagnosticsText, webglLine, webgpuLine } from "./diagnostics";
import { clientBuildInfo } from "../game/wasm";
import { clearDiagnostics, noteDiagnostic } from "./ring";
import { scrub } from "./scrub";
import { attachmentText } from "../components/ReportDialog";

beforeEach(() => clearDiagnostics());

test("the client's build facts are read only when they have the expected shape", () => {
  const good = '{"version":"0.4.0","commit":"abc123","protocol":17,"target":"wasm32-unknown-unknown","profile":"release"}';
  expect(clientBuildInfo(() => good)).toEqual({ version: "0.4.0", commit: "abc123", protocol: 17, target: "wasm32-unknown-unknown", profile: "release" });
  expect(clientBuildInfo(undefined)).toBeUndefined();
  expect(clientBuildInfo(() => "not json")).toBeUndefined();
  expect(clientBuildInfo(() => '{"version":"0.4.0","commit":"x","protocol":"17","target":"t","profile":"p"}')).toBeUndefined();
  expect(clientLine(() => good)).toBe("Client build: version 0.4.0, commit abc123, protocol 17, wasm32-unknown-unknown, release");
  expect(clientLine(undefined)).toBe("Client build: no browser client runs on this page");
});

test("the adapter's fields are written as the browser gives them", () => {
  expect(adapterText({ vendor: "intel", architecture: "xe-2lpg", device: "", description: "Arc" })).toBe(
    "vendor intel, architecture xe-2lpg, description Arc",
  );
  expect(adapterText(undefined)).toBe("no information");
});

test("WebGPU says why there is no adapter", async () => {
  expect(await webgpuLine(undefined)).toBe("WebGPU: not offered");
  expect(await webgpuLine({ requestAdapter: async () => null })).toBe("WebGPU: no adapter");
  expect(await webgpuLine({ requestAdapter: async () => Promise.reject(new Error("blocked")) })).toBe("WebGPU: the adapter request failed");
  expect(await webgpuLine({ requestAdapter: async () => ({ info: { vendor: "nvidia", device: "rtx" } }) })).toBe(
    "WebGPU adapter: vendor nvidia, device rtx",
  );
  // older browsers give the info through requestAdapterInfo
  expect(await webgpuLine({ requestAdapter: async () => ({ requestAdapterInfo: async () => ({ vendor: "amd" }) }) })).toBe(
    "WebGPU adapter: vendor amd",
  );
});

test("WebGL2 reports the unmasked renderer, or that it is not offered", () => {
  expect(webglLine(() => undefined)).toBe("WebGL2: not offered");
  const gl = {
    getExtension: (name: string) => (name === "WEBGL_debug_renderer_info" ? { UNMASKED_VENDOR_WEBGL: 1, UNMASKED_RENDERER_WEBGL: 2 } : null),
    getParameter: (p: number) => (p === 1 ? "ACME" : "Rasteriser 9"),
  };
  const canvas = { getContext: () => gl } as unknown as HTMLCanvasElement;
  expect(webglLine(() => canvas)).toBe("WebGL2: vendor ACME, renderer Rasteriser 9");
});

test("the browser lines give brands, platform, screen, processors and memory", () => {
  const lines = browserLines(
    { hardwareConcurrency: 8, deviceMemory: 8, userAgentData: { brands: [{ brand: "Chromium", version: "124" }], platform: "Linux", mobile: false } },
    { width: 1920, height: 1080, ratio: 1.25 },
  );
  expect(lines).toEqual([
    "Browser brands: Chromium 124",
    "Platform: Linux",
    "Mobile: no",
    "Screen: 1920×1080 at 1.25x",
    "Processors: 8",
    "Memory: about 8 GB",
  ]);
  expect(browserLines({}, { width: 1, height: 1, ratio: 1 })).toContain("Memory: not reported");
});

test("the diagnostics text is scrubbed and kept within its cap, newest console lines first", async () => {
  for (let i = 0; i < 64; i++) noteDiagnostic("error", `line ${i} from 203.0.113.${i} with password=hunter2 ${"y".repeat(400)}`);
  const text = await diagnosticsText(1500);
  expect(text.length).toBeLessThanOrEqual(1500);
  expect(text).not.toContain("203.0.113");
  expect(text).not.toContain("hunter2");
  expect(text).toContain("older lines left out");
  expect(text).toContain("line 63 ");
  expect(text).not.toContain("line 0 ");
});

test("a full 40-character commit id survives in the build line (the scrubber would remove it)", async () => {
  const sha = "0123456789abcdef0123456789abcdef01234567";
  const build = JSON.stringify({ version: "0.4.0", commit: sha, protocol: 17, target: "wasm32-unknown-unknown", profile: "release" });
  expect(scrub(sha)).toBe("[removed]");
  const text = await diagnosticsText(DIAGNOSTICS_MAX, clientLine(() => build));
  expect(text).toContain(`commit ${sha}`);
});

test("with no console lines the text says so, and the default cap holds", async () => {
  const text = await diagnosticsText();
  expect(text).toContain("Console: no lines");
  expect(text.length).toBeLessThanOrEqual(DIAGNOSTICS_MAX);
});

test("the attachment follows the reporter's words, fenced as text", () => {
  const block = attachmentText("Platform: Linux");
  expect(block).toBe("\n\nDiagnostics (from the reporter's browser):\n```text\nPlatform: Linux\n```");
});
