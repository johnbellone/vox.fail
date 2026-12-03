// The live view's decision: what the front page's list says, and whether the visitor asked.

import { describe, expect, test } from "bun:test";
import type { WorldEntry, Worlds } from "../api/types";
import { shouldWatch, watchTarget } from "./LiveWorld";

const limbo: WorldEntry = { id: "limbo", name: "Limbo", url: "/w/limbo/ws" };
const list: Worlds = {
  worlds: [limbo, { id: "yard", name: "The Yard", url: "/w/yard/ws" }],
  downloads: [],
};

describe("the live view", () => {
  test("it watches the first world the list names, but not Limbo", () => {
    expect(watchTarget(list)?.id).toBe("yard");
    expect(watchTarget({ worlds: [limbo] })?.id).toBe("limbo");
    expect(watchTarget({ worlds: [] })).toBeUndefined();
    expect(watchTarget(undefined)).toBeUndefined();
  });

  test("the page view alone never starts it, however many worlds there are", () => {
    expect(shouldWatch(list, false, false)).toBe(false);
    expect(shouldWatch(undefined, false, false)).toBe(false);
  });

  test("a click starts it in a showing tab, once there's a world to watch", () => {
    expect(shouldWatch(list, true, false)).toBe(true);
    expect(shouldWatch({ worlds: [] }, true, false)).toBe(false);
    expect(shouldWatch(undefined, true, false)).toBe(false);
  });

  test("a hidden tab doesn't start it, asked or not", () => {
    expect(shouldWatch(list, true, true)).toBe(false);
    expect(shouldWatch(list, false, true)).toBe(false);
  });
});
