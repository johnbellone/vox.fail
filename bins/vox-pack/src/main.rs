//! `vox-pack`: builds, lists and verifies resource packs (docs/design/resource-packs.md, section 8).
//!
//! `build` turns a folder into an unsigned manifest (the body only). `list` and `verify` read a
//! manifest and, given the folder, check every file's length and hash. The rules are in
//! `vox_core::pack`; this tool reads files and prints. Signing and keygen come in a later step.
//!
//! How `build` picks a file's kind (resource-packs.md section 2). The first matching row wins;
//! a file that matches no row is refused, so the list of kinds stays closed.
//!
//! | Path or extension | Kind | Format tag |
//! | --- | --- | --- |
//! | a `shaders` folder; `.wgsl`, `.wesl`, `.glsl`, `.spv` | refused | |
//! | `.wasm`; `.js`, `.lua`, `.py`, `.sh` | refused | |
//! | `textures/<map>.<px>.<format>.ktx2` | texture | `ktx2-<format>` |
//! | `blocks.json`, `shapes.json`, `reactions.json`, `materials.json` (any folder) | blocks, shapes, reactions, materials | `json` |
//! | other `.json` under a `props` folder | prop | `json` |
//! | other `.json` | data | `json` |
//! | `.voxp` | prop | `voxp` |
//! | `.glb` | model | `glb` |
//! | `.png` | image | `png` |
//! | `.wav` | sound | `wav` |
//! | `.ttf` | font | `ttf` |
//! | `.txt` under a `fonts` folder (its licence) | font | `txt` |
//!
//! `cargo run -p vox-pack -- build source/packs/vox-textures --name vox-textures --version 1 --publisher <hex>`

use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

use vox_core::pack::{self, Entry, FileCheck, Kind, Manifest, PackId};

const USAGE: &str = "usage:
  vox-pack build <dir> --name <n> --version <v> --publisher <hex> [--out <file>]
  vox-pack list [--unsigned] <file>
  vox-pack verify [--unsigned] [--official --official-key <hex>] <file> [<dir>]";

/// How much of a file is read at a time when hashing it.
const BUF: usize = 1 << 16;

/// The most bytes read from a manifest file: the body's cap plus the 64-byte Ed25519 signature
/// (the cap `pack::verify` uses). A longer file is refused before it is read.
const MANIFEST_READ_CAP: u64 = pack::MAX_BODY_BYTES as u64 + 64;

/// Why a command stopped: a bad command line (exit 2) or a check that failed (exit 1).
enum Stop {
    Usage(String),
    Failed(String),
}

impl From<String> for Stop {
    fn from(msg: String) -> Stop {
        Stop::Failed(msg)
    }
}

