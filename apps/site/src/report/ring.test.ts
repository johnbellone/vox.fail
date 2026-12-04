// The diagnostics ring (ring.ts): bounded by lines and bytes, each line scrubbed and cut.

import { beforeEach, expect, test } from "bun:test";
import { LINE_MAX, RING_BYTES, RING_LINES, clearDiagnostics, diagnosticLines, noteDiagnostic } from "./ring";

beforeEach(() => clearDiagnostics());

test("the ring keeps the last 64 lines", () => {
  for (let i = 0; i < 70; i++) noteDiagnostic("error", "boom", i);
  const kept = diagnosticLines();
  expect(kept.length).toBe(RING_LINES);
  expect(kept[0]).toMatch(/ error: boom 6$/);
  expect(kept.at(-1)).toMatch(/ error: boom 69$/);
});

test("the ring is also capped by bytes", () => {
  const big = "x".repeat(LINE_MAX);
  for (let i = 0; i < 60; i++) noteDiagnostic("warning", big);
  const bytes = diagnosticLines().reduce((n, l) => n + new TextEncoder().encode(l).length, 0);
  expect(bytes).toBeLessThanOrEqual(RING_BYTES);
  expect(diagnosticLines().length).toBeLessThan(RING_LINES);
});

test("a line is cut to its cap and keeps its level and time", () => {
  // not a run of hex digits (a run of 32 or more is a secret shape and is removed)
  noteDiagnostic("error", "z".repeat(5000));
  const [line] = diagnosticLines();
  expect(line).toMatch(/^\[\d{2}:\d{2}:\d{2}\.\d{3}\] error: z+$/);
  expect(line!.length).toBeLessThanOrEqual(LINE_MAX + 30);
});

test("secrets in a noted line are removed before it is kept", () => {
  noteDiagnostic("error", new Error("GET https://vox.fail/w/void/ws?ticket=abc123 failed"), "token=abc123");
  const [line] = diagnosticLines();
  expect(line).not.toContain("abc123");
  expect(line).toContain("token=[removed]");
});

test("a name at the start of a line is scrubbed even when the line breaks before it", () => {
  // the scrubber reads a colon pair at a line start; collapsing the break first would hide the name
  noteDiagnostic("error", "failed\npassword: hunter2");
  const [line] = diagnosticLines();
  expect(line).not.toContain("hunter2");
  expect(line).toContain("password: [removed]");
});

test("an empty line is not kept", () => {
  noteDiagnostic("error", "   ");
  expect(diagnosticLines()).toEqual([]);
});
