// The page's scrubber for diagnostics: the rules of crates/vox-support/src/scrub.rs, ported to
// TypeScript so the browser can clean what it attaches to a report without the Rust crate. Each rule
// is a function so it can be tested alone; `scrub` runs them in the same order as the Rust one. The
// rules run on the player's machine, so a bug here leaks data: each rule has its own test. The browser
// has no home folder to name, so only the generic home-folder rules run (no `Homes`).

/** What stands in for a removed secret (the same text as the Rust scrubber). */
export const REMOVED = "[removed]";

/** Words that make a `name=value` pair secret when one word of its name is one of them. */
const SECRET_WORDS = ["token", "ticket", "code", "key", "secret", "session", "auth", "authorization", "sig", "password"];

// one group of 1 to 4 hex digits; an IPv6 address is groups joined by colons: `::` compressed, or all eight
const HEX = "[0-9A-Fa-f]{1,4}";
const ADDR = `(?:${HEX}(?::${HEX})*)?::(?:${HEX}(?::${HEX})*)?|${HEX}(?::${HEX}){7}`;

// the regular expressions are global and only used with replace and matchAll, which reset them
const WINDOWS_HOME = /[a-z]:[\\/]users[\\/][^\\/"'\r\n]+/gi;
const UNIX_HOME = /\/(?:home|users)\/[^/\s"']+/gi;
const WS_HOST = /\bwss?:\/\/[^/\s"']+/g;
// `scheme://user:pass@`: greedy to the last `@` before the path, so a raw `@` in a password goes too
const USERINFO = /(?<scheme>\b[A-Za-z][A-Za-z0-9+.\-]*:\/\/)[^\/\s"']+@/g;
const BEARER = /\bbearer\s+(?:"[^"\n]*"?|'[^'\n]*'?|[A-Za-z0-9._~+\/=\-]+)/gi;
const PAIR = /(?<name>["']?[A-Za-z0-9_.\-]+["']?)(?<sep>\s*[=:]\s*)(?<pre>Some\(|Bearer\s+)?(?<val>"[^"\n]*"?|'[^'\n]*'?|[^\s&;,"'():]*)/g;
const TOKEN = /\b[vt]1\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}/g;
const STEAM = /\b[0-9]{17}\b/g;
const HEX_RUN = /\b[0-9a-fA-F]{32,}\b/g;
const IPV4 = /\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b/g;
const IPV6_BRACKETED = new RegExp(`\\[(${ADDR})\\]`, "g");
// group 1 is the character before the address, so a Rust path (`vox::files`) is not one
const IPV6 = new RegExp(`(^|[^A-Za-z0-9_:>)\\]])(${ADDR})\\b`, "g");

// The invisible characters the directory drops from a report (bins/vox-directory/src/reports.rs,
// `clean`). Dropped here as well, so the preview the reporter reads is the text that is filed.
const INVISIBLE = /[\u200B-\u200F\u2028-\u202E\u2060-\u2069\uFEFF]/gu;

/**
 * Control characters become spaces (so a line break cannot forge a log line), invisible reordering
 * characters go, and a URL or a query loses everything from `?` or `#`. The Rust `clean_line` does
 * the last two; the invisible ones are dropped to match the directory.
 */
export function cleanLine(line: string): string {
  const clean = line.replace(INVISIBLE, "").replace(/\p{Cc}/gu, " ");
  return clean
    .split(" ")
    .map((word) => {
      const cut = word.search(/[?#]/);
      if (cut >= 0 && (word.includes("://") || word.slice(cut).includes("="))) return word.slice(0, cut);
      return word;
    })
    .join(" ");
}

/** Any other home folder (`C:\Users\name`, `/home/name`, `/Users/name`) becomes `~`. */
export function replaceHomes(text: string): string {
  return text.replace(WINDOWS_HOME, "~").replace(UNIX_HOME, "~");
}

/**
 * The userinfo of a URL (`user:pass@` after `scheme://`) is removed, whatever the scheme: a password
 * in an address is a secret, and the host is kept so the line still says where it went.
 */
export function userinfo(text: string): string {
  return text.replace(USERINFO, "$<scheme>");
}

/** The host of a `ws://` or `wss://` address becomes `[host]`, as the Rust scrubber writes it. */
export function wsHosts(text: string): string {
  return text.replace(WS_HOST, "ws://[host]");
}

/** `Bearer <token>` loses its token, with or without a header name. */
export function secretBearer(text: string): string {
  return text.replace(BEARER, `Bearer ${REMOVED}`);
}

/** Lower case for ASCII letters only, as Rust's `eq_ignore_ascii_case` compares. */
const asciiLower = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());

/**
 * The words of a name, split on `_`, `-` and `.`, and on a camel case break: a capital after a
 * lower-case letter or digit (`accessToken`), or the last capital of an acronym before a lower-case
 * one (`APIKey`).
 */
export function words(name: string): string[] {
  const out: string[] = [];
  for (const part of name.replace(/^["']+|["']+$/g, "").split(/[_\-.]/)) {
    const chars = [...part];
    let word = "";
    for (let i = 0; i < chars.length; i++) {
      const c = chars[i]!;
      const prev = i > 0 ? chars[i - 1] : undefined;
      const next = chars[i + 1];
      const breaks =
        /^\p{Uppercase}$/u.test(c) &&
        prev !== undefined &&
        (/^\p{Lowercase}$/u.test(prev) || /^[0-9]$/.test(prev) || (/^\p{Uppercase}$/u.test(prev) && next !== undefined && /^\p{Lowercase}$/u.test(next)));
      if (breaks && word !== "") {
        out.push(word);
        word = "";
      }
      word += c;
    }
    if (word !== "") out.push(word);
  }
  return out;
}

/** Whether a name has one of the secret words as a whole word (`api_key`, `accessToken`, `token`). */
export function isSecretName(name: string): boolean {
  return words(name).some((w) => SECRET_WORDS.some((s) => asciiLower(w) === s));
}

/** Whether a text is a log's time stamp: `10:00:01` or `10:00`, a fraction of the seconds and brackets allowed. */
function isStamp(text: string): boolean {
  const s = text.startsWith("[") && text.endsWith("]") ? text.slice(1, -1) : text;
  const parts = s.split(":");
  const last = parts.length - 1;
  return (
    parts.length >= 2 &&
    parts.length <= 3 &&
    parts.every((p, i) => {
      const dot = p.indexOf(".");
      const whole = i === last && dot >= 0 ? p.slice(0, dot) : p;
      return /^[0-9]{1,2}$/.test(whole);
    })
  );
}

/** Whether the text ahead of a name (on its own line) starts a list, a line or a time stamp's pair. */
function startsPair(before: string): boolean {
  const line = before.slice(before.lastIndexOf("\n") + 1);
  const t = line.replace(/[ \t]+$/, "");
  return t === "" || /[{(\[,;]$/.test(t) || isStamp(t);
}

/**
 * Secret words in a name lose their value: `token=abc`, `token="a b"`, `"token":"x"`,
 * `token: Some("x")` (a Debug print) or `token: x`. A colon pair counts only where a name starts a
 * line or a list (or after a time stamp), so prose such as `launch code: x` stays.
 */
export function secretPairs(text: string): string {
  let out = "";
  let last = 0;
  for (const m of text.matchAll(PAIR)) {
    const start = m.index ?? 0;
    const g = m.groups ?? {};
    const lineStart = text.lastIndexOf("\n", start - 1) + 1;
    const before = text.slice(lineStart, start);
    const value = pairValue(g, before);
    if (value === undefined) continue;
    out += text.slice(last, start) + value;
    last = start + m[0].length;
  }
  return out + text.slice(last);
}

function pairValue(g: Record<string, string | undefined>, before: string): string | undefined {
  const sep = g.sep ?? "";
  const val = g.val ?? "";
  const name = g.name ?? "";
  if (val === "" && !sep.includes("=")) return undefined;
  if (!isSecretName(name)) return undefined;
  const colon = !sep.includes("=");
  if (colon && !name.startsWith('"') && !name.startsWith("'") && !startsPair(before)) return undefined;
  return `${name}${sep}${g.pre ?? ""}${REMOVED}`;
}

/** Sign-in tokens and tickets (`v1.` or `t1.`), 17-digit Steam ids and runs of 32 or more hex digits. */
export function secretShapes(text: string): string {
  return text.replace(TOKEN, REMOVED).replace(STEAM, REMOVED).replace(HEX_RUN, REMOVED);
}

/** IPv4 addresses (four numbers of up to three digits, each at most 255) are removed; `0.4.0` stays. */
export function ipv4(text: string): string {
  return text.replace(IPV4, (a) => (a.split(".").every((o) => Number(o) <= 255) ? REMOVED : a));
}

/** IPv6 addresses, bracketed or bare, are removed; a time or a Rust path is not one. */
export function ipv6(text: string): string {
  const out = text.replace(IPV6_BRACKETED, REMOVED);
  return out.replace(IPV6, (match: string, before: string, addr: string) => (addr === "::" ? match : `${before}${REMOVED}`));
}

/** Scrubs `text` with every rule, in order. Newlines are kept, so a backtrace keeps its lines. */
export function scrub(text: string): string {
  const lines = text.split("\n").map(cleanLine).join("\n");
  const out = replaceHomes(lines);
  const info = userinfo(out);
  const hosts = wsHosts(info);
  const bearer = secretBearer(hosts);
  const pairs = secretPairs(bearer);
  const shapes = secretShapes(pairs);
  // IPv4 before IPv6, so an IPv4 tail of an IPv6 address goes in one step
  return ipv6(ipv4(shapes));
}