fn usage(msg: &str) -> Stop {
    Stop::Usage(msg.to_string())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = match command.as_str() {
        "build" => build_cmd(args),
        "list" => list_cmd(args),
        "verify" => verify_cmd(args),
        _ => Err(Stop::Usage(format!("unknown command {command}"))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stop::Usage(msg)) => {
            eprintln!("error: {msg}\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Stop::Failed(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// The flags and the plain arguments of one command. Each command says which flags it takes.
#[derive(Default)]
struct Opts {
    name: Option<String>,
    version: Option<String>,
    publisher: Option<String>,
    out: Option<PathBuf>,
    unsigned: bool,
    official: bool,
    official_key: Option<String>,
    files: Vec<PathBuf>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Opts, Stop> {
    let mut o = Opts::default();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--name" => o.name = Some(value(&mut args, &arg)?),
            "--version" => o.version = Some(value(&mut args, &arg)?),
            "--publisher" => o.publisher = Some(value(&mut args, &arg)?),
            "--out" => o.out = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--official-key" => o.official_key = Some(value(&mut args, &arg)?),
            "--unsigned" => o.unsigned = true,
            "--official" => o.official = true,
            flag if flag.starts_with("--") => return Err(Stop::Usage(format!("unknown flag {flag}"))),
            _ => o.files.push(PathBuf::from(&arg)),
        }
    }
    Ok(o)
}

fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, Stop> {
    args.next().ok_or_else(|| Stop::Usage(format!("{flag} needs a value")))
}

/// Refuses any flag the command does not take, so a typo or a misplaced flag is not ignored.
fn reject_unless(o: &Opts, cmd: &str, allowed: &[&str]) -> Result<(), Stop> {
    let present = [
        ("--name", o.name.is_some()),
        ("--version", o.version.is_some()),
        ("--publisher", o.publisher.is_some()),
        ("--out", o.out.is_some()),
        ("--unsigned", o.unsigned),
        ("--official", o.official),
        ("--official-key", o.official_key.is_some()),
    ];
    for (flag, on) in present {
        if on && !allowed.contains(&flag) {
            return Err(Stop::Usage(format!("{cmd} does not take {flag}")));
        }
    }
    Ok(())
}

fn build_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "build", &["--name", "--version", "--publisher", "--out"])?;
    let [dir] = o.files.as_slice() else {
        return Err(usage("build needs one folder"));
    };
    let name = o.name.ok_or_else(|| usage("build needs --name"))?;
    let version: u32 = o
        .version
        .ok_or_else(|| usage("build needs --version"))?
        .parse()
        .map_err(|_| usage("--version is a whole number"))?;
    let publisher = pack::key_from_hex(&o.publisher.ok_or_else(|| usage("build needs --publisher"))?)
        .map_err(|e| usage(&e))?;
    let (written, entries) = build(dir, &name, version, publisher, o.out.as_deref())?;
    println!("wrote {} ({entries} entries, unsigned)", written.display());
    Ok(())
}

fn list_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "list", &["--unsigned"])?;
    let [file] = o.files.as_slice() else {
        return Err(usage("list needs one file"));
    };
    let loaded = load(&read(file)?, o.unsigned, None)?;
    print!("{}", list_text(&loaded));
    Ok(())
}

fn verify_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "verify", &["--unsigned", "--official", "--official-key"])?;
    // The official key is not built in yet (step R2.4), so --official takes it by hand.
    let official = match (o.official, &o.official_key) {
        (true, Some(hex)) => Some(pack::key_from_hex(hex).map_err(|e| usage(&e))?),
        (true, None) => return Err(usage("--official needs --official-key <hex> until the official key is built in")),
        (false, Some(_)) => return Err(usage("--official-key needs --official")),
        (false, None) => None,
    };
    let (file, dir) = match o.files.as_slice() {
        [file] => (file, None),
        [file, dir] => (file, Some(dir.as_path())),
        _ => return Err(usage("verify needs a file and, optionally, a folder")),
    };
    let loaded = load(&read(file)?, o.unsigned, official)?;
    let m = &loaded.manifest;
    match loaded.id {
        Some(id) => println!("signature ok: {} version {}, id {}", m.name, m.version, id.to_hex()),
        None => println!("unsigned: {} version {}, signature not checked", m.name, m.version),
    }
    match dir {
        Some(dir) => {
            verify_folder(m, dir)?;
            println!("files ok: {} entries match {}", m.entries.len(), dir.display());
        }
        None => println!("files not checked: give the folder to check every file"),
    }
    Ok(())
}

/// Reads a manifest file. A file longer than a signed manifest can be is refused before it is read,
/// and reading stops one byte past that, so a file that grows meanwhile cannot fill memory.
/// `pack::verify` and `pack::decode` refuse anything over their own caps.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let at = path.display();
    let file = fs::File::open(path).map_err(|e| format!("{at}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{at}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{at}: not a plain file"));
    }
    if meta.len() > MANIFEST_READ_CAP {
        return Err(format!("{at}: {} bytes; a manifest is at most {MANIFEST_READ_CAP}", meta.len()));
    }
    let mut bytes = Vec::new();
    file.take(MANIFEST_READ_CAP + 1).read_to_end(&mut bytes).map_err(|e| format!("{at}: {e}"))?;
    Ok(bytes)
}

/// A manifest read from a file, with the id of its signed file when it had one.
struct Loaded {
    manifest: Manifest,
    id: Option<PackId>,
}

