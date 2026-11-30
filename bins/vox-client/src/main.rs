//! The desktop client: `vox-client --token <launch code> [--world ws://host:7780/ws]`.
//!
//! The launch code comes from the directory's page ("Copy launch code"); it says who you are
//! and what you look like. Without one, `--model models/dog.glb --name Sam` joins a world
//! that lets guests in. `--world` defaults to the Void at vox.fail (`--world
//! ws://127.0.0.1:7780/ws` for one on this machine). `--detail browser` or `--detail mobile`
//! draws and keeps as little as a browser or a phone would (`vox_world::detail`), to try them.
//! `--far-<key> <value>` (or `--far-<key>=<value>`) overrides one of its far-field numbers, such
//! as `--far-march 0` or `--far-march_m 1500`; `VOX_FAR_<KEY>` in the environment does the same,
//! and the command line wins. The keys are in `vox_world::detail::OVERRIDE_KEYS`.
//!
//! The studio intro plays first, over the world while it loads (`vox_client::intro`); any key,
//! click or button skips it, and `--no-intro` (or `VOX_NO_INTRO=1`) leaves it out.
//!
//! `--steam-sign-in` (or Steam starting the game) signs in with the Steam client's ticket instead
//! of a token, through the directory (`--directory`, default `https://vox.fail`). It needs the
//! `steam` feature (`steam.rs`); without it the start says so and goes on as a guest.

// a release build on Windows opens no console window beside the game (as block_avatar)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod applog;
#[cfg(not(target_arch = "wasm32"))]
mod steam;

use std::path::PathBuf;

/// Where the Void is.
const DEFAULT_WORLD: &str = "wss://vox.fail/w/7780/ws";
/// The directory that exchanges a Steam ticket for a launch token (`--directory` to change it).
#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_DIRECTORY: &str = "https://vox.fail";

fn main() {
    // first, so that what happens after it (and any panic) reaches vox.log
    applog::init();
    let args: Vec<String> = std::env::args().collect();
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1).cloned());
    let root = find_root();
    vox_world::files::set_base(root.clone());
    let token = arg("--token").or_else(|| std::env::var("VOX_TOKEN").ok()).filter(|t| !t.trim().is_empty());
    // no token given: a Steam player signs in with Steam, if asked (or Steam started the game)
    #[cfg(not(target_arch = "wasm32"))]
    let token = token.or_else(|| steam::sign_in_if_asked(&args, &arg("--directory").unwrap_or_else(|| DEFAULT_DIRECTORY.into())));
    let start = vox_client::Start {
        url: vox_world::client::ws_url(&arg("--world").unwrap_or_else(|| DEFAULT_WORLD.into())),
        token,
        name: arg("--name").unwrap_or_default(),
        model: arg("--model").unwrap_or_default(),
        wear: arg("--wear").map(|w| w.split(',').map(String::from).collect()).unwrap_or_default(),
        canvas: None,
        // --watch: look at the world without joining it
        watch: args.iter().any(|a| a == "--watch"),
        // the in-world editor is a page feature: only the browser client starts it
        edit: false,
        detail: arg("--detail"),
        far: far_overrides(&args),
        intro: !args.iter().any(|a| a == "--no-intro") && std::env::var("VOX_NO_INTRO").map_or(true, |v| v.is_empty() || v == "0"),
    }
    .from_token();
    vox_client::app(start, root.join("assets").to_string_lossy().into_owned()).run();
}

/// The far-field overrides as `key=value` pairs: `--far-<key>` on the command line, else the
/// `VOX_FAR_<KEY>` environment variable.
fn far_overrides(args: &[String]) -> Vec<String> {
    vox_world::detail::OVERRIDE_KEYS
        .iter()
        .filter_map(|key| {
            let flag = format!("--far-{key}");
            let inline = format!("{flag}=");
            let from_args = args.iter().enumerate().find_map(|(i, a)| {
                if a.as_str() == flag {
                    // a following flag is not this flag's value
                    args.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
                } else {
                    a.strip_prefix(inline.as_str()).map(String::from)
                }
            });
            let value = from_args.or_else(|| std::env::var(format!("VOX_FAR_{}", key.to_ascii_uppercase())).ok().filter(|v| !v.trim().is_empty()))?;
            Some(format!("{key}={value}"))
        })
        .collect()
}

/// The folder holding data/ and assets/: here, or above the executable.
fn find_root() -> PathBuf {
    let mut tries = vec![PathBuf::from(".")];
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1).take(4) {
            tries.push(dir.to_path_buf());
        }
    }
    tries
        .into_iter()
        .find(|p| p.join("data/blocks.json").exists() && p.join("assets").is_dir())
        .map(|p| p.canonicalize().unwrap_or(p))
        .unwrap_or_else(|| PathBuf::from("."))
}
