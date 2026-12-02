// The launcher's sign-in link: each part checked, and the way back built from the port alone.

import { expect, test } from "bun:test";
import { forgetLink, needsCharacter, parseLink, pendingLink, redirectUrl, rememberLink, type LinkStore } from "./link";

const STATE = "abcdefghijklmnop"; // 16 characters, the least allowed
const CHALLENGE = "A".repeat(43);
const KEY = "vox.launcherLink";
const T0 = 1_700_000_000_000;
const MINUTE = 60_000;

/** An in-memory stand-in for sessionStorage (Bun has none). */
class Memory implements LinkStore {
  items = new Map<string, string>();
  getItem(k: string): string | null {
    return this.items.get(k) ?? null;
  }
  setItem(k: string, v: string): void {
    this.items.set(k, String(v));
  }
  removeItem(k: string): void {
    this.items.delete(k);
  }
}

/** A query string with the good parts, one of them replaced or dropped. */
function query(over: Record<string, string | null> = {}): string {
  const parts: Record<string, string> = { port: "7000", state: STATE, challenge: CHALLENGE, device: "Sam's PC" };
  for (const [k, v] of Object.entries(over)) {
    if (v === null) delete parts[k];
    else parts[k] = v;
  }
  return "?" + new URLSearchParams(parts).toString();
}

test("a good link is read", () => {
  expect(parseLink(query())).toEqual({ port: 7000, state: STATE, challenge: CHALLENGE, device: "Sam's PC" });
});

test("the port is an integer from 1024 to 65535", () => {
  expect(parseLink(query({ port: "1024" }))?.port).toBe(1024);
  expect(parseLink(query({ port: "65535" }))?.port).toBe(65535);
  for (const bad of ["1023", "0", "65536", "-1", "1e3", "8080.5", " 8080", "", "99999"]) {
    expect(parseLink(query({ port: bad }))).toBeUndefined();
  }
});

test("a hostile port is refused, not read as a host", () => {
  expect(parseLink(query({ port: "80@evil.com" }))).toBeUndefined();
  expect(parseLink(query({ port: "7000/../../x" }))).toBeUndefined();
  expect(parseLink(query({ port: "7000#evil.com" }))).toBeUndefined();
});

test("a missing port is refused", () => {
  expect(parseLink(query({ port: null }))).toBeUndefined();
});

test("the state is 16 to 128 of letters, digits, _ and -", () => {
  expect(parseLink(query({ state: "a".repeat(128) }))?.state).toBe("a".repeat(128));
  for (const bad of ["a".repeat(15), "a".repeat(129), "abc.def/ghijklmnop", "abcdefghijklmnop=", "abcdefghijklmno p", ""]) {
    expect(parseLink(query({ state: bad }))).toBeUndefined();
  }
  expect(parseLink(query({ state: null }))).toBeUndefined();
});

test("the challenge is exactly 43 of letters, digits, _ and -", () => {
  for (const bad of ["A".repeat(42), "A".repeat(44), "A".repeat(42) + "+", "A".repeat(42) + "=", ""]) {
    expect(parseLink(query({ challenge: bad }))).toBeUndefined();
  }
  expect(parseLink(query({ challenge: null }))).toBeUndefined();
});

test("the device is 1 to 64 printable characters, trimmed, control characters dropped", () => {
  expect(parseLink(query({ device: "  Sam\n " }))?.device).toBe("Sam");
  expect(parseLink(query({ device: "a".repeat(64) }))?.device).toBe("a".repeat(64));
  expect(parseLink(query({ device: "a".repeat(65) }))).toBeUndefined();
  expect(parseLink(query({ device: "   " }))).toBeUndefined();
  expect(parseLink(query({ device: "\u0007\u0000" }))).toBeUndefined();
  expect(parseLink(query({ device: null }))).toBeUndefined();
});

test("the length of the device counts characters, not UTF-16 units", () => {
  // 64 emoji: 128 UTF-16 units, still 64 characters
  expect(parseLink(query({ device: "😀".repeat(64) }))?.device).toBe("😀".repeat(64));
  expect(parseLink(query({ device: "😀".repeat(65) }))).toBeUndefined();
});