/// Reads a manifest. A signed file is checked with `pack::verify`, trusting only the official key
/// when one is given. An unsigned one (what `build` writes) is decoded and, with a key, its
/// publisher is compared with it.
fn load(bytes: &[u8], unsigned: bool, official: Option<[u8; 32]>) -> Result<Loaded, String> {
    if unsigned {
        let manifest = pack::decode(bytes)?;
        if official.is_some_and(|key| key != manifest.publisher) {
            return Err("this pack's publisher is not the official key".into());
        }
        return Ok(Loaded { manifest, id: None });
    }
    let verified = pack::verify(bytes, |key| official.is_none_or(|o| o == *key))?;
    Ok(Loaded { manifest: verified.manifest, id: Some(verified.id) })
}

/// The text `list` prints: the header, the dependencies, then one line per entry.
fn list_text(l: &Loaded) -> String {
    let m = &l.manifest;
    let mut out = format!("pack {} version {}\npublisher {}\n", m.name, m.version, pack::key_hex(&m.publisher));
    match l.id {
        Some(id) => out += &format!("id {}\n", id.to_hex()),
        None => out += "unsigned\n",
    }
    out += &format!("depends {}\n", m.depends.len());
    for d in &m.depends {
        out += &format!("  {} min {} by {}\n", d.name, d.min_version, pack::key_hex(&d.publisher));
    }
    out += &format!("entries {}\n", m.entries.len());
    for e in &m.entries {
        out += &format!(
            "  {} {} {} px {} bytes {} {}\n",
            e.path,
            kind_name(e.kind),
            e.format,
            e.px,
            e.len,
            pack::key_hex(&e.hash)
        );
    }
    out
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Blocks => "blocks",
        Kind::Shapes => "shapes",
        Kind::Reactions => "reactions",
        Kind::Materials => "materials",
        Kind::Texture => "texture",
        Kind::Prop => "prop",
        Kind::Model => "model",
        Kind::Sound => "sound",
        Kind::Font => "font",
        Kind::Image => "image",
        Kind::Data => "data",
    }
}

/// Hashes every file under `dir` into an unsigned manifest and writes its body to `out`, or to
/// `<dir>.manifest` beside the folder. Returns the file written and the number of entries.
fn build(
    dir: &Path,
    name: &str,
    version: u32,
    publisher: [u8; 32],
    out: Option<&Path>,
) -> Result<(PathBuf, usize), String> {
    pack::check_name(name)?;
    if !fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?.file_type().is_dir() {
        return Err(format!("{} is not a plain folder (a link is refused)", dir.display()));
    }
    // worked out first, so a folder with no usable name is refused before it is hashed
    let path = match out {
        Some(p) => p.to_path_buf(),
        None => default_out(dir)?,
    };
    let mut paths = Vec::new();
    walk(dir, dir, &mut paths)?;
    paths.sort();
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        pack::check_path(&path).map_err(|e| format!("{path}: {e}"))?;
        let (kind, format, px) = classify(&path)?;
        let (len, hash) = hash_file(&dir.join(&path))?;
        entries.push(Entry { path, kind, format, px, len, hash });
    }
    if entries.is_empty() {
        return Err(format!("{} has no files to pack", dir.display()));
    }
    let manifest = Manifest {
        format: pack::FORMAT,
        name: name.to_string(),
        version,
        publisher,
        depends: Vec::new(),
        entries,
        mirrors: Vec::new(),
    };
    let body = pack::encode(&manifest);
    // the checks `verify` makes, so a folder that would fail is refused here
    pack::decode(&body).map_err(|e| format!("{}: {e}", dir.display()))?;
    fs::write(&path, &body).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, manifest.entries.len()))
}

/// `<dir>.manifest` beside the folder. `components` drops a trailing `/`, so `packs/vox-textures/`
/// gives `packs/vox-textures.manifest`. A folder with no name of its own (`.`, `..`) needs `--out`.
fn default_out(dir: &Path) -> Result<PathBuf, String> {
    let base: PathBuf = dir.components().filter(|c| !matches!(c, Component::CurDir)).collect();
    if base.file_name().is_none() {
        return Err(format!("{}: give --out for a folder without a name", dir.display()));
    }
    let mut name = base.into_os_string();
    name.push(".manifest");
    Ok(PathBuf::from(name))
}

