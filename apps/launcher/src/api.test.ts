import { describe, expect, test } from "bun:test";
import { describeUpdate } from "./api";

describe("describeUpdate", () => {
  test("says the launcher is current when there is no update", () => {
    expect(describeUpdate(null)).toBe("The launcher is up to date.");
  });

  test("names the version on offer", () => {
    expect(describeUpdate({ version: "0.2.0", notes: null })).toBe("Launcher 0.2.0 is available.");
  });

  test("does not depend on the release notes", () => {
    expect(describeUpdate({ version: "0.2.0", notes: "fixes" })).toBe("Launcher 0.2.0 is available.");
  });
});
