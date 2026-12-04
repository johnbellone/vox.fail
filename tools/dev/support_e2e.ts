// The upload and the moderator's read of a support bundle, end to end (docs/design/support-bundles.md,
// sections 6 and 11). The Worker is the real code (apps/edge/src/worker.ts), run here under Bun. Its
// two bindings are stand-ins: SERVERS forwards each request to a local vox-directory, and SUPPORT is
// a folder on disk (the private bucket). Nothing is served from the folder except through the Worker.
//
// Run by tools/dev/support_e2e.sh, which starts the directory and calls this twice:
//   bun tools/dev/support_e2e.ts signup   sign up Mod and Pat; their cookies go to <e2e>/accounts.json
//   bun tools/dev/support_e2e.ts check    upload the bundle, read it back, check the limits
// `check` prints one PASS or FAIL line per step and exits 1 when any step fails.
//
// Environment: E2E (the scratch folder, required), DIRECTORY (default http://127.0.0.1:7792),
// BUNDLE (default <E2E>/bundle.zip).

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import worker, { type Env } from "../../apps/edge/src/worker";

const E2E = process.env.E2E;
if (!E2E) throw new Error("support_e2e.ts: set E2E to the scratch folder");
const DIRECTORY = process.env.DIRECTORY ?? "http://127.0.0.1:7792";
const BUNDLE = process.env.BUNDLE ?? join(E2E, "bundle.zip");
const ACCOUNTS = join(E2E, "accounts.json");
const PASSWORD = "e2e-password-1";
// the address the guest uploads come from (the Worker passes it on as cf-connecting-ip)
const GUEST_IP = "203.0.113.9";
const PUBLIC = "https://vox.fail";

/** Forwards a request the Worker makes to its servers to the local directory, keeping the rest. */
async function forward(req: Request): Promise<Response> {
  const url = new URL(req.url);
  const headers = new Headers(req.headers);
  headers.delete("host");
  const body = req.method === "GET" || req.method === "HEAD" ? undefined : await req.arrayBuffer();
  // the length is taken again from the bytes forwarded, so it cannot disagree with them
  if (body) headers.delete("content-length");
  return fetch(new URL(url.pathname + url.search, DIRECTORY), { method: req.method, headers, body });
}

/** The private bucket as a folder: one file per id, and its custom metadata beside it. */
function bucket(dir: string): NonNullable<Env["SUPPORT"]> {
  mkdirSync(dir, { recursive: true });
  return {
    async put(key, value, opts) {
      writeFileSync(join(dir, key), value);
      writeFileSync(join(dir, `${key}.meta.json`), JSON.stringify(opts?.customMetadata ?? {}));
      return undefined;
    },
    async get(key) {
      const path = join(dir, key);
      if (!existsSync(path)) return null;
      const bytes = readFileSync(path);
      return { size: bytes.byteLength, body: new Response(bytes).body };
    },
  };
}

function makeEnv(): Env {
  return {
    SERVERS: {
      idFromName: (name: string) => name,
      get: () => ({ fetch: forward, isRunning: async () => true }),
    },
    PACKS: { get: async () => null },
    ASSETS: { fetch: async () => new Response("not served by this check", { status: 404 }) },
    SUPPORT: bucket(join(E2E, "r2")),
  };
}

const env = makeEnv();
const call = (req: Request) => worker.fetch(req, env);
let failed = 0;

/** Prints one line for a step; a failed step makes the run exit non-zero. */
function report(label: string, ok: boolean, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
  if (!ok) failed++;
}

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

/** The session cookie's value from a response, or undefined. */
function sessionOf(res: Response): string | undefined {
  return /vox_session=([^;]+)/.exec(res.headers.get("set-cookie") ?? "")?.[1];
}