/// Adds the files under `dir` to `out` as paths relative to `root`, with `/` between parts.
/// Symbolic links are refused: a link could point outside the pack.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let mut children = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        children.push(entry.map_err(|e| format!("{}: {e}", dir.display()))?.path());
    }
    children.sort();
    for child in children {
        let rel = rel_text(child.strip_prefix(root).map_err(|_| format!("{}: outside the folder", child.display()))?)?;
        let file_type = fs::symlink_metadata(&child).map_err(|e| format!("{rel}: {e}"))?.file_type();
        if file_type.is_symlink() {
            return Err(format!("{rel}: symbolic links are refused"));
        } else if file_type.is_dir() {
            walk(root, &child, out)?;
        } else if file_type.is_file() {
            out.push(rel);
        } else {
            return Err(format!("{rel}: only plain files and folders can be packed"));
        }
    }
    Ok(())
}

fn rel_text(path: &Path) -> Result<String, String> {
    let parts: Option<Vec<&str>> = path.components().map(|c| c.as_os_str().to_str()).collect();
    parts.map(|p| p.join("/")).ok_or_else(|| format!("{}: names must be UTF-8", path.display()))
}

/// The kind, format tag and texture size of a file, from its logical path (section 2). Shaders,
/// WASM and scripts are refused by their folder or extension. Any extension not listed is refused
/// too, so the list stays closed like the kinds.
fn classify(path: &str) -> Result<(Kind, String, u16), String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    if path.split('/').any(|part| part == "shaders") || matches!(ext, "wgsl" | "wesl" | "glsl" | "spv") {
        return Err(format!("{path}: shaders are never packed"));
    }
    if ext == "wasm" {
        return Err(format!("{path}: WASM is never packed"));
    }
    if matches!(ext, "js" | "lua" | "py" | "sh") {
        return Err(format!("{path}: scripts are never packed"));
    }
    let plain = |kind: Kind, format: &str| Ok((kind, format.to_string(), 0));
    match ext {
        "ktx2" => texture(path),
        "json" => {
            let kind = match name {
                "blocks.json" => Kind::Blocks,
                "shapes.json" => Kind::Shapes,
                "reactions.json" => Kind::Reactions,
                "materials.json" => Kind::Materials,
                _ if path.split('/').any(|part| part == "props") => Kind::Prop,
                _ => Kind::Data,
            };
            plain(kind, "json")
        }
        "voxp" => plain(Kind::Prop, "voxp"),
        "glb" => plain(Kind::Model, "glb"),
        "png" => plain(Kind::Image, "png"),
        "wav" => plain(Kind::Sound, "wav"),
        "ttf" => plain(Kind::Font, "ttf"),
        "txt" if path.split('/').any(|part| part == "fonts") => plain(Kind::Font, "txt"),
        _ => Err(format!("{path}: no kind for this file type (refused)")),
    }
}

/// `textures/<map>.<px>.<format>.ktx2`: a texture array, with its size and the tag `ktx2-<format>`.
fn texture(path: &str) -> Result<(Kind, String, u16), String> {
    let shape = || format!("{path}: a .ktx2 file must be named textures/<map>.<px>.<format>.ktx2");
    let rest = path.strip_prefix("textures/").filter(|r| !r.contains('/')).ok_or_else(shape)?;
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.len() != 4 || parts[3] != "ktx2" || parts[0].is_empty() || parts[2].is_empty() {
        return Err(shape());
    }
    let px: u16 = parts[1].parse().ok().filter(|px| *px > 0).ok_or_else(shape)?;
    Ok((Kind::Texture, format!("ktx2-{}", parts[2]), px))
}