test("the redirect is exactly the loopback address, the code and the state", () => {
  const link = parseLink(query());
  expect(link).toBeDefined();
  expect(redirectUrl(link!, "f00ba4")).toBe(`http://127.0.0.1:7000/cb?code=f00ba4&state=${STATE}`);
});

test("the redirect encodes the code", () => {
  const link = parseLink(query());
  expect(redirectUrl(link!, "a b&c")).toBe(`http://127.0.0.1:7000/cb?code=a%20b%26c&state=${STATE}`);
});

test("no host from the query reaches the redirect", () => {
  const link = parseLink(query({ device: "evil.com" }));
  expect(redirectUrl(link!, "code").startsWith("http://127.0.0.1:7000/cb?")).toBe(true);
});

// The path a remembered link comes back as, for the default query above (device "Sam's PC").
const BACK = `/launcher?port=7000&state=${STATE}&challenge=${CHALLENGE}&device=Sam%27s+PC`;

test("a remembered link comes back as /launcher with its parts", () => {
  const s = new Memory();
  expect(rememberLink(query(), s, T0)).toBe(true);
  expect(pendingLink(s, T0 + MINUTE)).toBe(BACK);
});

test("a link that does not parse is not remembered", () => {
  const s = new Memory();
  expect(rememberLink(query({ port: "80" }), s, T0)).toBe(false);
  expect(s.getItem(KEY)).toBeNull();
  expect(pendingLink(s, T0)).toBeNull();
});

test("a remembered link expires after ten minutes", () => {
  const s = new Memory();
  rememberLink(query(), s, T0);
  expect(pendingLink(s, T0 + 10 * MINUTE - 1)).toBe(BACK);
  expect(pendingLink(s, T0 + 10 * MINUTE)).toBeNull();
  expect(s.getItem(KEY)).toBeNull();
});

test("a tampered stored value is refused and cleared", () => {
  const bad = [
    "not json",
    "[]",
    "null",
    JSON.stringify({ query: query({ port: "80@evil.com" }), at: T0 }),
    JSON.stringify({ query: query(), at: "soon" }),
    JSON.stringify({ query: query() }),
    JSON.stringify({ query: query(), at: T0 + MINUTE }),
    JSON.stringify({ query: 5, at: T0 }),
  ];
  for (const raw of bad) {
    const s = new Memory();
    s.setItem(KEY, raw);
    expect(pendingLink(s, T0)).toBeNull();
    expect(s.getItem(KEY)).toBeNull();
  }
});

test("the path is rebuilt from the parts, never copied from storage", () => {
  const s = new Memory();
  s.setItem(KEY, JSON.stringify({ query: query() + "&host=evil.com&next=//evil.com", at: T0 }));
  expect(pendingLink(s, T0)).toBe(BACK);
  const raw = `?port=7000&state=${STATE}&challenge=${CHALLENGE}&device=%20Sam%0A%20`;
  s.setItem(KEY, JSON.stringify({ query: raw, at: T0 }));
  expect(pendingLink(s, T0)).toBe(`/launcher?port=7000&state=${STATE}&challenge=${CHALLENGE}&device=Sam`);
});

test("forgetLink clears the remembered link", () => {
  const s = new Memory();
  rememberLink(query(), s, T0);
  forgetLink(s);
  expect(pendingLink(s, T0)).toBeNull();
});

test("without storage nothing is remembered and nothing breaks", () => {
  expect(rememberLink(query(), undefined, T0)).toBe(false);
  expect(pendingLink(undefined, T0)).toBeNull();
  expect(() => forgetLink(undefined)).not.toThrow();
});

test("an account with a name and no character needs one first", () => {
  expect(needsCharacter({ name: "Sam" })).toBe(true);
  expect(needsCharacter({ name: "Sam", character: null })).toBe(true);
  expect(needsCharacter({ name: "Sam", character: { id: "x" } })).toBe(false);
  // signed out is a different step: sign in comes first
  expect(needsCharacter({})).toBe(false);
});
