# Vox on Steam

Steam installs, updates and uninstalls the game, so there is no installer: each platform's
depot is the client and the files it looks for beside it (`find_root` in
`bins/vox-client/src/main.rs`):

```
vox-client(.exe)
assets/
data/
```

`.github/workflows/steam.yml` builds the Windows and Linux depots for every `v*` tag, the same
tag `release.yml` puts live on vox.fail, so the Steam client always matches the servers. It
uploads them to a test branch (`beta`). Setting a build live for players is done by hand.

Every `v*` tag also attaches both builds to its GitHub release, whether or not the Steam upload
works: `vox-client-<tag>-windows-x64.zip`, `vox-client-<tag>-linux-x64.tar.gz` and their
`SHA256SUMS`. Each unpacks to one folder holding the client, `assets/` and `data/`. They are
also kept as the run's artifacts (`vox-client-windows`, `vox-client-linux`) for 90 days.

Block Avatar is a separate program and is not part of this app.

The release is made as a draft, filled, and then published, because a published release refuses
new files. A tag whose release is already published fails with a message: see
[deploy/README.md](../README.md#releasing).

## What the depot holds

`deploy/steam/stage.sh` builds each folder, the same way for both platforms (the workflow runs it
under bash on Windows too). It copies the client and the paths listed in
[`client-assets.txt`](client-assets.txt), then `data/`. It fails if a listed path matches
nothing, or if the folder lacks `data/blocks.json` or `assets/shaders`.

The list is the files the client loads. Each entry's comment names the code that loads it, and
the comments also say what is left out and why (Block Avatar's sets, portraits, sounds and
speech bubbles; the lead's early and variant models). Before you add a file to the client, add it
to the list too, or the depot won't have it.

Sizes, from a local stage of the release build: the staged `assets/` is 116 MB (the full folder
is 130 MB) and `data/` is 3.6 MB. Nearly all of the assets are the 41 character models, and each
is named in `data/characters.json`, so a player can be given any of them. The client binary is
the bigger part of a depot: 201 MB for the release build here.

## Setting it up (once)

### Steamworks (partner.steamgames.com)

1. **The app.** Pay the Steam Direct fee and create the app. Note its **App ID**.
2. **Depots** (SteamPipe → Depots). Make two, and note their ids:
   - Windows: Operating System **Windows**.
   - Linux: Operating System **Linux + SteamOS**. The Steam Deck uses this one.
3. **Launch options** (Installation → General Installation):
   - Windows: executable `vox-client.exe`, Operating System Windows.
   - Linux: executable `vox-client`, Operating System Linux + SteamOS.
4. **The Linux runtime**: choose **Steam Linux Runtime 3.0 (sniper)** for the app (under
   Installation). The workflow builds in that runtime's SDK, so the libraries match.
5. **Redistributables** (Installation → Redistributables): tick **Visual C++ Redist 2022**.
   Rust programs built for Windows need `vcruntime140.dll`.
6. **The test branch** (SteamPipe → Builds): add a branch named `beta`. A password on it keeps
   it to testers.
7. **Publish** (Publish → Prepare for Publishing). Nothing above takes effect until you do.

### A build account

The workflow signs in as a Steam account of its own, never yours:

1. Make a new Steam account for building.
2. In Steamworks (Users & Permissions → Manage Users), invite it with only **Edit App
   Metadata** and **Publish App Changes To Steam**, for this app only.
3. On any machine with steamcmd, sign in once: `steamcmd +login <account> +quit`. It asks for
   the password and the Steam Guard code (from the account's email, or the Steam app if it
   has the mobile authenticator).
4. That leaves a saved login in steamcmd's `config/config.vdf`. Encode it for GitHub:
   `base64 -w0 config/config.vdf`.

The saved login lasts a while but not forever. When it runs out, the upload fails with
"steamcmd did not report a finished build": repeat steps 3 and 4 and replace the secret.
steamcmd's own logs are kept as the `steam-build-logs` artifact when the upload fails.

### GitHub

1. **The environment.** Settings → Environments → New environment **`steam`**. Under
   Deployment branches and tags, allow only tags matching `v*`.
2. **Its secrets:**
   - `STEAM_USERNAME`: the build account's name.
   - `STEAM_CONFIG_VDF`: the base64 text from step 4 above.
3. **Repository variables** (Settings → Secrets and variables → Actions → Variables). They are
   the repository's, not the environment's, because the upload job checks `STEAM_APP_ID`
   before it enters the environment:
   - `STEAM_APP_ID`, `STEAM_DEPOT_WINDOWS`, `STEAM_DEPOT_LINUX`: the ids from Steamworks.
   - `STEAM_BRANCH` (optional): the test branch, `beta` if unset.

Until `STEAM_APP_ID` is set, the workflow still builds both depots and keeps them as artifacts
(`vox-client-windows`, `vox-client-linux`) to try, and skips the upload. A manual run from a
branch (Actions → Steam → Run workflow) does the same: only tags upload.

## Releasing

1. Update the README and `knowledge/` first ([Releasing](../README.md#releasing)), then tag a
   version (`v0.2.0`). `release.yml` deploys vox.fail; `steam.yml` uploads the client to
   `beta`.
2. In the Steam client: the game's Properties → Betas → `beta`. Play it on Windows, Linux and
   a Steam Deck.
3. In Steamworks (SteamPipe → Builds), set the build live on **default**. `upload.sh` refuses
   to do this itself.

To try the upload by hand, `deploy/steam/upload.sh --dry-run` prints the build script it would
run (its header lists the arguments). Before the first real upload, it's worth running that
script once through `steamcmd +login <account> +run_app_build -preview <script> +quit`, which
lists what would go in each depot without uploading.

The unmerged branch `origin/ci/installers` (bead `vox-u0m`) rewrites `release.yml`, which also
makes a `v*` tag's release, and adds `client-build.yml` and `nightly.yml`. Read
[deploy/README.md](../README.md#releasing) before it merges: its release step has to make the
release the draft-then-publish way that `steam.yml` now uses.

## Sign-in from the game, and where the client writes

The directory accepts a Steam ticket from the game (`POST /api/steam/ticket`, see
[docs/vox/README.md](../../docs/vox/README.md)). Its policy:

- Family-shared borrowers get their own Vox accounts. They do not sign in to the lender's.
- A player with a VAC ban is refused, and so is a player with a ban from this publisher. The
  directory reads both from Steam's answer.

`vox-client` writes `vox.log` next to the executable (the depot folder) when that folder is
writable, and to the player's own folder otherwise (`choose_dir` in
`bins/vox-client/src/applog.rs`). Its settings files (key bindings, voice, emotes and the
player's own levels) go to the game folder instead, because the client never calls
`files::set_user_dir`: `bins/vox-client/src/main.rs` sets only `files::set_base`. Preferring the
player's own folder for Steam installs is bead `vox-djz`.

## Not done yet

- **Signing in from the game.** The directory checks a Steam ticket at
  `POST /api/steam/ticket`, given `VOX_STEAM_PUBLISHER_KEY` (a publisher Web API key) and
  `VOX_STEAM_APP_ID` (see [docs/vox/README.md](../../docs/vox/README.md)). The client doesn't
  ask Steam for a ticket yet, so a Steam player still copies a launch code from the site into
  the game's launch options (Properties → General → Launch Options: `--token <code>`), and again
  each day, since the token lasts a day.
- **The Steam Deck.** Show Steam's on-screen keyboard where players type, check the HUD at
  1280×800, then ask for the Deck compatibility review in Steamworks.
- **macOS.** There is no macOS build. It needs a universal `.app`, a microphone usage
  description (for voice) and signing.
- **Size.** The depots carry the files the client loads, not all of `assets/`: see "What the
  depot holds". The client binary is the bigger part.
- **Pinning.** The workflow pins the runtime SDK to `3.0.20261110.268881`, the newest dated 3.0
  tag in the registry's tag list when it was pinned (the list is `/v2/steamrt/sniper/sdk/tags/list`
  on `registry.gitlab.steamos.cloud`; it needs a pull token from the realm named in its 401
  response). When Steam's runtime moves on, pick the newest dated 3.0 tag again and check the
  Steamworks runtime choice still matches.
