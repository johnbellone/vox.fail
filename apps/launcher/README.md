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

The page calls only the three commands in `bins/vox-launcher/src/lib.rs` (`src/api.ts`). It makes
no network requests of its own; the updater runs in Rust.
