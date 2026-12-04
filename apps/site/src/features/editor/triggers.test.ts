import { describe, expect, test } from "bun:test";
import { type Trigger, triggerProblem } from "../../game/editor";
import { newTriggerForm, triggerFormOf, triggerOf, withCorner, wholeNumber } from "./triggers";

const HASH = "0102030405060708090a0b0c0d0e0f10";

/** A box trigger that passes every check. */
function box(over: Partial<Trigger> = {}): Trigger {
  return {
    name: "gate",
    watch: { Box: { min: [0, 0, 0], max: [3, 1, 3] } },
    on: ["Enter", "Leave"],
    script: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    func: "on_enter",
    params: '{"door":"north"}',
    owner: null,
    enabled: true,
    off: null,
    ...over,
  };
}

describe("trigger checks (the bridge's caps)", () => {
  test("a valid box, timer and channel trigger pass", () => {
    expect(triggerProblem(box())).toBeNull();
    expect(triggerProblem(box({ watch: { Timer: { every_s: 3600 } }, on: ["Tick"] }))).toBeNull();
    expect(triggerProblem(box({ watch: { Channel: { channel: 65535 } }, on: ["Signal"] }))).toBeNull();
  });

  test("a name is at most 32 characters, with no control characters", () => {
    expect(triggerProblem(box({ name: "a".repeat(32) }))).toBeNull();
    expect(triggerProblem(box({ name: "a".repeat(33) }))).not.toBeNull();
    expect(triggerProblem(box({ name: "a\tb" }))).not.toBeNull();
  });

  test("the function name is a Luau name of at most 32 characters", () => {
    expect(triggerProblem(box({ func: "_a1" }))).toBeNull();
    expect(triggerProblem(box({ func: "1abc" }))).not.toBeNull();
    expect(triggerProblem(box({ func: "a-b" }))).not.toBeNull();
    expect(triggerProblem(box({ func: "" }))).not.toBeNull();
    expect(triggerProblem(box({ func: "a".repeat(33) }))).not.toBeNull();
  });

  test("the parameters are a JSON object of at most 4096 bytes nested at most 8 deep", () => {
    expect(triggerProblem(box({ params: "[]" }))).not.toBeNull();
    expect(triggerProblem(box({ params: "not json" }))).not.toBeNull();
    expect(triggerProblem(box({ params: "{" + '"k":1'.repeat(1) + "}" }))).toBeNull();
    expect(triggerProblem(box({ params: JSON.stringify({ s: "x".repeat(4096) }) }))).not.toBeNull();
    // eight levels of objects (the outer one counting 1) pass, nine do not
    const nest = (n: number): string => {
      let s = "1";
      for (let i = 0; i < n; i++) s = `{"a":${s}}`;
      return s;
    };
    expect(triggerProblem(box({ params: nest(8) }))).toBeNull();
    expect(triggerProblem(box({ params: nest(9) }))).not.toBeNull();
  });

  test("a box has whole corners up to 2^20 from the origin, low before high, sides of 1 to 64", () => {
    expect(triggerProblem(box({ watch: { Box: { min: [0, 0, 0], max: [63, 0, 0] } } }))).toBeNull();
    expect(triggerProblem(box({ watch: { Box: { min: [0, 0, 0], max: [64, 0, 0] } } }))).not.toBeNull();
    expect(triggerProblem(box({ watch: { Box: { min: [1, 0, 0], max: [0, 0, 0] } } }))).not.toBeNull();
    expect(triggerProblem(box({ watch: { Box: { min: [-(2 ** 20), 0, 0], max: [-(2 ** 20), 0, 0] } } }))).toBeNull();
    expect(triggerProblem(box({ watch: { Box: { min: [-(2 ** 20) - 1, 0, 0], max: [-(2 ** 20) - 1, 0, 0] } } }))).not.toBeNull();
  });

  test("a timer waits 1 to 3600 seconds", () => {
    expect(triggerProblem(box({ watch: { Timer: { every_s: 0 } }, on: ["Tick"] }))).not.toBeNull();
    expect(triggerProblem(box({ watch: { Timer: { every_s: 3601 } }, on: ["Tick"] }))).not.toBeNull();
  });

  test("the events are non-empty, allowed by the watch, and not repeated", () => {
    expect(triggerProblem(box({ on: [] }))).not.toBeNull();
    expect(triggerProblem(box({ on: ["Enter", "Tick"] }))).not.toBeNull();
    expect(triggerProblem(box({ on: ["Enter", "Enter"] }))).not.toBeNull();
    expect(triggerProblem(box({ on: ["Leave"] }))).toBeNull();
  });

  test("a trigger that is on has no reason it is off, and the reason is at most 160 characters", () => {
    expect(triggerProblem(box({ enabled: true, off: "broke" }))).not.toBeNull();
    expect(triggerProblem(box({ enabled: false, off: "broke" }))).toBeNull();
    expect(triggerProblem(box({ enabled: false, off: "x".repeat(161) }))).not.toBeNull();
  });
});

