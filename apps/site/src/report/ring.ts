// The page's diagnostics ring: the last console errors and warnings (and the browser client's
// uncaught errors) kept for a report that asks for diagnostics. Each line is scrubbed (scrub.ts)
// and cut short when it is noted, and the ring is capped by line count and by bytes, so it stays a
// few kilobytes whatever the page does. Nothing is sent from here: the Report form attaches it
// only when the reporter ticks "Attach diagnostics", and shows the text first.

import { scrub } from "./scrub";

/** The most lines kept, and the most bytes (UTF-8) of them. */
export const RING_LINES = 64;
export const RING_BYTES = 32 * 1024;
/** The most characters of one line, after scrubbing. */
export const LINE_MAX = 500;

export type Level = "error" | "warning";

interface Line {
  text: string;
  bytes: number;
}

const lines: Line[] = [];
let total = 0;
const encoder = new TextEncoder();

// the same description of a logged value as context.ts gives its error list
const describe = (v: unknown): string => {
  if (v instanceof Error) return `${v.name}: ${v.message}`;
  if (typeof v === "string") return v;
  try {
    return JSON.stringify(v) ?? String(v);
  } catch {
    return String(v);
  }
};

/** Notes one console line (or uncaught error) of this page, with its time. */
export function noteDiagnostic(level: Level, ...parts: unknown[]): void {
  // scrub before cutting, so a secret is never cut to a half that shows; the raw text is bounded first.
  // Scrub before collapsing the whitespace too: the scrubber reads a name at the start of a line, and
  // a line break is what makes it one.
  const raw = parts.map(describe).join(" ").slice(0, LINE_MAX * 8);
  const body = scrub(raw).replace(/\s+/g, " ").trim().slice(0, LINE_MAX);
  if (!body) return;
  const stamp = new Date().toISOString().slice(11, 23);
  const text = `[${stamp}] ${level}: ${body}`;
  const bytes = encoder.encode(text).length;
  lines.push({ text, bytes });
  total += bytes;
  while (lines.length > RING_LINES || total > RING_BYTES) {
    total -= lines.shift()?.bytes ?? 0;
  }
}

/** The kept lines, oldest first. */
export const diagnosticLines = (): string[] => lines.map((l) => l.text);

/** For tests: forget what was noted. */
export function clearDiagnostics(): void {
  lines.splice(0);
  total = 0;
}
