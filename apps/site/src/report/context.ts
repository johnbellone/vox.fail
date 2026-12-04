// What a report says about where it came from: the page, the browser, the screen, the time, the
// site's build, the world being played or edited (and where the player stands in it), and the
// page's last errors. Collected here, shown
// to the reporter before sending, and checked again by the directory (POST /api/report), which
// adds the reporter's name itself when they agree. Nothing here identifies a person: no account
// id, no address; secrets in the address (sign-in codes, tickets) are cut out.

import { playerPosition } from "../game/wasm";
import { noteDiagnostic } from "./ring";

declare const __VOX_BUILD__: string | undefined;

export type ReportKind = "bug" | "enhancement" | "avatar" | "prop";

export interface Prompt {
  /** the field's name in the request (the directory knows the same names per kind) */
  key: string;
  label: string;
  placeholder: string;
}

export interface KindInfo {
  value: ReportKind;
  label: string;
  /** what the main text is asked as */
  describe: string;
  prompts: Prompt[];
}

export const KINDS: KindInfo[] = [
  {
    value: "bug",
    label: "Something's wrong",
    describe: "What happened?",
    prompts: [
      { key: "steps", label: "How to make it happen", placeholder: "1. Went to the yard\n2. Placed a block on the fence\n3. …" },
      { key: "expected", label: "What you expected", placeholder: "The block to stay" },
      { key: "actual", label: "What happened instead", placeholder: "It vanished a second later" },
    ],
  },
  {
    value: "enhancement",
    label: "An idea",
    describe: "What would you like?",
    prompts: [{ key: "why", label: "What it would let you do", placeholder: "So my friends can find my house" }],
  },
  {
    value: "avatar",
    label: "A new avatar",
    describe: "Anything else about it",
    prompts: [
      { key: "creature", label: "Which animal or creature", placeholder: "A red panda" },
      { key: "look", label: "How it should look", placeholder: "Rust-red coat, striped tail, small round ears" },
    ],
  },
  {
    value: "prop",
    label: "A new prop",
    describe: "Anything else about it",
    prompts: [
      { key: "what", label: "What it is", placeholder: "A street lamp that turns on at night" },
      { key: "where", label: "Where it would go", placeholder: "The yard, along the paths" },
    ],
  },
];

/**
 * The kind a link asks the form to open with: `?report=bug` (also `enhancement`, `avatar`,
 * `prop`). Null if the address does not ask for the form. The launcher's "Report this" button
 * opens `/?report=bug` in the browser.
 */
export function reportFromSearch(search: string): ReportKind | null {
  const value = new URLSearchParams(search).get("report");
  return KINDS.find((k) => k.value === value)?.value ?? null;
}

/**
 * The support bundle a link names (`?support=S-XXXXXXXX`), when it is one the server makes: the
 * launcher's and the game's "Send" open the form this way with the id of the bundle they sent. The
 * id is only a name for the report's issue line; the bundle itself is private (docs/help/privacy.md).
 */
export function supportFromSearch(search: string): string | null {
  const value = new URLSearchParams(search).get("support") ?? "";
  return /^S-[0-9A-HJKMNP-TV-Z]{8}$/.test(value) ? value : null;
}

export const kindInfo = (k: ReportKind): KindInfo => KINDS.find((i) => i.value === k) ?? KINDS[0]!;

export interface ReportContext {
  page: string;
  browser: string;
  screen: string;
  time: string;
  build?: string;
  world?: string;
  /** where the player stands, in blocks (from the running client) */
  position?: { x: number; y: number; z: number };
  errors: string[];
}

// the directory's limits (bins/vox-directory/src/reports.rs) are the ones that count; these keep
// what's shown in the preview the same as what will arrive
const MAX_ERRORS = 20;
const MAX_ERROR_LEN = 300;
const MAX_FIELD = 300;

/** Address parameters that may carry something secret: never sent, whatever their value. */
const SECRET = /token|ticket|code|state|key|pass|secret|session|auth|sig/i;

