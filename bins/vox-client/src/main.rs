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
//! `--pack <dir>` (repeatable, or `--pack=<dir>`) puts an unpacked resource pack folder, one holding
//! a `pack.json`, over the game's files: block tiles, ambience and fonts that a pack lists are read
//! from it instead of `assets/`, the last `--pack` first. A pack that is not a resource pack, is
//! for another protocol, or does not match its `pack.json` is left out, and `vox.log` says why.
//! The browser client takes no packs.
//!
//! The studio intro plays first, over the world while it loads (`vox_client::intro`); any key,
//! click or button skips it, and `--no-intro` (or `VOX_NO_INTRO=1`) leaves it out.
//!
//! `--steam-sign-in` (or Steam starting the game) signs in with the Steam client's ticket instead
//! of a token, through the directory (`--directory`, default `https://vox.fail`). It needs the
//! `steam` feature (`steam.rs`); without it the start says so and goes on as a guest.
//!
//! Without a token on the command line, the client uses a `vox://login/<code>` link if one is
//! given (the site's "Open in the desktop app" button), else the code saved by an earlier start
//! (`launch.rs`). A code given by `--token` or `VOX_TOKEN` is saved for the next start; a link's
//! code is used for that start only. With `VOX_TOKEN_NOSAVE=1`, a `VOX_TOKEN` code is used for that
//! start only and not saved (the desktop launcher passes its codes this way). An expired code is
//! ignored and the next source is tried.

// a release build on Windows opens no console window beside the game (as block_avatar)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod applog;
#[cfg(not(target_arch = "wasm32"))]
mod launch;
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
    // settings, bindings and levels share vox.log's folder (the program's, or the player's own
    // for a Steam or macOS install: applog::user_dir)
    vox_world::files::set_user_dir(applog::user_dir());
    let args: Vec<String> = std::env::args().collect();
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1).cloned());
    let root = find_root();
    vox_world::files::set_base(root.clone());
    #[cfg(not(target_arch = "wasm32"))]
    vox_world::files::set_overlays(load_packs(&pack_args(&args), &root));
    #[cfg(not(target_arch = "wasm32"))]
    let token = {
        let nosave = launch::nosave(std::env::var("VOX_TOKEN_NOSAVE").ok().as_deref());
        launch_token(&args, arg("--token"), std::env::var("VOX_TOKEN").ok(), nosave, &arg("--directory").unwrap_or_else(|| DEFAULT_DIRECTORY.into()))
    };
    #[cfg(target_arch = "wasm32")]
    let token = arg("--token").or_else(|| std::env::var("VOX_TOKEN").ok()).filter(|t| !t.trim().is_empty());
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

/// The launch code for this start, in order: `--token`, `VOX_TOKEN`, a `vox://login` link anywhere
/// on the command line, the Steam sign-in (when asked, or Steam started the game), and the code an
/// earlier start saved. A code from `--token` or `VOX_TOKEN` is saved for the next start; a link's
/// is not, because any web page can open a link. With `nosave` (`VOX_TOKEN_NOSAVE=1`), a code from
/// `VOX_TOKEN` is not saved either: the launcher keeps its own copy. Each code is checked for its
/// expiry first (in `launch::first_good`), so an expired one is skipped and the next source is tried.
#[cfg(not(target_arch = "wasm32"))]
fn launch_token(args: &[String], flag: Option<String>, env: Option<String>, nosave: bool, directory: &str) -> Option<String> {
    let dir = vox_world::files::user_dir();
    let now = launch::now_unix();
    let mut handed = Vec::new();
    for (source, code) in [("--token", flag), ("VOX_TOKEN", env)] {
        if let Some(code) = code.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) {
            handed.push(launch::Handed { source, code, link: false });
        }
    }
    for code in args.iter().filter_map(|a| launch::parse_launch_url(a)) {
        handed.push(launch::Handed { source: "a link", code, link: true });
    }
    let mut notes = Vec::new();
    let good = launch::first_good(&handed, now, &mut notes);
    for note in &notes {
        vox_world::note!("{note}");
    }
    if let Some((h, name)) = good {
        if h.link {
            vox_world::note!("[launch] signing in as {name} from a link");
        } else if h.source == "VOX_TOKEN" && nosave {
            vox_world::note!("[launch] signing in as {name} for this start only");
        } else {
            launch::remember(&dir, &h.code);
        }
        return Some(h.code);
    }
    steam::sign_in_if_asked(args, directory).or_else(|| launch::load_saved(&dir, now))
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