/// Hashes one file with BLAKE3, reading it in pieces. Returns its length and hash. The file is
/// opened once and checked through that handle, so a path that `walk` saw as a plain file cannot
/// be swapped for a link or a special file before it is read.
fn hash_file(path: &Path) -> Result<(u64, [u8; 32]), String> {
    let at = path.display();
    let file = fs::File::open(path).map_err(|e| format!("{at}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{at}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{at}: not a plain file"));
    }
    let max = pack::max_file_bytes();
    if meta.len() > max {
        return Err(format!("{at}: {} bytes; the largest file is {max} bytes", meta.len()));
    }
    // one byte past the cap, so a file that grows while it is read is caught too
    let mut reader = file.take(max + 1);
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("{at}: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max {
            return Err(format!("{at}: grew past {max} bytes while it was read"));
        }
        hasher.update(&buf[..n]);
    }
    Ok((total, *hasher.finalize().as_bytes()))
}

/// Opens the file an entry names under `dir`. Each folder on the way must be a plain folder, and
/// the file must be a plain file as the open handle reports it: a link anywhere on the way would
/// point outside the pack.
fn open_entry(dir: &Path, rel: &str) -> Result<fs::File, String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut at = dir.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        at.push(part);
        let meta = fs::symlink_metadata(&at).map_err(|e| e.to_string())?;
        let last = i + 1 == parts.len();
        let plain = if last { meta.is_file() } else { meta.is_dir() };
        if !plain {
            return Err("not a plain file or folder (a link is refused)".into());
        }
    }
    let file = fs::File::open(&at).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a plain file".into());
    }
    Ok(file)
}

