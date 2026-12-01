# Design: the desktop launcher

- **Status:** proposed, 2026-12-01
- **Decisions:** [ADR 0007](../decisions/0007-launcher-updates-and-links.md) (release key, `vox://`)
- **Builds on:** [signed release downloads](../help/verify-downloads.md) (`tools/release/pack.py`),
  [cloudflare-hosting.md](cloudflare-hosting.md) (the edge Worker, R2), the launch code
  (`bins/vox-client/src/launch.rs`), [ADR 0003](../decisions/0003-lua-triggers.md) (scripts on the
  world server)

## What it is for

A small desktop app, like Minecraft's launcher, for players who don't get the game through Steam.
It installs and updates `vox-client`, signs the player in, keeps profiles (version, world,
settings, packs) and starts the game. Later it installs packs (mods) and fetches the ones a world
requires.

Steam builds don't use it: Steam installs and updates the game itself. The client keeps working
without the launcher (Steam, running from source, `--token`).

## Settled

| Question | Answer |
| --- | --- |
| Workspace | Its own Cargo workspace; the root `exclude`s it, so `cargo test --workspace` and CI need no webkit |
| Update trust | An Ed25519 release key signs the index; its public key is built into the launcher (ADR 0007) |
| Hosting | R2 behind the edge Worker, under `/dl/` |
| Steam | Left out for now (waiting on Steam); the Steam depots stay as they are |
| Packs in v1 | Resource packs and content packs a world requires |
| `vox://` | The launcher owns the scheme (ADR 0007) |

## Layout

```
apps/launcher/          Bun + React 19 + Mantine 9 (the site's theme and components)
bins/vox-launcher/      Tauri v2, the Rust side; its own [workspace]; frontendDist = apps/launcher/dist
crates/vox-dist/        engine-free, no Bevy: index and manifest types, signature check,
                        object store, install and rollback. In the main workspace (tested by CI);
                        the launcher uses it by path.
```

The launcher never links Bevy. It starts `vox-client` as a child process, so a crash in one
doesn't take the other down.

Tauri is locked down:

- Capabilities allow only the launcher's own commands.
- The webview loads only the bundled pages, under a strict content security policy.
- There is no shell plugin. One Rust command starts `versions/<id>/vox-client` with arguments the
  launcher builds itself, never text from the page.

## Updates

### The launcher itself

`tauri-plugin-updater` checks `/dl/launcher/latest.json`. Tauri signs with its own minisign key,
a second secret beside the release key (ADR 0007).

### Game versions

```
GET /dl/index.json           signed (index.json.sig): channels {stable, beta},
                             versions [{id, protocol, released, platforms: {<p>: manifest sha256}}]
GET /dl/v/<id>/<p>.json      files [{path, sha256, size, exec}], entry "vox-client"
GET /dl/o/<sha256>           objects, by hash
```

- `<p>` is `windows-x64`, `linux-x64` or `macos-universal`, as in today's release files.
- One signature covers the index. The index pins each manifest by hash, and each manifest pins
  its files by hash.
- `pack.py manifest` (new) writes the per-platform JSON from what it already hashes for
  `MANIFEST.sha256`.
- On a `v*` tag, `steam.yml` uploads the objects and manifests to R2. A last job signs and uploads
  the new `index.json` once every platform is there. Objects are uploaded before the index that
  names them.
- Objects are stored by hash, so a file that hasn't changed isn't downloaded again. The assets
  rarely change; the executable does. Binary diffs (`zstd --patch-from`) can come later.

Install layout, in the launcher's data folder:

```
objects/<sha256>
versions/<id>/          vox-client, assets/, data/   (find_root's layout; hardlinked from objects, else copied)
versions/<id>.ok        written last, after every file is checked
packs/<blake3>/         unpacked packs
profiles.json, launcher.log
```

- A version is staged in `versions/.<id>.tmp`, checked, then renamed into place: all or nothing.
- The last two versions are kept, for rollback.
- **macOS:** `versions/<id>/` holds the `Vox.app` that `deploy/steam/macos/make-app.sh` builds.
  Files the launcher writes itself get no quarantine flag, but the binary must still be
  code-signed (at least ad hoc) to run on Apple Silicon.

### Matching the servers

Servers and client ship from the same tag (wire `PROTOCOL`, 14 today).

- **New:** `GET /api/version` on the directory answers `{protocol, current}`.
- The launcher won't start a version with another protocol for vox.fail's worlds; it updates first.
- A profile pinned to an old version still runs, against worlds that speak its protocol (local or
  self-hosted).

## Sign-in

Today the directory issues a launch code (`POST /api/token`, a day long, `vox_core::auth::LIFETIME`)
to a signed-in browser session. The launcher needs to keep a player signed in for longer than a
day without keeping a password:

1. The launcher makes a random `state` and a PKCE verifier, starts a loopback listener on
   `127.0.0.1:<port>`, and opens the system browser at `https://vox.fail/launcher/link?...`.