async function signup() {
  const accounts: Record<string, string> = {};
  // a different address per account, so the sign-in limiter counts them apart
  for (const [key, name, ip] of [["mod", "Mod", "203.0.113.20"], ["pat", "Pat", "203.0.113.21"]] as const) {
    const res = await call(
      new Request(`${PUBLIC}/api/signup`, {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": ip },
        body: JSON.stringify({ name, password: PASSWORD }),
      }),
    );
    const session = sessionOf(res);
    report(`sign up ${name}`, res.status === 200 && session !== undefined, `status ${res.status}`);
    if (session) accounts[key] = session;
  }
  writeFileSync(ACCOUNTS, JSON.stringify(accounts, null, 2));
}

async function upload(bytes: Uint8Array, ip: string) {
  return call(
    new Request(`${PUBLIC}/api/support`, {
      method: "POST",
      headers: { "content-type": "application/zip", "content-length": String(bytes.byteLength), "cf-connecting-ip": ip },
      body: bytes,
    }),
  );
}

async function check() {
  const accounts = JSON.parse(readFileSync(ACCOUNTS, "utf8")) as Record<string, string>;
  const bytes = new Uint8Array(readFileSync(BUNDLE));
  const cookie = (session: string | undefined) => (session ? { cookie: `vox_session=${session}` } : {});
  const read = (id: string, session?: string) =>
    call(new Request(`${PUBLIC}/api/support/${id}`, { method: "GET", headers: { ...cookie(session) } }));

  // the bundle goes up as a guest; the Worker checks the zip before it keeps it
  const first = await upload(bytes, GUEST_IP);
  const firstBody = (await first.json().catch(() => ({}))) as { id?: unknown };
  const id = typeof firstBody.id === "string" ? firstBody.id : "";
  report("upload 1 (guest) is kept", first.status === 200 && /^S-[0-9A-HJKMNP-TV-Z]{8}$/.test(id), `status ${first.status}, id ${id || "none"}`);
  if (!id) {
    console.log(`${failed} FAIL: no id, so the reads are not run`);
    process.exit(1);
  }
  const second = await upload(bytes, GUEST_IP);
  report("upload 2 (guest, same address) is kept", second.status === 200, `status ${second.status}`);
  // a guest may send two an hour (design section 6): the third and fourth are refused
  for (const n of [3, 4]) {
    const res = await upload(bytes, GUEST_IP);
    report(`upload ${n} (guest, same address) is refused`, res.status === 429, `status ${res.status}`);
  }

  const withPat = await read(id, accounts.pat);
  report("read by Pat (signed in, not a moderator) is refused", withPat.status === 403, `status ${withPat.status}`);

  const withNone = await read(id);
  report("read with no sign-in is refused", withNone.status === 401, `status ${withNone.status}`);

  const withMod = await read(id, accounts.mod);
  const got = new Uint8Array(await withMod.arrayBuffer());
  const same = withMod.status === 200 && sha256(got) === sha256(bytes) && got.byteLength === bytes.byteLength;
  console.log(`sha256 bundle.zip  ${sha256(bytes)}`);
  console.log(`sha256 fetched     ${sha256(got)} (${got.byteLength} bytes, status ${withMod.status})`);
  report("read by Mod (moderator) gives the bytes uploaded", same);
  report(
    "the read is an attachment that is not cached",
    (withMod.headers.get("content-disposition") ?? "").startsWith("attachment") && withMod.headers.get("cache-control") === "no-store",
  );

  // the directory's own admit route is not reachable from outside (the Worker refuses it)
  const admitFromOutside = await call(
    new Request(`${PUBLIC}/api/support/admit`, { method: "POST", headers: { "content-type": "application/json" }, body: '{"size":1}' }),
  );
  report("the admit route is not reachable from outside", admitFromOutside.status === 404, `status ${admitFromOutside.status}`);

  if (failed > 0) {
    console.log(`${failed} step(s) FAILED`);
    process.exit(1);
  }
  console.log("all support checks passed");
}

const mode = process.argv[2];
if (mode === "signup") await signup();
else if (mode === "check") await check();
else {
  console.error("usage: bun tools/dev/support_e2e.ts signup|check");
  process.exit(2);
}
