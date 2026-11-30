// The editor page's keyboard shortcuts, as a pure decision: which key means which action, or
// nothing. The page's window listener (EditorPage) reads the event into a `ShortcutEvent` and acts
// on the answer. Kept free of the DOM so it can be tested under `bun test`.
//
// A key is left alone (null) while the user types in a field, with Alt held, or while a dialog
// is open: the dialog's own keys (Escape to close, Enter to confirm) must not also act on the page.

export type Shortcut = "undo" | "redo" | "remove" | "deselect";

/** the parts of an event's target that matter here (a text field or editable text is "typing") */
export interface ShortcutTarget {
  tagName: string;
  isContentEditable: boolean;
  /** the first token of the element's role attribute, lower-cased; "" when none */
  role: string;
}

export interface ShortcutEvent {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  /** the key is auto-repeating from being held down; undo, redo and remove ignore it */
  repeat: boolean;
  /** the element the key was pressed on; null when there is none */
  target: ShortcutTarget | null;
  /** a modal or confirm is open on the page */
  modalOpen: boolean;
}

/** Tags whose keys belong to the user while typing or choosing. */
const TYPING_TAGS = new Set(["INPUT", "TEXTAREA", "SELECT"]);

/** Roles that mark a custom widget as a text field (the ARIA roles for typing into). */
const TYPING_ROLES = new Set(["textbox", "searchbox"]);

/** Reads an event's target as far as the shortcuts need it. Anything that is not an object (the
 *  window, nothing) reads as null; an object with no tag name reads as an empty tag. */
export function targetOf(t: unknown): ShortcutTarget | null {
  if (t === null || typeof t !== "object") return null;
  const { tagName, isContentEditable, getAttribute } = t as {
    tagName?: unknown;
    isContentEditable?: unknown;
    getAttribute?: unknown;
  };
  // only an element has attributes; the window and text nodes do not
  const attr = typeof getAttribute === "function" ? (getAttribute.call(t, "role") as unknown) : null;
  const role = typeof attr === "string" ? (attr.trim().split(/\s+/)[0] ?? "").toLowerCase() : "";
  return {
    tagName: typeof tagName === "string" ? tagName : "",
    isContentEditable: isContentEditable === true,
    role,
  };
}

function typing(target: ShortcutTarget | null): boolean {
  if (target === null) return false;
  return (
    TYPING_TAGS.has(target.tagName.toUpperCase()) ||
    target.isContentEditable ||
    TYPING_ROLES.has(target.role)
  );
}

/** The shortcut for a key press, or null when the key does nothing here. Ctrl and Cmd (Meta) both
 *  count as the command key. Delete, Backspace and Escape take no modifiers. */
export function shortcutFor(e: ShortcutEvent): Shortcut | null {
  if (e.altKey || e.modalOpen || typing(e.target)) return null;
  const s = keyFor(e);
  // a held key sends one undo, redo or remove, not a run of them; Escape may repeat (it is harmless)
  if (e.repeat && s !== "deselect") return null;
  return s;
}

/** The action for the key alone, before the typing, Alt, dialog and repeat rules. */
function keyFor(e: ShortcutEvent): Shortcut | null {
  const command = e.ctrlKey || e.metaKey;
  const key = e.key.toLowerCase();
  if (command) {
    if (key === "z") return e.shiftKey ? "redo" : "undo";
    if (key === "y" && !e.shiftKey) return "redo";
    return null;
  }
  if (e.shiftKey) return null;
  if (e.key === "Delete" || e.key === "Backspace") return "remove";
  if (e.key === "Escape") return "deselect";
  return null;
}