describe("the trigger form", () => {
  test("a number is whole, from typed text", () => {
    expect(wholeNumber(" -12 ")).toBe(-12);
    expect(wholeNumber("1.5")).toBeNull();
    expect(wholeNumber("")).toBeNull();
    expect(wholeNumber("1e3")).toBeNull();
  });

  test("a new box form starts at the picked corners, with Enter and Leave", () => {
    const f = newTriggerForm({ min: [1, 2, 3], max: [4, 5, 6] });
    expect(f.kind).toBe("box");
    expect(f.min).toEqual(["1", "2", "3"]);
    expect(f.max).toEqual(["4", "5", "6"]);
    expect(f.enter && f.leave).toBe(true);
  });

  test("a picked block sets one corner", () => {
    const f = withCorner(newTriggerForm(), "max", [7, -1, 2]);
    expect(f.max).toEqual(["7", "-1", "2"]);
    expect(f.min).toEqual(["0", "0", "0"]);
  });

  test("a form builds the trigger it describes, and reads one back", () => {
    const t = box();
    const f = { ...triggerFormOf(t), hash: HASH, func: "on_enter", name: "gate" };
    const built = triggerOf(f, null, null);
    expect(built).toEqual({ ok: true, value: { ...t, script: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] } });
    if (built.ok) expect(triggerOf(triggerFormOf(built.value), null, null)).toEqual(built);
  });

  test("a bad corner, period, name or hash is refused with its reason", () => {
    const f = { ...newTriggerForm(), name: "gate", func: "on_enter", hash: HASH };
    expect(triggerOf({ ...f, name: "  " }, null, null)).toEqual({ ok: false, error: "A trigger needs a name." });
    expect(triggerOf({ ...f, min: ["x", "0", "0"] }, null, null).ok).toBe(false);
    expect(triggerOf({ ...f, min: ["5", "0", "0"], max: ["1", "0", "0"] }, null, null).ok).toBe(false);
    expect(triggerOf({ ...f, kind: "timer", every: "0" }, null, null).ok).toBe(false);
    expect(triggerOf({ ...f, hash: "xyz" }, null, null)).toEqual({
      ok: false,
      error: "Pick a kept script, or paste its 32 hex characters.",
    });
  });

  test("pausing keeps the reason only while the trigger stays off; the owner is what the page read", () => {
    const f = { ...triggerFormOf(box({ owner: 7 })), hash: HASH, func: "on_enter", enabled: false };
    const paused = triggerOf(f, 7, "budget spent");
    expect(paused).toEqual({ ok: true, value: expect.objectContaining({ enabled: false, off: "budget spent", owner: 7 }) });
    const resumed = triggerOf({ ...f, enabled: true }, 7, "budget spent");
    expect(resumed).toEqual({ ok: true, value: expect.objectContaining({ enabled: true, off: null }) });
  });

  test("a timer form makes a timer that ticks", () => {
    const f = { ...newTriggerForm(), kind: "timer" as const, every: "30", name: "clock", func: "tick", hash: HASH };
    const built = triggerOf(f, null, null);
    expect(built.ok && built.value.watch).toEqual({ Timer: { every_s: 30 } });
    expect(built.ok && built.value.on).toEqual(["Tick"]);
  });
});
