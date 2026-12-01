// The launch link: the characters the client takes, and the length it takes at most.

import { expect, test } from "bun:test";
import { launchUrl } from "./launchUrl";

test("a token gives a vox://login link", () => {
  expect(launchUrl("v1.abc_-~.def")).toBe("vox://login/v1.abc_-~.def");
});

test("a token with characters the client refuses gives no link", () => {
  for (const bad of ["", "v1.a b", "v1.a%20b", "v1.a/b", "v1.a?b=1", "v1.a&b", "v1.a\n", "v1.äb"]) {
    expect(launchUrl(bad)).toBeNull();
  }
});

test("the length cap is 4096 characters", () => {
  const atCap = `v1.${"a".repeat(4093)}`;
  expect(atCap.length).toBe(4096);
  expect(launchUrl(atCap)).toBe(`vox://login/${atCap}`);
  expect(launchUrl(`${atCap}a`)).toBeNull();
});
