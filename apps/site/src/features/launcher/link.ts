// The launcher's sign-in link: /launcher?port=P&state=S&challenge=C&device=D. The launcher opens
// it in the browser and listens on 127.0.0.1:P. Everything from the query is checked here, and the
// way back is built from the port alone: a host from the query is never used, so a link can't
// send the browser (and the one-time code) anywhere but the launcher's own loopback address.

/** A checked sign-in link. */
export interface Link {
  port: number;
  /** The launcher's random state, echoed back with the code. */
  state: string;
  /** The PKCE challenge: the SHA-256 of the launcher's verifier, base64url. */
  challenge: string;
  /** The device's name, as the account page will show it. */
  device: string;
}

// The same limits the directory checks (bins/vox-directory/src/launcher.rs).
const PORT = /^[0-9]{1,5}$/;
const STATE = /^[A-Za-z0-9_-]{16,128}$/;
const CHALLENGE = /^[A-Za-z0-9_-]{43}$/;
const CONTROL = /\p{Cc}/gu;

/**
 * The link from a query string (with or without its "?"), or undefined when any part is missing
 * or outside its limits. A broken link gives nothing to act on.
 */
export function parseLink(search: string): Link | undefined {
  const q = new URLSearchParams(search);
  const port = q.get("port") ?? "";
  const state = q.get("state") ?? "";
  const challenge = q.get("challenge") ?? "";
  // control characters go (a pasted newline, say), then the ends are trimmed
  const device = (q.get("device") ?? "").replace(CONTROL, "").trim();
  if (!PORT.test(port)) return undefined;
  const n = Number(port);
  if (n < 1024 || n > 65535) return undefined;
  if (!STATE.test(state) || !CHALLENGE.test(challenge)) return undefined;
  const length = [...device].length;
  if (length < 1 || length > 64) return undefined;
  return { port: n, state, challenge, device };
}

/** Where the browser goes with the one-time code: the launcher's loopback listener, and nothing else. */
export function redirectUrl(link: Pick<Link, "port" | "state">, code: string): string {
  return `http://127.0.0.1:${link.port}/cb?code=${encodeURIComponent(code)}&state=${encodeURIComponent(link.state)}`;
}

// Steam and Discord sign-in leave this tab for the site's /auth pages and come back to "/", so the
// link is kept in this tab's sessionStorage for a few minutes. What comes back out is rebuilt from
// the parsed parts; the stored text is never used as a path.

const KEY = "vox.launcherLink";
/** How long a remembered link stays good: enough to sign in with a site, no longer. */
const MAX_AGE_MS = 10 * 60 * 1000;

/** The storage calls this file makes (a test passes its own). */
export type LinkStore = Pick<Storage, "getItem" | "setItem" | "removeItem">;

/** This tab's storage, or undefined where there is none or it is blocked. */
function tabStore(): LinkStore | undefined {
  try {
    return typeof sessionStorage === "undefined" ? undefined : sessionStorage;
  } catch {
    return undefined;
  }
}

/** The link's query, built from its parts in a fixed order. */
function linkQuery(link: Link): string {
  return new URLSearchParams({
    port: String(link.port),
    state: link.state,
    challenge: link.challenge,
    device: link.device,
  }).toString();
}

/** Keep the link if it checks, so the sign-in can bring the browser back to it. False when it is not kept. */
export function rememberLink(search: string, store: LinkStore | undefined = tabStore(), now: number = Date.now()): boolean {
  const link = parseLink(search);
  if (!store || !link) return false;
  try {
    store.setItem(KEY, JSON.stringify({ query: linkQuery(link), at: now }));
    return true;
  } catch {
    return false;
  }
}

/**
 * The path back to the remembered link, or null. A link older than ten minutes is gone. A stored value
 * that is not what rememberLink wrote, or no longer parses, is cleared and refused.
 */
export function pendingLink(store: LinkStore | undefined = tabStore(), now: number = Date.now()): string | null {
  if (!store) return null;
  let raw: string | null;
  try {
    raw = store.getItem(KEY);
  } catch {
    return null;
  }
  if (raw === null) return null;
  const link = checkStored(raw, now);
  if (!link) {
    forgetLink(store);
    return null;
  }
  return `/launcher?${linkQuery(link)}`;
}

function checkStored(raw: string, now: number): Link | undefined {
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return undefined;
  }
  if (typeof value !== "object" || value === null) return undefined;
  const { query, at } = value as { query?: unknown; at?: unknown };
  if (typeof query !== "string" || typeof at !== "number" || !Number.isFinite(at)) return undefined;
  // a time in the future is not one we wrote
  const age = now - at;
  if (age < 0 || age >= MAX_AGE_MS) return undefined;
  return parseLink(query);
}

/**
 * True for an account that is signed in but has no character. The directory won't give it a launch
 * token, so the launcher's sign-in waits until a character is made (/create comes back to "/",
 * which follows the remembered link).
 */
export function needsCharacter(me: { name?: string | null; character?: unknown }): boolean {
  return Boolean(me.name) && !me.character;
}

/** Forget the remembered link: after Allow or Cancel. */
export function forgetLink(store: LinkStore | undefined = tabStore()): void {
  try {
    store?.removeItem(KEY);
  } catch {
    // blocked storage holds nothing to forget
  }
}
