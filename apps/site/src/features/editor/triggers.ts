// The trigger form's pure parts: what the New trigger form and the trigger inspector hold, and the
// trigger they make. A box and a timer are typed here; a channel or prop watch (made by a level or
// a later phase) is kept as it is, with its events, and only its name, script, parameters and
// switch can change. Every check is `triggerProblem` (game/editor.ts), the bridge's own.

import { type On, type Trigger, type Vec3, type Watch, triggerProblem } from "../../game/editor";
import { type Built, propBytes, propHex } from "./state";

export type TriggerKind = "box" | "timer" | "kept";

export interface TriggerForm {
  name: string;
  kind: TriggerKind;
  /** a box's low and high corners, as typed (whole blocks) */
  min: [string, string, string];
  max: [string, string, string];
  /** a timer's period in seconds, as typed */
  every: string;
  enter: boolean;
  leave: boolean;
  /** the script's hash: 32 hex characters, typed or picked from the kept scripts */
  hash: string;
  func: string;
  /** the parameters: a JSON object as text */
  params: string;
  enabled: boolean;
  /** the watch of a kind the form does not edit, and its events */
  keptWatch: Watch | null;
  keptOn: On[];
}

const fail = (error: string): { ok: false; error: string } => ({ ok: false, error });

/** A whole number from typed text, or null. */
export function wholeNumber(s: string): number | null {
  const t = s.trim();
  if (!/^-?\d+$/.test(t)) return null;
  const n = Number(t);
  return Number.isSafeInteger(n) ? n : null;
}

/** A new trigger's form: a box at the given corners (or at the origin), Enter and Leave, a
 *  parameter object of nothing, enabled. */
export function newTriggerForm(box?: { min: Vec3; max: Vec3 }): TriggerForm {
  const at = (v: Vec3): [string, string, string] => [String(v[0]), String(v[1]), String(v[2])];
  return {
    name: "",
    kind: "box",
    min: box ? at(box.min) : ["0", "0", "0"],
    max: box ? at(box.max) : ["0", "0", "0"],
    every: "10",
    enter: true,
    leave: true,
    hash: "",
    func: "",
    params: "{}",
    enabled: true,
    keptWatch: null,
    keptOn: [],
  };
}

/** The form that edits a trigger: its watch, events, script, function, parameters and switch. */
export function triggerFormOf(t: Trigger): TriggerForm {
  const box = "Box" in t.watch ? t.watch.Box : null;
  return {
    name: t.name,
    kind: box ? "box" : "Timer" in t.watch ? "timer" : "kept",
    min: box ? box.min.map(String) as [string, string, string] : ["0", "0", "0"],
    max: box ? box.max.map(String) as [string, string, string] : ["0", "0", "0"],
    every: "Timer" in t.watch ? String(t.watch.Timer.every_s) : "10",
    enter: t.on.includes("Enter"),
    leave: t.on.includes("Leave"),
    hash: propHex(t.script),
    func: t.func,
    params: t.params,
    enabled: t.enabled,
    keptWatch: box || "Timer" in t.watch ? null : t.watch,
    keptOn: t.on,
  };
}

/** The trigger a form describes, checked as the bridge checks it. `owner` and `off` are the
 *  trigger's own (the server sets the owner; `off` is kept only while the trigger stays switched off). */
export function triggerOf(f: TriggerForm, owner: number | null, off: string | null): Built<Trigger> {
  if (f.name.trim() === "") return fail("A trigger needs a name.");
  let watch: Watch;
  let on: On[];
  if (f.kind === "box") {
    const min = f.min.map(wholeNumber);
    const max = f.max.map(wholeNumber);
    if (min.some((n) => n === null) || max.some((n) => n === null)) {
      return fail("The box's corners are whole blocks, such as 3 or -12.");
    }
    const [a, b, c] = min as number[];
    const [x, y, z] = max as number[];
    watch = { Box: { min: [a!, b!, c!], max: [x!, y!, z!] } };
    on = [];
    if (f.enter) on.push("Enter");
    if (f.leave) on.push("Leave");
  } else if (f.kind === "timer") {
    const every = wholeNumber(f.every);
    if (every === null) return fail("A timer waits a whole number of seconds.");
    watch = { Timer: { every_s: every } };
    on = ["Tick"];
  } else {
    if (!f.keptWatch) return fail("This trigger's watch is not one the form can keep.");
    watch = f.keptWatch;
    on = f.keptOn;
  }
  if (!/^[0-9a-fA-F]{32}$/.test(f.hash)) return fail("Pick a kept script, or paste its 32 hex characters.");
  const t: Trigger = {
    name: f.name,
    watch,
    on,
    script: propBytes(f.hash.toLowerCase()),
    func: f.func,
    params: f.params,
    owner,
    enabled: f.enabled,
    off: f.enabled ? null : off,
  };
  const problem = triggerProblem(t);
  return problem === null ? { ok: true, value: t } : fail(problem);
}

/** The form with one corner of its box set to a picked block. */
export function withCorner(f: TriggerForm, which: "min" | "max", at: Vec3): TriggerForm {
  return { ...f, [which]: at.map(String) as [string, string, string] };
}
