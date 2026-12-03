// Which installer the home page offers first: the visitor's own system, none on a phone.

import { describe, expect, test } from "bun:test";
import { detectPlatform, PLATFORMS } from "./Downloads";

describe("detectPlatform", () => {
  test("desktop systems", () => {
    expect(detectPlatform("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/140.0", "Win32")).toBe("windows");
    expect(detectPlatform("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15 Safari/605.1.15", "MacIntel")).toBe("macos");
    expect(detectPlatform("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0", "Linux x86_64")).toBe("linux");
  });

  test("phones and tablets get no installer, nor does an unknown system", () => {
    expect(detectPlatform("Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Mobile Safari/537.36")).toBeUndefined();
    expect(detectPlatform("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Mobile/15E148")).toBeUndefined();
    expect(detectPlatform("Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) Mobile/15E148")).toBeUndefined();
    expect(detectPlatform("curl/8.0")).toBeUndefined();
  });

  test("every button goes to the edge's stable /download/ address", () => {
    for (const p of Object.values(PLATFORMS)) expect(p.href).toMatch(/^\/download\/(windows|macos|linux)$/);
  });
});
