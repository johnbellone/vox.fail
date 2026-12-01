# Vox Launcher: the page

The launcher's window is a Tauri app (`bins/vox-launcher`, its own Cargo workspace). This folder
is the page it shows: Bun, React 19 and Mantine 9, with the site's colours.

```bash
bun install                # at the repository root
cd apps/launcher
bun run build              # writes dist/, which the Tauri app loads
bun run typecheck
bun test
```

Build the page before the Rust app: `generate_context!` reads `dist/`.

```bash
cd bins/vox-launcher
cargo test
```

The page calls only the commands in `bins/vox-launcher/src/lib.rs` (`src/api.ts`):

- `launcher_info`, `check_update`, `install_update`: the launcher's own version and updates.
- `versions_state`, `install_channel`, `start_game`, `game_log_tail`: the game (`src/Play.tsx`).

It listens to three events from Rust: `install-progress`, `game-line` and `game-exit`. It makes no
network requests of its own; the updater and every download run in Rust.

## Trying the Play panel against a local server

A release build trusts the key it was built with (`VOX_RELEASE_PUBKEY` at build time, 64 hex
digits) and downloads only from `https://vox.fail`. Without a key, the Play panel says "this
build has no release key". A debug build (`cargo run` or `cargo tauri dev`) also reads
`VOX_RELEASE_PUBKEY` and `VOX_DL_BASE` (for example `http://127.0.0.1:8000`) from the
environment. Over http only `127.0.0.1` and `localhost` are accepted. A release build ignores both.