2. The page (signed in as usual) asks the directory for a one-time code (new
   `POST /api/launcher/code`). The browser is sent to `http://127.0.0.1:<port>/cb?code&state`.
3. The launcher exchanges the code and its verifier (new `POST /api/launcher/session`) for a
   **device credential**: long-lived, revocable, listed on the account page.
4. Before each start, the launcher trades the credential for a day's launch code (new
   `POST /api/launcher/token`, the same answer as `/api/token`).

The credential is kept in the OS keychain (`keyring` crate).

The launch code goes to the client in the environment (`VOX_TOKEN`), not on the command line,
where other users of the machine can see it with `ps`. **New:** `VOX_TOKEN_NOSAVE=1` tells the
client not to save it to `launch-code.txt`, so the keychain stays the only copy.

`vox://` belongs to the launcher (ADR 0007). It takes `vox://login/...` only when that link
carries a `state` it issued and is still waiting on. Any other link opens the launcher without
signing anyone in. `tauri-plugin-deep-link` delivers links on macOS too, which the client never
could (it reads only its command line; `deploy/steam/README.md`, "The vox:// link").

## Starting the game and logs

- The launcher captures the client's stdout and stderr, reads the tail of `vox.log` in the
  player's folder (`bins/vox-client/src/applog.rs`), and shows the exit code.
- After a crash it offers to copy the log, and a Report button that leads to the site's Report
  form.

## Profiles and settings

```json
{ "name": "Main", "version": "stable", "world": "wss://vox.fail/w/void/ws",
  "detail": "desktop", "far": { "march": "0" }, "intro": true,
  "packs": ["<blake3>"], "game_dir": null }
```

- **First:** the launcher turns a profile into the flags `vox-client` already takes (`--world`,
  `--detail`, `--far-<key>`, `--no-intro`). No client change.
- **Later:**
  - A `settings.toml` in the player's folder, for key bindings (`vox-world::input`), audio and
    voice, which flags handle badly. Its types live in one engine-free crate, so the launcher's
    form and the client's parser can't drift apart.
  - **New** `--data-dir <path>` so a profile can have its own folder and pack sets don't mix.

## Packs

A pack is a zip with a `pack.json` (`id`, `version`, `kind`, `protocol` range, its files) and is
named by its BLAKE3 hash, as `vox-format` names zones. Packs never contain code.

### Resource packs (client only)

- They replace textures (`assets/blocks/tiles`), ambience, fonts and shaders.
- **New:** `vox-client --pack <dir>`, repeatable. Bevy's asset reader and `vox-world::files` look
  in the pack folders, last first, then in `assets/`.
- A pack can only replace files the base ships. A shader is checked by being compiled, and the
  client falls back to the base shader if it fails.

### Content packs (a world requires them)

- They add data: blocks, props, biomes (`data/*.json`, VOXP props).
- The server loads them too, since the rules live in `vox-core`.
- **New** (a protocol bump): a world announces `required_packs: [{id, blake3}]` when a player
  joins. The launcher (or the client, when started without it) fetches them by hash from the
  registry and refuses a mismatch.
- Open: how pack blocks get ids beside the base palette (`data/blocks.json`) without two packs
  clashing. This needs its own short design before code.

### The registry

The directory keeps packs, next to `structures`:

- uploads, versions, and approval by the owner or a moderator;
- served from R2 by hash;
- the repo's hard constraints (`knowledge/convention/hard-constraints.md`) become review rules for
  uploads.

### Later: scripted mods

- Server-side behaviour goes through Luau, as ADR 0003 proposes.
- Any client-side code would be WASM components (`wasmtime`) behind a capability API, never Rust
  dylibs: Bevy has no stable ABI, a dylib can't be sandboxed, and it can't run in the browser
  client.
- This needs its own ADR.

## Packaging

- A `launcher.yml` workflow on `launcher-v*` tags, like `avatar-v*`.
- Windows: NSIS. macOS: a notarized dmg. Linux: AppImage and deb.
- Packed and listed by `pack.py`, signed and attested like the other products.
- Windows has no Authenticode signing yet, so SmartScreen will warn about the installer (a known
  gap).
- `deploy/steam/macos/Info.plist` stops declaring `vox`, so the launcher's app is the only one
  that does (ADR 0007).

## Phases

1. **Foundation:**
   - `vox-dist` with tests;
   - `pack.py manifest`;
   - the release key and `index.json` signing in `steam.yml`;
   - `/dl/*` from R2 in `apps/edge`;
   - `GET /api/version`.
2. **Bare launcher:**
   - the Tauri shell and self-update;
   - install, check and start a version, and show its logs;
   - `VOX_TOKEN_NOSAVE` in the client.
3. **Sign-in and profiles:** the loopback flow and device credentials, the keychain, `vox://`,
   profiles as flags.
4. **Packaging:** `launcher.yml` and installers; the scheme moves off the client's Info.plist.
5. **Resource packs:** `--pack`, the pack format, local install.
6. **Content packs:** the palette design, `required_packs`, the registry and review.
7. **Settings:** `settings.toml`, `--data-dir`, bindings in the launcher.