/// Checks every entry of `m` against the file of the same path under `dir`: its length, then its
/// hash, streamed. A link or a missing file fails.
fn verify_folder(m: &Manifest, dir: &Path) -> Result<(), String> {
    let mut buf = vec![0u8; BUF];
    for e in &m.entries {
        let problem = |why: String| format!("{}: {why}", e.path);
        let file = open_entry(dir, &e.path).map_err(&problem)?;
        // one byte past the entry's length, so FileCheck sees a file that grows
        let mut reader = file.take(e.len.saturating_add(1));
        let mut check = FileCheck::new(e);
        loop {
            let n = reader.read(&mut buf).map_err(|err| problem(err.to_string()))?;
            if n == 0 {
                break;
            }
            check.update(&buf[..n]).map_err(&problem)?;
        }
        check.finish().map_err(&problem)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLISHER: [u8; 32] = [7; 32];

    /// A fresh folder under the system temp dir. The name carries the process id, so two runs of
    /// the tests do not share a folder.
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vox-pack-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp folder");
        dir
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().expect("a parent folder")).expect("folder");
        fs::write(path, bytes).expect("file");
    }

    fn sample_folder(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        put(&dir, "blocks.json", b"[]");
        put(&dir, "textures/colour.256.bc.ktx2", b"ktx2 bytes");
        put(&dir, "props/cart.voxp", b"VOXP");
        put(&dir, "models/dog.glb", b"glTF");
        dir
    }

    #[test]
    fn build_then_verify_unsigned() {
        let dir = sample_folder("build");
        let (out, n) = build(&dir, "vox-test", 3, PUBLISHER, None).expect("build");
        assert_eq!(out, default_out(&dir).expect("a default name"));
        assert!(out.exists(), "the manifest is written beside the folder");
        assert_eq!(n, 4);
        let bytes = fs::read(&out).expect("manifest");
        let loaded = load(&bytes, true, None).expect("unsigned manifest decodes");
        let m = &loaded.manifest;
        assert_eq!((m.name.as_str(), m.version), ("vox-test", 3));
        let paths: Vec<&str> = m.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["blocks.json", "models/dog.glb", "props/cart.voxp", "textures/colour.256.bc.ktx2"]);
        let texture = m.entries.iter().find(|e| e.path.starts_with("textures/")).expect("texture entry");
        assert_eq!((texture.kind, texture.px, texture.format.as_str()), (Kind::Texture, 256, "ktx2-bc"));

        verify_folder(m, &dir).expect("the folder matches its manifest");
        // the same length with other bytes fails the hash; a longer file fails the length
        put(&dir, "models/dog.glb", b"glXF");
        assert!(verify_folder(m, &dir).is_err(), "a changed file must fail");
        put(&dir, "models/dog.glb", b"glTF!");
        assert!(verify_folder(m, &dir).is_err(), "a longer file must fail");
        put(&dir, "models/dog.glb", b"glTF");
        verify_folder(m, &dir).expect("restored file matches again");

        let mut padded = bytes.clone();
        padded.push(0);
        assert!(load(&padded, true, None).is_err(), "bytes after the manifest must fail");
    }

    #[test]
    fn list_shows_each_entry() {
        let dir = sample_folder("list");
        let (out, _) = build(&dir, "vox-test", 1, PUBLISHER, None).expect("build");
        let loaded = load(&fs::read(&out).expect("manifest"), true, None).expect("decode");
        let text = list_text(&loaded);
        assert!(text.contains("pack vox-test version 1\n"), "{text}");
        assert!(text.contains("unsigned\n"), "{text}");
        assert!(text.contains("  textures/colour.256.bc.ktx2 texture ktx2-bc px 256 bytes 10 "), "{text}");
        assert!(text.contains("  props/cart.voxp prop voxp px 0 bytes 4 "), "{text}");
    }

    #[test]
    fn official_key_must_match_the_publisher() {
        let dir = sample_folder("official");
        let (out, _) = build(&dir, "vox-test", 1, PUBLISHER, None).expect("build");
        let bytes = fs::read(&out).expect("manifest");
        assert!(load(&bytes, true, Some([9; 32])).is_err(), "another key must fail");
        assert!(load(&bytes, true, Some(PUBLISHER)).is_ok(), "the publisher's own key passes");
    }

    #[test]
    fn texture_name_sets_px_and_tag() {
        assert_eq!(classify("textures/colour.256.bc.ktx2"), Ok((Kind::Texture, "ktx2-bc".into(), 256)));
        assert_eq!(classify("textures/normal.512.astc.ktx2"), Ok((Kind::Texture, "ktx2-astc".into(), 512)));
        for bad in [
            "colour.256.bc.ktx2",
            "textures/colour.bc.ktx2",
            "textures/colour.0.bc.ktx2",
            "textures/colour.big.bc.ktx2",
            "textures/a/colour.256.bc.ktx2",
        ] {
            assert!(classify(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn refuses_shaders_wasm_and_scripts() {
        for path in [
            "shaders/block.wesl",
            "fx/far.wgsl",
            "fx/a.glsl",
            "fx/a.spv",
            "lib/x.wasm",
            "ui/menu.js",
            "lib/tool.lua",
            "tools/run.py",
            "run.sh",
        ] {
            assert!(classify(path).is_err(), "{path} must be refused");
        }
        let dir = temp_dir("refuse");
        put(&dir, "fx/block.wgsl", b"fn main() {}");
        assert!(build(&dir, "vox-test", 1, PUBLISHER, None).is_err(), "a shader in the folder stops the build");
        assert!(!default_out(&dir).expect("a default name").exists(), "nothing is written when the build is refused");
    }

    #[test]
    fn build_refuses_bad_names_and_links() {
        let upper = temp_dir("upper");
        put(&upper, "Bad.json", b"{}");
        assert!(build(&upper, "vox-test", 1, PUBLISHER, None).is_err(), "an upper-case name is refused");

        let device = temp_dir("device");
        put(&device, "con.png", b"png");
        assert!(build(&device, "vox-test", 1, PUBLISHER, None).is_err(), "a Windows device name is refused");

        #[cfg(unix)]
        {
            let link = temp_dir("link");
            put(&link, "blocks.json", b"[]");
            std::os::unix::fs::symlink(link.join("blocks.json"), link.join("alias.json")).expect("symlink");
            assert!(build(&link, "vox-test", 1, PUBLISHER, None).is_err(), "a symbolic link is refused");
        }
    }

    #[test]
    fn default_out_drops_a_trailing_slash() {
        assert_eq!(
            default_out(Path::new("build/packs/vox-textures/")).expect("a name"),
            PathBuf::from("build/packs/vox-textures.manifest"),
        );
        assert_eq!(
            default_out(Path::new("build/packs/vox-textures")).expect("a name"),
            PathBuf::from("build/packs/vox-textures.manifest"),
        );
    }

    #[test]
    fn default_out_needs_a_name_for_the_current_folder() {
        assert!(default_out(Path::new(".")).is_err(), "`.` has no name; --out is needed");
        assert!(default_out(Path::new("..")).is_err(), "`..` has no name; --out is needed");
    }

    #[test]
    fn fonts_take_their_licence_as_text() {
        assert_eq!(classify("fonts/PressStart2P-OFL.txt"), Ok((Kind::Font, "txt".into(), 0)));
        assert_eq!(classify("fonts/PressStart2P-Regular.ttf"), Ok((Kind::Font, "ttf".into(), 0)));
        assert!(classify("notes/readme.txt").is_err(), "a text file outside fonts/ is refused");
    }

    #[test]
    fn a_font_folder_with_its_licence_builds() {
        let dir = temp_dir("font");
        // pack paths are lower case (section 2), so the names here are too
        put(&dir, "fonts/press-start-2p.ttf", b"ttf");
        put(&dir, "fonts/press-start-2p-ofl.txt", b"licence");
        let (_, n) = build(&dir, "vox-test", 1, PUBLISHER, None).expect("a font and its licence build");
        assert_eq!(n, 2);
    }

    #[test]
    fn props_and_data_json_are_told_apart_by_path() {
        assert_eq!(classify("data/props/catalogue.json"), Ok((Kind::Prop, "json".into(), 0)));
        assert_eq!(classify("props/catalogue.json"), Ok((Kind::Prop, "json".into(), 0)));
        assert_eq!(classify("data/blocks.json"), Ok((Kind::Blocks, "json".into(), 0)));
        assert_eq!(classify("data/wardrobe.json"), Ok((Kind::Data, "json".into(), 0)));
        assert!(classify("data/props/README.md").is_err(), "a prop folder's readme has no kind");
    }

    #[test]
    fn build_refuses_wasm_and_scripts_in_the_folder() {
        for (tag, rel) in [("wasm", "lib/x.wasm"), ("js", "ui/menu.js")] {
            let dir = temp_dir(tag);
            put(&dir, "blocks.json", b"[]");
            put(&dir, rel, b"x");
            assert!(build(&dir, "vox-test", 1, PUBLISHER, None).is_err(), "{rel} stops the build");
        }
    }

    #[test]
    fn a_folder_or_an_oversize_file_is_not_hashed() {
        let dir = temp_dir("hash");
        put(&dir, "a.json", b"[]");
        assert!(hash_file(&dir).is_err(), "a folder is not a file");
        // a sparse file one byte past the largest allowed is refused before it is read
        let big = dir.join("big.json");
        let f = fs::File::create(&big).expect("file");
        f.set_len(pack::max_file_bytes() + 1).expect("sparse length");
        assert!(hash_file(&big).unwrap_err().contains("bytes"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_link_on_the_way_is_refused() {
        let dir = temp_dir("parent-link");
        put(&dir, "real/a.json", b"[]");
        std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).expect("symlink");
        assert!(open_entry(&dir, "real/a.json").is_ok());
        assert!(open_entry(&dir, "alias/a.json").is_err(), "a folder link on the way is refused");
    }

    fn words(v: &[&str]) -> impl Iterator<Item = String> {
        v.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn flags_a_command_does_not_take_are_refused() {
        assert!(matches!(list_cmd(words(&["--name", "x", "a.manifest"])), Err(Stop::Usage(_))));
        assert!(matches!(build_cmd(words(&["dir", "--name", "x"])), Err(Stop::Usage(_))), "no --version");
        assert!(matches!(build_cmd(words(&["dir", "--unsigned"])), Err(Stop::Usage(_))));
        assert!(matches!(verify_cmd(words(&["--official", "a.manifest"])), Err(Stop::Usage(_))), "no key");
        assert!(matches!(verify_cmd(words(&["--official-key", "00", "a.manifest"])), Err(Stop::Usage(_))));
        assert!(matches!(verify_cmd(words(&["--bogus", "a.manifest"])), Err(Stop::Usage(_))));
        assert!(matches!(verify_cmd(words(&[])), Err(Stop::Usage(_))), "no file");
    }
}