/// The folders given as `--pack <dir>` or `--pack=<dir>`, in order. A following flag is not a value.
#[cfg(not(target_arch = "wasm32"))]
fn pack_args(args: &[String]) -> Vec<String> {
    let mut dirs = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if a == "--pack" {
            if let Some(v) = args.get(i + 1).filter(|v| !v.starts_with("--")) {
                dirs.push(v.clone());
            }
        } else if let Some(v) = a.strip_prefix("--pack=").filter(|v| !v.is_empty()) {
            dirs.push(v.to_string());
        }
    }
    dirs
}

/// The resource packs to put over `assets/`, in the order given. A folder that fails any check is
/// skipped with a note naming it and why; the game starts either way.
#[cfg(not(target_arch = "wasm32"))]
fn load_packs(dirs: &[String], root: &std::path::Path) -> Vec<vox_world::files::PackOverlay> {
    let mut packs = Vec::new();
    for d in dirs {
        match load_pack(std::path::Path::new(d), root) {
            Ok(p) => packs.push(p),
            Err(why) => vox_world::note!("[pack] {d}: left out: {why}"),
        }
    }
    packs
}

#[cfg(not(target_arch = "wasm32"))]
fn load_pack(dir: &std::path::Path, root: &std::path::Path) -> Result<vox_world::files::PackOverlay, String> {
    use vox_dist::pack::{PackKind, PackManifest, check_dir, resource_path_ok};
    let bytes = std::fs::read(dir.join("pack.json")).map_err(|e| format!("can't read pack.json: {e}"))?;
    let (m, _name) = PackManifest::parse(&bytes).map_err(|e| e.to_string())?;
    if m.kind != PackKind::Resource {
        return Err(format!("{:?} is not a resource pack", m.id));
    }
    if !m.supports(vox_core::wire::PROTOCOL) {
        return Err(format!("{:?} is not for protocol {}", m.id, vox_core::wire::PROTOCOL));
    }
    check_dir(dir, &m).map_err(|e| e.to_string())?;
    // only what the base ships can be replaced, and only the kinds of file a resource pack may name
    // (the manifest check already holds to that; this keeps the reader safe on its own)
    let assets = root.join("assets");
    let mut files = std::collections::HashSet::new();
    for f in &m.files {
        if resource_path_ok(&f.path) && assets.join(&f.path).is_file() {
            files.insert(f.path.clone());
        } else {
            vox_world::note!("[pack] {}: {} is not a file the game ships, ignored", m.id, f.path);
        }
    }
    vox_world::note!("[pack] {} {}: {} files over the game's", m.id, m.version, files.len());
    Ok(vox_world::files::PackOverlay { dir: dir.to_path_buf(), files })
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pack_args_are_collected_in_order() {
        let a = args(&["vox-client", "--pack", "one", "--name", "Sam", "--pack=two", "--pack", "three"]);
        assert_eq!(pack_args(&a), ["one", "two", "three"]);
    }

    #[test]
    fn pack_args_skip_a_missing_value() {
        assert!(pack_args(&args(&["vox-client", "--pack"])).is_empty());
        assert!(pack_args(&args(&["vox-client", "--pack", "--watch"])).is_empty());
        assert!(pack_args(&args(&["vox-client", "--pack="])).is_empty());
    }

    #[test]
    fn a_bad_pack_folder_is_left_out() {
        let none = std::env::temp_dir().join("vox-client-no-such-pack");
        let packs = load_packs(&[none.to_string_lossy().into_owned()], &find_root());
        assert!(packs.is_empty());
    }
}