/** The same inside free text (errors often quote addresses): `token=abc` → `token=[removed]`. */
export function scrubText(s: string): string {
  return s.replace(/\b([\w-]*(?:token|ticket|code|state|key|pass|secret|session|auth|sig)[\w-]*)=[^\s&"'#]+/gi, "$1=[removed]");
}

/** The page's address without the host and without anything secret in its query. */
export function safePage(href: string): string {
  let u: URL;
  try {
    u = new URL(href, "https://vox.invalid");
  } catch {
    return "";
  }
  const kept = new URLSearchParams();
  for (const [k, v] of u.searchParams) kept.append(k, SECRET.test(k) ? "[removed]" : v);
  const q = kept.toString();
  return (u.pathname + (q ? `?${q.replace(/%5Bremoved%5D/g, "[removed]")}` : "")).slice(0, MAX_FIELD);
}

// ---- the page's recent errors, kept from the moment the shell starts

const errors: string[] = [];
let capturing = false;

const describe = (v: unknown): string => {
  if (v instanceof Error) return `${v.name}: ${v.message}`;
  if (typeof v === "string") return v;
  try {
    return JSON.stringify(v) ?? String(v);
  } catch {
    return String(v);
  }
};

/** Remember an error (the last `MAX_ERRORS`, each cut short). */
export function noteError(...parts: unknown[]): void {
  const line = scrubText(parts.map(describe).join(" ").replace(/\s+/g, " ").trim()).slice(0, MAX_ERROR_LEN);
  if (!line) return;
  errors.push(line);
  if (errors.length > MAX_ERRORS) errors.splice(0, errors.length - MAX_ERRORS);
}

export const recentErrors = (): string[] => [...errors];

/** For tests: forget what was noted. */
export const clearErrors = () => void errors.splice(0);

/**
 * Start keeping console errors, uncaught errors and unhandled rejections (once per page). The same
 * lines also go to the diagnostics ring (ring.ts), which a report attaches only when asked. The
 * browser client's panic text reaches the page this way too: its panic hook writes to the console.
 */
export function captureErrors(): void {
  if (capturing || typeof window === "undefined") return;
  capturing = true;
  const error = console.error.bind(console);
  console.error = (...args: unknown[]) => {
    quietly(() => noteError(...args));
    quietly(() => noteDiagnostic("error", ...args));
    error(...args);
  };
  const warn = console.warn.bind(console);
  console.warn = (...args: unknown[]) => {
    quietly(() => noteDiagnostic("warning", ...args));
    warn(...args);
  };
  window.addEventListener("error", (e) => {
    quietly(() => noteError(e.error ?? e.message));
    quietly(() => noteDiagnostic("error", e.error ?? e.message));
  });
  window.addEventListener("unhandledrejection", (e) => {
    quietly(() => noteError("unhandled:", e.reason));
    quietly(() => noteDiagnostic("error", "unhandled:", e.reason));
  });
}

/**
 * Runs a note and drops it if it throws (a value that will not describe itself). The page's own log
 * call must still run after it: a logging hook that throws would hide the very error it was logging.
 */
const quietly = (note: () => void): void => {
  try {
    note();
  } catch {
    // the line is dropped; the caller's log still runs
  }
};

// ---- what the page itself knows (the world on /play and /edit)

let pageContext: { world?: string } = {};

/** Pages say which world they show, for reports sent from them. */
export function setPageContext(c: { world?: string }): void {
  pageContext = { ...c };
}

// the running client's answer; a test may stand in for it
let position: () => ReportContext["position"] = () => playerPosition();

/** For tests: where the player is said to stand. */
export const setPositionSource = (f: () => ReportContext["position"]) => void (position = f);

const build = (): string | undefined => (typeof __VOX_BUILD__ === "string" && __VOX_BUILD__ ? __VOX_BUILD__ : undefined);

/** Everything a report carries about where it was sent from, as of now. */
export function collectContext(): ReportContext {
  const ctx: ReportContext = {
    page: typeof location === "undefined" ? "" : safePage(location.href),
    browser: typeof navigator === "undefined" ? "" : navigator.userAgent.slice(0, MAX_FIELD),
    screen:
      typeof window === "undefined"
        ? ""
        : `${window.innerWidth}×${window.innerHeight} at ${Math.round((window.devicePixelRatio || 1) * 100) / 100}x`,
    time: new Date().toISOString(),
    errors: recentErrors(),
  };
  const b = build();
  if (b) ctx.build = b;
  if (pageContext.world) ctx.world = pageContext.world.slice(0, 80);
  const at = position();
  if (at) ctx.position = at;
  return ctx;
}
