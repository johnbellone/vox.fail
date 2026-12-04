// What the Report form attaches when the reporter ticks "Attach diagnostics": the build of the
// running browser client (its wasm export), the graphics adapter as the browser exposes it (WebGPU,
// then WebGL2), the browser's brands and platform, the screen, the processors and the memory the
// browser reports, and the page's recent console lines (ring.ts). Every line goes through the
// scrubber (scrub.ts). No player data: no name, no position, no account. The form shows this exact
// text before it is sent.

import { clientBuildInfo } from "../game/wasm";
import { diagnosticLines } from "./ring";
import { scrub } from "./scrub";

/** The most characters the attached text may have; the form fits it into the report's description. */
export const DIAGNOSTICS_MAX = 2000;

/** The fields a WebGPU adapter's info has (the browser gives what it allows). */
export interface AdapterInfo {
  vendor?: string;
  architecture?: string;
  device?: string;
  description?: string;
}

interface GpuAdapter {
  info?: AdapterInfo;
  requestAdapterInfo?: () => Promise<AdapterInfo>;
}

interface Gpu {
  requestAdapter: () => Promise<GpuAdapter | null>;
}

/** The parts of `navigator` the browser lines read (a parameter, so the lines can be tested). */
export interface NavigatorFacts {
  hardwareConcurrency?: number;
  deviceMemory?: number;
  userAgentData?: {
    brands?: { brand: string; version: string }[];
    platform?: string;
    mobile?: boolean;
  };
}

/** One adapter's fields as a line; `no information` when the browser gives none. */
export function adapterText(info: AdapterInfo | undefined): string {
  const parts = [
    ["vendor", info?.vendor],
    ["architecture", info?.architecture],
    ["device", info?.device],
    ["description", info?.description],
  ]
    .filter((p): p is [string, string] => typeof p[1] === "string" && p[1] !== "")
    .map(([k, v]) => `${k} ${v}`);
  return parts.length ? parts.join(", ") : "no information";
}

const browserGpu = (): Gpu | undefined =>
  typeof navigator === "undefined" ? undefined : (navigator as Navigator & { gpu?: Gpu }).gpu;

/** The WebGPU adapter line: the browser's adapter info, or why there is none. */
export async function webgpuLine(gpu: Gpu | undefined = browserGpu()): Promise<string> {
  if (!gpu) return "WebGPU: not offered";
  try {
    const adapter = await gpu.requestAdapter();
    if (!adapter) return "WebGPU: no adapter";
    const info = adapter.info ?? (await adapter.requestAdapterInfo?.());
    return `WebGPU adapter: ${adapterText(info)}`;
  } catch {
    return "WebGPU: the adapter request failed";
  }
}

/**
 * The WebGL2 line: the unmasked vendor and renderer, where the browser allows them. The probe
 * canvas is thrown away at once (its context is released).
 */
export function webglLine(make: () => HTMLCanvasElement | undefined = () => document.createElement("canvas")): string {
  try {
    const gl = make()?.getContext("webgl2");
    if (!gl) return "WebGL2: not offered";
    const ext = gl.getExtension("WEBGL_debug_renderer_info");
    const vendor = ext ? gl.getParameter(ext.UNMASKED_VENDOR_WEBGL) : undefined;
    const renderer = ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : undefined;
    gl.getExtension("WEBGL_lose_context")?.loseContext();
    const shown = (v: unknown) => (typeof v === "string" && v !== "" ? v : "hidden by the browser");
    return `WebGL2: vendor ${shown(vendor)}, renderer ${shown(renderer)}`;
  } catch {
    return "WebGL2: not available";
  }
}

const browserScreen = () =>
  typeof screen === "undefined"
    ? { width: 0, height: 0, ratio: 1 }
    : { width: screen.width, height: screen.height, ratio: window.devicePixelRatio || 1 };

/** The browser's brands, platform, screen, processors and memory, one line each. */
export function browserLines(
  nav: NavigatorFacts = typeof navigator === "undefined" ? {} : (navigator as NavigatorFacts),
  screenSize: { width: number; height: number; ratio: number } = browserScreen(),
): string[] {
  const ua = nav.userAgentData;
  const brands = ua?.brands?.map((b) => `${b.brand} ${b.version}`).join(", ");
  const lines = [`Browser brands: ${brands || "not reported"}`];
  if (ua?.platform) lines.push(`Platform: ${ua.platform}`);
  lines.push(`Mobile: ${ua?.mobile === undefined ? "not reported" : ua.mobile ? "yes" : "no"}`);
  lines.push(`Screen: ${screenSize.width}×${screenSize.height} at ${Math.round(screenSize.ratio * 100) / 100}x`);
  lines.push(`Processors: ${nav.hardwareConcurrency ?? "not reported"}`);
  lines.push(`Memory: ${nav.deviceMemory === undefined ? "not reported" : `about ${nav.deviceMemory} GB`}`);
  return lines;
}

/** The running client's build line, or that no client runs on this page. */
export function clientLine(get: (() => string) | undefined = undefined): string {
  const b = clientBuildInfo(get);
  return b
    ? `Client build: version ${b.version}, commit ${b.commit}, protocol ${b.protocol}, ${b.target}, ${b.profile}`
    : "Client build: no browser client runs on this page";
}

/**
 * The diagnostics text, at most `cap` characters: the facts first, then the page's newest console
 * lines that still fit (oldest first among them). Every line is scrubbed except the build line: a
 * full commit id is a 40-character hex run, which the scrubber would remove. The preview shows this
 * text, and the report sends this text.
 */
export async function diagnosticsText(cap: number = DIAGNOSTICS_MAX, build: string = clientLine()): Promise<string> {
  const scrubbed = [...browserLines(), await webgpuLine(), webglLine()].map(scrub);
  const facts = [build, ...scrubbed];
  const head = facts.join("\n");
  const console = diagnosticLines().map(scrub);
  const note = "(older lines left out for length)";
  // room for the heading and, when lines are left out, the note
  let room = cap - head.length - "Console, oldest first:".length - note.length - 3;
  const kept: string[] = [];
  for (let i = console.length - 1; i >= 0; i--) {
    const line = console[i]!;
    if (line.length + 1 > room) break;
    room -= line.length + 1;
    kept.unshift(line);
  }
  const dropped = console.length - kept.length;
  const lines = [...facts];
  if (console.length === 0) lines.push("Console: no lines");
  else {
    lines.push("Console, oldest first:");
    if (dropped > 0) lines.push(note);
    lines.push(...kept);
  }
  return lines.join("\n").slice(0, cap);
}
