// The alpha banner shows until dismissed, for that session only, and goes with one switch.

import { expect, test } from "bun:test";
import { bannerShown, dismissBanner, type Store } from "./alpha";

const memory = (): Store => {
  const m = new Map<string, string>();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => void m.set(k, v) };
};

test("shown until dismissed, then hidden for the session", () => {
  const s = memory();
  expect(bannerShown(s, true)).toBe(true);
  dismissBanner(s);
  expect(bannerShown(s, true)).toBe(false);
  // a new session (fresh storage) shows it again
  expect(bannerShown(memory(), true)).toBe(true);
});

test("the switch turns it off everywhere", () => {
  expect(bannerShown(memory(), false)).toBe(false);
});

test("storage that refuses or is missing still shows the banner", () => {
  const broken: Store = {
    getItem: () => {
      throw new Error("denied");
    },
    setItem: () => {
      throw new Error("denied");
    },
  };
  expect(bannerShown(broken, true)).toBe(true);
  expect(() => dismissBanner(broken)).not.toThrow();
  expect(bannerShown(undefined, true)).toBe(true);
});
