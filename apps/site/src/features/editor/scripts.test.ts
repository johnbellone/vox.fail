import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { HOST_API, refusalHint, scriptAnswer, scriptProblem } from "./scripts";
import { MAX_SCRIPT_SOURCE } from "../../game/editor";

const DEFINITIONS = new URL("../../../../../data/scripting/vox.d.luau", import.meta.url);

/** The function names declared inside `declare vox: { ... }`, as `group.name`. */
function declaredApi(text: string): string[] {
  const names: string[] = [];
  const groups: { indent: number; name: string }[] = [];
  let inside = false;
  for (const line of text.split("\n")) {
    if (!inside) {
      inside = /^declare vox: \{/.test(line);
      continue;
    }
    if (/^\}/.test(line)) break;
    const open = /^(\s*)(\w+): \{\s*$/.exec(line);
    if (open) {
      groups.push({ indent: open[1]!.length, name: open[2]! });
      continue;
    }
    const close = /^(\s*)\},?\s*$/.exec(line);
    if (close && groups.length > 0 && groups[groups.length - 1]!.indent === close[1]!.length) {
      groups.pop();
      continue;
    }
    const fn = /^(\s*)(\w+): \(/.exec(line);
    if (fn) names.push([...groups.map((g) => g.name), fn[2]!].join("."));
  }
  return names;
}

describe("host API names", () => {
  test("the page's list is the functions declared under vox in the definition file", () => {
    const declared = declaredApi(readFileSync(DEFINITIONS, "utf8"));
    expect(declared.length).toBeGreaterThan(0);
    expect([...HOST_API].sort()).toEqual([...declared].sort());
  });
});

describe("script source check", () => {
  test("an empty or blank script is refused", () => {
    expect(scriptProblem("")).not.toBeNull();
    expect(scriptProblem(" \n\t ")).not.toBeNull();
  });

  test("a script of ordinary text passes", () => {
    expect(scriptProblem("vox.log('hi')\n")).toBeNull();
  });

  test("the cap is in UTF-8 bytes, not characters", () => {
    const ok = "a".repeat(MAX_SCRIPT_SOURCE);
    expect(scriptProblem(ok)).toBeNull();
    expect(scriptProblem(ok + "a")).not.toBeNull();
    // a three-byte character counts as three bytes
    const dash = "—".repeat(Math.floor(MAX_SCRIPT_SOURCE / 3) + 1);
    expect(scriptProblem(dash)).not.toBeNull();
  });

  test("the escapes count too: the whole command as JSON must fit the bridge's cap", () => {
    // 20 KiB of new lines is 40 KiB of JSON; 40 KiB is over 64 KiB once its escapes are written
    // (a visible character first: a source of only new lines is refused as empty)
    expect(scriptProblem("x" + "\n".repeat(20 * 1024))).toBeNull();
    expect(scriptProblem("x" + "\n".repeat(40 * 1024))).not.toBeNull();
    expect(scriptProblem("x" + "\n".repeat(40 * 1024))).toContain("Shorten");
  });
});

describe("script answers", () => {
  test("the world's answer to a script is read by its kind", () => {
    expect(scriptAnswer({ type: "script_done", hash: "0102030405060708090a0b0c0d0e0f10" })).toEqual({
      kind: "done",
      hash: "0102030405060708090a0b0c0d0e0f10",
    });
    expect(scriptAnswer({ type: "script_refused", why: "Invalid", message: "no" })).toEqual({
      kind: "refused",
      why: "Invalid",
      message: "no",
    });
  });

  test("a refusal with no ref answers the script; one with a ref belongs to an edit", () => {
    expect(scriptAnswer({ type: "refused", id: 0, ref: null, why: "NotYet", text: "not yet" })).toEqual({
      kind: "refused",
      why: "NotYet",
      message: "not yet",
    });
    expect(scriptAnswer({ type: "refused", id: 7, ref: 2, why: "TooFar", text: "far" })).toBeUndefined();
    expect(scriptAnswer({ type: "selected", entity: null })).toBeUndefined();
  });

  test("an Invalid refusal points to the game view's notice; other refusals get no hint", () => {
    expect(refusalHint("Invalid")).toContain("notice");
    expect(refusalHint("NotYours")).toBeUndefined();
  });
});
