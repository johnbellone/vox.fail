// What a report carries about its page: no secrets from the address, a bounded list of errors.

import { expect, test } from "bun:test";
import { contextLines } from "../components/ReportDialog";
import { KINDS, captureErrors, clearErrors, reportFromSearch, supportFromSearch, scrubText, setPositionSource, collectContext, kindInfo, noteError, recentErrors, safePage, setPageContext } from "./context";

test("the address loses its host and anything secret", () => {
  expect(safePage("https://vox.fail/play?world=The%20Yard")).toBe("/play?world=The+Yard");
  expect(safePage("https://vox.fail/auth/discord/return?code=abc&state=xyz")).toBe(
    "/auth/discord/return?code=[removed]&state=[removed]",
  );
  expect(safePage("https://vox.fail/x?TOKEN=1&ticket=2&ok=3")).toBe("/x?TOKEN=[removed]&ticket=[removed]&ok=3");
  expect(safePage("https://vox.fail/")).toBe("/");
  expect(safePage("https://vox.fail/x?access_token=1&api_key=2&world=yard")).toBe(
    "/x?access_token=[removed]&api_key=[removed]&world=yard",
  );
});

test("secrets quoted in errors are removed too", () => {
  clearErrors();
  noteError("GET https://vox.fail/w/void/ws?ticket=abc123&x=1 failed");
  expect(recentErrors()[0]).toBe("GET https://vox.fail/w/void/ws?ticket=[removed]&x=1 failed");
  expect(scrubText("id_token=eyJ.a.b done")).toBe("id_token=[removed] done");
  clearErrors();
});

test("errors are kept short and only the last twenty", () => {
  clearErrors();
  for (let i = 0; i < 30; i++) noteError("boom", i);
  const kept = recentErrors();
  expect(kept.length).toBe(20);
  expect(kept[0]).toBe("boom 10");
  expect(kept[19]).toBe("boom 29");
  clearErrors();
  noteError(new TypeError("x is undefined"));
  noteError("a".repeat(1000));
  expect(recentErrors()[0]).toBe("TypeError: x is undefined");
  expect(recentErrors()[1]!.length).toBe(300);
  noteError("   ");
  expect(recentErrors().length).toBe(2);
  clearErrors();
});

test("the context names the world the page set, and the preview shows it", () => {
  clearErrors();
  setPageContext({ world: "The Yard (yard)" });
  const c = collectContext();
  expect(c.world).toBe("The Yard (yard)");
  expect(c.errors).toEqual([]);
  expect(Date.parse(c.time)).not.toBeNaN();
  const lines = contextLines(c, { name: "Sam" });
  expect(lines).toContain("World: The Yard (yard)");
  expect(lines).toContain("Reported by: Sam");
  expect(contextLines(c, undefined).some((l) => l.startsWith("Reported by"))).toBe(false);
  setPageContext({});
  expect(collectContext().world).toBeUndefined();
});

test("the player's position goes with it when the client gives one", () => {
  expect(collectContext().position).toBeUndefined(); // no client running
  setPositionSource(() => ({ x: 12.34, y: -5, z: 100 }));
  const c = collectContext();
  expect(c.position).toEqual({ x: 12.34, y: -5, z: 100 });
  expect(contextLines(c, undefined)).toContain("Position: 12.3, -5.0, 100.0 (blocks)");
  setPositionSource(() => undefined);
  expect(collectContext().position).toBeUndefined();
});

test("every kind has its prompts, and unknown kinds fall back to a bug", () => {
  expect(KINDS.map((k) => k.value)).toEqual(["bug", "enhancement", "avatar", "prop"]);
  expect(kindInfo("avatar").prompts.map((p) => p.key)).toEqual(["creature", "look"]);
  expect(kindInfo("nope" as never).value).toBe("bug");
});

test("a link asks for the report form with ?report=<kind>", () => {
  expect(reportFromSearch("?report=bug")).toBe("bug");
  expect(reportFromSearch("?world=yard&report=prop")).toBe("prop");
  expect(reportFromSearch("?report=nonsense")).toBeNull();
  expect(reportFromSearch("")).toBeNull();
});

test("a link names a support bundle with ?support=<id>, only when the id has the server's shape", () => {
  expect(supportFromSearch("?report=bug&support=S-ABCDEFGH")).toBe("S-ABCDEFGH");
  expect(supportFromSearch("?support=S-23456789")).toBe("S-23456789");
  expect(supportFromSearch("?support=S-abcdefgh")).toBeNull();
  expect(supportFromSearch("?support=S-ABCDEFGI")).toBeNull();
  expect(supportFromSearch("?support=S-ABCDEFG")).toBeNull();
  expect(supportFromSearch("?support=%3Cscript%3E")).toBeNull();
  expect(supportFromSearch("?report=bug")).toBeNull();
});

test("a console call still logs when its line cannot be noted", () => {
  // a null-prototype object that refers to itself: JSON.stringify and String both throw on it
  const cyclic: Record<string, unknown> = Object.create(null);
  cyclic.self = cyclic;
  const saved = { error: console.error, warn: console.warn };
  const calls: unknown[][] = [];
  const stub = (...args: unknown[]) => void calls.push(args);
  (globalThis as unknown as { window?: unknown }).window = { addEventListener: () => {} };
  console.error = stub;
  console.warn = stub;
  try {
    captureErrors();
    expect(() => console.error("bad", cyclic)).not.toThrow();
    expect(calls.at(-1)).toEqual(["bad", cyclic]);
    expect(() => console.warn(cyclic)).not.toThrow();
    expect(calls.at(-1)).toEqual([cyclic]);
  } finally {
    console.error = saved.error;
    console.warn = saved.warn;
    delete (globalThis as unknown as { window?: unknown }).window;
  }
});
