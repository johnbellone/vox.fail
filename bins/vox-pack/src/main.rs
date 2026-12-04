//! `vox-pack`: builds, lists and verifies signed packs (docs/design/signed-packs.md, section 8).
//!
//! `build` turns a folder into an unsigned manifest (the body only). `list` and `verify` read a
//! manifest and, given the folder, check every file's length and hash. `upload --dry-run` checks a
//! signed manifest and its folder, then prints the commands that put them in R2; it runs none. The rules are in
//! `vox_core::signed_pack`; this tool reads files and prints. `sign` signs a manifest with a key file, and `keygen` makes
//! one; a key file never belongs in the repository. `publishers sign` builds and signs the publisher
//! list (signed-packs.md section 5).
//!
//! How `build` picks a file's kind (signed-packs.md section 2). The first matching row wins;
//! a file that matches no row is refused, so the list of kinds stays closed.
//!
//! | Path or extension | Kind | Format tag |
//! | --- | --- | --- |
//! | a `shaders` folder; `.wgsl`, `.wesl`, `.glsl`, `.spv` | refused | |
//! | `.wasm`; `.js`, `.lua`, `.py`, `.sh` | refused | |
//! | `textures/<map>.<px>.<format>.ktx2` | texture | `ktx2-<format>` |
//! | `blocks.json`, `shapes.json`, `reactions.json`, `circuits.json`, `materials.json` (any folder) | blocks, shapes, reactions, circuits, materials | `json` |
//! | other `.json` under a `props` folder | prop | `json` |
//! | other `.json` | data | `json` |
//! | `.voxp` | prop | `voxp` |
//! | `.glb` | model | `glb` |
//! | `.png` | image | `png` |
//! | `.wav` | sound | `wav` |
//! | `.ttf` | font | `ttf` |
//! | `.txt` under a `fonts` folder (its licence) | font | `txt` |
//! | other `.md` and `.txt` (credits, licences, readmes) | data | `md` / `txt` |
//!
//! `cargo run -p vox-pack -- build source/packs/vox-textures --name vox-textures --version 1 --publisher <hex>`

use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

use vox_core::{
    auth,
    signed_pack::{self, Entry, FileCheck, Kind, Manifest, PackId},
};

const USAGE: &str = "usage:
  vox-pack build <dir> --name <n> --version <v> --publisher <hex> [--out <file>]
  vox-pack list [--unsigned] <file>
  vox-pack verify [--unsigned] [--official [--official-key <hex>]] <file> [<dir>]
  vox-pack sign <manifest> --key <file>
  vox-pack keygen --out <file>
  vox-pack publishers sign --key <file> <list.txt> [--previous <signed list>] [--out <file>]
  vox-pack upload <signed> <dir> --dry-run [--bucket <name>]";

/// How much of a file is read at a time when hashing it.
const BUF: usize = 1 << 16;

/// The most bytes read from a manifest file: the body's cap plus the 64-byte Ed25519 signature
/// (the cap `signed_pack::verify` uses). A longer file is refused before it is read.
const MANIFEST_READ_CAP: u64 = signed_pack::MAX_BODY_BYTES as u64 + 64;

/// The most bytes read from a key file: 64 hex digits and one newline. A longer file is refused
/// before its text is kept.
const KEY_FILE_CAP: u64 = 65;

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
        "sign" => sign_cmd(args),
        "keygen" => keygen_cmd(args),
        "publishers" => publishers_cmd(args),
        "upload" => upload_cmd(args),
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
    key: Option<PathBuf>,
    previous: Option<PathBuf>,
    dry_run: bool,
    bucket: Option<String>,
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
            "--key" => o.key = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--previous" => o.previous = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--bucket" => o.bucket = Some(value(&mut args, &arg)?),
            "--dry-run" => o.dry_run = true,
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
        ("--key", o.key.is_some()),
        ("--previous", o.previous.is_some()),
        ("--bucket", o.bucket.is_some()),
        ("--dry-run", o.dry_run),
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
    let publisher = signed_pack::key_from_hex(&o.publisher.ok_or_else(|| usage("build needs --publisher"))?)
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
    // --official checks against the built-in official key; --official-key replaces it (a test key)
    let official = match (o.official, &o.official_key) {
        (true, Some(hex)) => Some(signed_pack::key_from_hex(hex).map_err(|e| usage(&e))?),
        (true, None) => Some(signed_pack::official_key()),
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
/// `signed_pack::verify` and `signed_pack::decode` refuse anything over their own caps.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    read_capped(path, MANIFEST_READ_CAP)
}

/// Reads a regular file of at most `cap` bytes. The same guard as [`read`]: a longer file is refused
/// before it is read, and a file that grows while it is read is refused too.
fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    let at = path.display();
    let file = fs::File::open(path).map_err(|e| format!("{at}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{at}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{at}: not a plain file"));
    }
    if meta.len() > cap {
        return Err(format!("{at}: {} bytes; at most {cap} are allowed", meta.len()));
    }
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes).map_err(|e| format!("{at}: {e}"))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{at}: grew past {cap} bytes while it was read"));
    }
    Ok(bytes)
}

/// A manifest read from a file, with the id of its signed file when it had one.
struct Loaded {
    manifest: Manifest,
    id: Option<PackId>,
}

/// Reads a manifest. A signed file is checked with `signed_pack::verify`, trusting only the official key
/// when one is given. An unsigned one (what `build` writes) is decoded and, with a key, its
/// publisher is compared with it.
fn load(bytes: &[u8], unsigned: bool, official: Option<[u8; 32]>) -> Result<Loaded, String> {
    if unsigned {
        let manifest = signed_pack::decode(bytes)?;
        if official.is_some_and(|key| key != manifest.publisher) {
            return Err("this pack's publisher is not the official key".into());
        }
        return Ok(Loaded { manifest, id: None });
    }
    let verified = signed_pack::verify(bytes, |key| official.is_none_or(|o| o == *key))?;
    Ok(Loaded { manifest: verified.manifest, id: Some(verified.id) })
}

/// The text `list` prints: the header, the dependencies, then one line per entry.
fn list_text(l: &Loaded) -> String {
    let m = &l.manifest;
    let mut out = format!("pack {} version {}\npublisher {}\n", m.name, m.version, signed_pack::key_hex(&m.publisher));
    match l.id {
        Some(id) => out += &format!("id {}\n", id.to_hex()),
        None => out += "unsigned\n",
    }
    out += &format!("depends {}\n", m.depends.len());
    for d in &m.depends {
        out += &format!("  {} min {} by {}\n", d.name, d.min_version, signed_pack::key_hex(&d.publisher));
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
            signed_pack::key_hex(&e.hash)
        );
    }
    out
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Blocks => "blocks",
        Kind::Shapes => "shapes",
        Kind::Reactions => "reactions",
        Kind::Circuits => "circuits",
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
    signed_pack::check_name(name)?;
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
        signed_pack::check_path(&path).map_err(|e| format!("{path}: {e}"))?;
        let (kind, format, px) = classify(&path)?;
        let (len, hash) = hash_file(&dir.join(&path))?;
        entries.push(Entry { path, kind, format, px, len, hash });
    }
    if entries.is_empty() {
        return Err(format!("{} has no files to pack", dir.display()));
    }
    let manifest = Manifest {
        format: signed_pack::FORMAT,
        name: name.to_string(),
        version,
        publisher,
        depends: Vec::new(),
        entries,
        mirrors: Vec::new(),
    };
    let body = signed_pack::encode(&manifest);
    // the checks `verify` makes, so a folder that would fail is refused here
    signed_pack::decode(&body).map_err(|e| format!("{}: {e}", dir.display()))?;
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
                "circuits.json" => Kind::Circuits,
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
        // Credits and licences ship as text, so the depot's readme and licence files go in the pack.
        "md" => plain(Kind::Data, "md"),
        "txt" => plain(Kind::Data, "txt"),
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
    let max = signed_pack::max_file_bytes();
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

/// The bucket the packs go to unless `--bucket` names another. The owner picks the real name for
/// the packs bucket (signed-packs.md R7.1); until then uploads go to this one.
const DEFAULT_PACK_BUCKET: &str = "vox-packs";

/// Cache-Control for a file or a manifest: its name is its hash, so it never changes (section 4).
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

/// Cache-Control for a head pointer, which moves to a newer version. Section 4 says only "short";
/// this value is a placeholder to check against R7.2.
const HEAD_CACHE: &str = "public, max-age=60";

/// `upload <signed> <dir> --dry-run`: checks the signed manifest and every file in `dir`, then prints
/// the commands that put them in R2. Without `--dry-run` it refuses: the owner runs the printed
/// lines, so this tool never reads a credential or sends a file.
fn upload_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "upload", &["--dry-run", "--bucket"])?;
    if !o.dry_run {
        return Err(usage("vox-pack does not upload; run the printed commands (--dry-run)"));
    }
    let [signed, dir] = o.files.as_slice() else {
        return Err(usage("upload needs a signed manifest and a folder"));
    };
    let bucket = o.bucket.unwrap_or_else(|| DEFAULT_PACK_BUCKET.to_string());
    check_bucket(&bucket)?;
    print!("{}", upload_plan(signed, dir, &bucket)?);
    Ok(())
}

/// An R2 bucket name, as far as the command line needs it: non-empty lower-case letters, digits and
/// hyphens. R2 itself refuses any other name; this keeps a stray character out of the printed line.
fn check_bucket(name: &str) -> Result<(), Stop> {
    let ok = !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(usage("--bucket is lower-case letters, digits and -")) }
}

/// The lines `upload` prints: one command per file under its hash name (`<bucket>/<blake3 hex>`),
/// then the signed manifest under its pack id, then the head pointer `heads/<publisher hex>/<name>`
/// with the same bytes. The manifest follows the files and the head follows the manifest, so no
/// reader is pointed at something not yet there. Everything is checked first: the signed manifest
/// with `verify` (any publisher; who is trusted is the reader's decision) and every file in `dir`.
fn upload_plan(signed: &Path, dir: &Path, bucket: &str) -> Result<String, String> {
    let loaded = load(&read(signed)?, false, None)?;
    let Some(id) = loaded.id else {
        return Err(format!("{}: the signed manifest did not verify", signed.display()));
    };
    let m = &loaded.manifest;
    verify_folder(m, dir)?;
    let signed_text = path_text(signed)?;
    let mut out = String::new();
    for e in &m.entries {
        let local = dir.join(&e.path);
        out += &put_line(bucket, &signed_pack::key_hex(&e.hash), path_text(&local)?, IMMUTABLE_CACHE);
    }
    out += &put_line(bucket, &id.to_hex(), signed_text, IMMUTABLE_CACHE);
    let head = format!("heads/{}/{}", signed_pack::key_hex(&m.publisher), m.name);
    out += &put_line(bucket, &head, signed_text, HEAD_CACHE);
    Ok(out)
}

/// One printed command: `wrangler r2 object put` of `file` to `<bucket>/<key>`, on the remote bucket.
/// Wrangler is the edge's own tool (apps/edge/wrangler.jsonc). `--remote` matters: without it,
/// wrangler writes to a local copy. The setup script's `$CF` helper is not used for objects; this
/// line runs under the owner's own wrangler login, which this tool never reads.
fn put_line(bucket: &str, key: &str, file: &str, cache: &str) -> String {
    format!(
        "npx wrangler r2 object put {} --file {} --remote --content-type application/octet-stream --cache-control {}\n",
        sh_quote(&format!("{bucket}/{key}")),
        sh_quote(file),
        sh_quote(cache),
    )
}

/// One word for a POSIX shell: single quotes, with each `'` written as `'\''`. Every word is
/// quoted, so a path with a space, a `$` or a quote stays one argument when the line is run.
fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| format!("{}: names must be UTF-8", path.display()))
}

/// `sign <manifest> --key <file>`: signs the unsigned manifest with the seed in the key file and
/// prints the pack id.
fn sign_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "sign", &["--key"])?;
    let [manifest] = o.files.as_slice() else {
        return Err(usage("sign needs one manifest"));
    };
    let key = o.key.ok_or_else(|| usage("sign needs --key <file>"))?;
    let (written, id) = sign_file(manifest, &key)?;
    println!("wrote {} (signed)\nid {}", written.display(), id.to_hex());
    Ok(())
}

/// `keygen --out <file>`: makes a key file and prints its public key.
fn keygen_cmd(args: impl Iterator<Item = String>) -> Result<(), Stop> {
    let o = parse(args)?;
    reject_unless(&o, "keygen", &["--out"])?;
    if !o.files.is_empty() {
        return Err(usage("keygen takes no files"));
    }
    let out = o.out.ok_or_else(|| usage("keygen needs --out <file>"))?;
    let public = keygen_file(&out)?;
    println!("wrote {} (keep it out of the repository)\npublic {public}", out.display());
    Ok(())
}

/// `publishers sign --key <file> <list.txt> [--previous <signed list>] [--out <file>]`: builds the
/// publisher list from its text and signs it with the official key (signed-packs.md section 5).
fn publishers_cmd(mut args: impl Iterator<Item = String>) -> Result<(), Stop> {
    match args.next().as_deref() {
        Some("sign") => {}
        Some(other) => return Err(usage(&format!("unknown publishers command {other}"))),
        None => return Err(usage("publishers needs a command: sign")),
    }
    let o = parse(args)?;
    reject_unless(&o, "publishers sign", &["--key", "--previous", "--out"])?;
    let [list_file] = o.files.as_slice() else {
        return Err(usage("publishers sign needs one list file"));
    };
    let key = o.key.ok_or_else(|| usage("publishers sign needs --key <file>"))?;
    let (written, list) = sign_list_file(list_file, &key, o.previous.as_deref(), o.out.as_deref())?;
    println!(
        "wrote {} (signed)\nserial {}, {} publishers, {} revoked, {} successions",
        written.display(),
        list.serial,
        list.publishers.len(),
        list.revoked.len(),
        list.successions.len()
    );
    Ok(())
}

/// Builds the list in `list_file`, signs it with the official key in `key_file` and writes it to
/// `out` (default: `<list>.signed`). The serial is one more than `previous`'s, which must verify
/// with the same official key; without `previous` the serial is 1. The signed bytes are checked
/// with `signed_pack::verify_list` before they are written.
fn sign_list_file(
    list_file: &Path,
    key_file: &Path,
    previous: Option<&Path>,
    out: Option<&Path>,
) -> Result<(PathBuf, signed_pack::PublisherList), String> {
    refuse_in_work_tree(key_file)?;
    let mut seed = read_key(key_file)?;
    let key = auth::key_from_seed(seed);
    seed.fill(0);
    let official = key.verifying_key().to_bytes();
    let serial = match previous {
        Some(path) => {
            let bytes = read_capped(path, signed_pack::MAX_LIST_BYTES as u64)?;
            let old = signed_pack::verify_list(&bytes, &official).map_err(|e| format!("{}: {e}", path.display()))?;
            old.serial.checked_add(1).ok_or_else(|| format!("{}: the serial cannot go any higher", path.display()))?
        }
        None => 1,
    };
    let name = list_file.display().to_string();
    let text = String::from_utf8(read_capped(list_file, signed_pack::MAX_LIST_BYTES as u64)?)
        .map_err(|_| format!("{name}: not UTF-8 text"))?;
    let (publishers, revoked, successions) = parse_list_text(&name, &text)?;
    let issued = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the clock is set before 1970".to_string())?
        .as_secs();
    let list = signed_pack::PublisherList { serial, issued, publishers, revoked, successions };
    let signed = signed_pack::sign_list(&list, &key)?;
    let verified = signed_pack::verify_list(&signed, &official)?;
    let out = match out {
        Some(path) => path.to_path_buf(),
        None => {
            let mut s = list_file.as_os_str().to_os_string();
            s.push(".signed");
            PathBuf::from(s)
        }
    };
    fs::write(&out, &signed).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok((out, verified))
}

/// The parts of a publisher list that come from its text (the serial and the time are set later).
type ListParts = (Vec<signed_pack::Publisher>, Vec<[u8; 32]>, Vec<signed_pack::Succession>);

/// The list's text, one item per line. `publisher <name> <key> <prefix>` adds an approved publisher,
/// `revoke <key>` revokes a key, and `succeed <old> <new> <old key file>` makes `new` the successor
/// of `old`, signed with the old key's file (read like `sign`'s key, so the same git refusal
/// applies). Blank lines and `#` comment lines are skipped. Any other line is refused with its
/// number. A name and a key file's path hold no spaces, since each item is split on whitespace.
fn parse_list_text(name: &str, text: &str) -> Result<ListParts, String> {
    let mut publishers = Vec::new();
    let mut revoked = Vec::new();
    let mut successions = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let at = |msg: &str| format!("{name}:{}: {msg}", i + 1);
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["publisher", who, key, prefix] => {
                let key = signed_pack::key_from_hex(key).map_err(|e| at(&e))?;
                publishers.push(signed_pack::Publisher { name: who.to_string(), key, prefix: prefix.to_string() });
            }
            ["revoke", key] => revoked.push(signed_pack::key_from_hex(key).map_err(|e| at(&e))?),
            ["succeed", old, new, key_file] => {
                let old = signed_pack::key_from_hex(old).map_err(|e| at(&e))?;
                let new = signed_pack::key_from_hex(new).map_err(|e| at(&e))?;
                let path = Path::new(key_file);
                refuse_in_work_tree(path).map_err(|e| at(&e))?;
                let mut seed = read_key(path).map_err(|e| at(&e))?;
                let signer = auth::key_from_seed(seed);
                seed.fill(0);
                if signer.verifying_key().to_bytes() != old {
                    return Err(at(&format!("{key_file} is not the old key's file")));
                }
                successions.push(signed_pack::succession(&signer, &new));
            }
            ["publisher" | "revoke" | "succeed", ..] => return Err(at("wrong number of words for this line")),
            _ => return Err(at("unknown line; the lines are publisher, revoke and succeed")),
        }
    }
    Ok((publishers, revoked, successions))
}

/// Signs the unsigned manifest at `manifest` with the seed in `key_path`, and writes the signed
/// file to `<manifest>.signed`. The key must be the manifest's publisher. The signed file is
/// checked with `signed_pack::verify` before it is written.
fn sign_file(manifest: &Path, key_path: &Path) -> Result<(PathBuf, PackId), String> {
    refuse_in_work_tree(key_path)?;
    let mut seed = read_key(key_path)?;
    let key = auth::key_from_seed(seed);
    seed.fill(0);
    let bytes = read(manifest)?;
    let m = signed_pack::decode(&bytes).map_err(|e| format!("{}: {e}", manifest.display()))?;
    // the signature covers the body as `encode` writes it, so anything else would not verify
    if signed_pack::encode(&m) != bytes {
        return Err(format!("{}: not in canonical form; `build` writes it", manifest.display()));
    }
    let public = key.verifying_key().to_bytes();
    if public != m.publisher {
        return Err(format!(
            "this key is for publisher {}, but the manifest's publisher is {}",
            signed_pack::key_hex(&public),
            signed_pack::key_hex(&m.publisher)
        ));
    }
    let signed = signed_pack::sign(&m, &key);
    let verified = signed_pack::verify(&signed, |k| *k == m.publisher)?;
    let mut out = manifest.as_os_str().to_os_string();
    out.push(".signed");
    let out = PathBuf::from(out);
    fs::write(&out, &signed).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok((out, verified.id))
}

/// Reads a key file: 64 lower-case hex digits (the seed), then at most one newline. Nothing else
/// is accepted. The text is overwritten once it is parsed (best effort: without `zeroize` the compiler may drop the store, and intermediate strings are not cleared).
fn read_key(path: &Path) -> Result<[u8; 32], String> {
    let at = path.display();
    let file = fs::File::open(path).map_err(|e| format!("{at}: {e}"))?;
    if !file.metadata().map_err(|e| format!("{at}: {e}"))?.is_file() {
        return Err(format!("{at}: not a plain file"));
    }
    let mut text = Vec::new();
    file.take(KEY_FILE_CAP + 1).read_to_end(&mut text).map_err(|e| format!("{at}: {e}"))?;
    let seed = if text.len() as u64 > KEY_FILE_CAP {
        None
    } else {
        let body = text.strip_suffix(b"\n").unwrap_or(text.as_slice());
        std::str::from_utf8(body).ok().and_then(|s| signed_pack::key_from_hex(s).ok())
    };
    text.fill(0);
    seed.ok_or_else(|| format!("{at}: a key file is 64 lower-case hex digits and an optional newline, nothing else"))
}

/// Refuses a path inside a git work tree, where a key could be committed. Looks for `.git` in each
/// parent folder of the path's real location, so a link into a work tree is caught too.
fn refuse_in_work_tree(path: &Path) -> Result<(), String> {
    let full = real_location(path)?;
    for dir in full.ancestors().skip(1) {
        if dir.join(".git").exists() {
            return Err(format!("{}: refused; it is inside a git work tree ({})", path.display(), dir.display()));
        }
    }
    Ok(())
}

/// The real path of `path` with links resolved. A file that does not exist yet (keygen's `--out`)
/// is placed in its real parent folder, which must exist.
fn real_location(path: &Path) -> Result<PathBuf, String> {
    if let Ok(full) = fs::canonicalize(path) {
        return Ok(full);
    }
    let name = path.file_name().ok_or_else(|| format!("{}: not a file name", path.display()))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let folder = fs::canonicalize(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    Ok(folder.join(name))
}

/// Makes a key file at `out` from 32 random bytes and returns the public key as hex. An existing
/// file is never overwritten.
fn keygen_file(out: &Path) -> Result<String, String> {
    refuse_in_work_tree(out)?;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("no system randomness: {e}"))?;
    let public = write_key(out, &seed);
    seed.fill(0);
    public
}

/// Creates `out` new (mode 0600 on Unix) holding the seed as hex and a newline.
fn write_key(out: &Path, seed: &[u8; 32]) -> Result<String, String> {
    let key = auth::key_from_seed(*seed);
    let mut text = signed_pack::key_hex(seed).into_bytes();
    text.push(b'\n');
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    owner_only(&mut options);
    let mut file = match options.open(out) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err(format!("{}: already exists; keygen does not overwrite a key", out.display()));
        }
        Err(e) => return Err(format!("{}: {e}", out.display())),
    };
    let result = file.write_all(&text);
    text.fill(0);
    if let Err(e) = result {
        drop(file);
        let _ = fs::remove_file(out);
        return Err(format!("{}: {e}", out.display()));
    }
    Ok(signed_pack::key_hex(&key.verifying_key().to_bytes()))
}

/// Mode 0600 on Unix: only the owner may read the seed. On Windows the file takes its folder's
/// permissions, so put `--out` in a user-private folder. The umask can only remove bits, so this
/// is the most a new file gets.
#[cfg(unix)]
fn owner_only(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn owner_only(_options: &mut fs::OpenOptions) {}

/// `sign` and `keygen`: the key file rules, the git refusal, the publisher check and the signed
/// file's own check. Each test works in its own folder under the system temp dir.
#[cfg(test)]
mod sign {
    use super::*;

    /// A fresh folder for one test. `root/pack` holds the files to pack; the key and the manifest
    /// sit in `root`, outside the folder that is packed.
    fn setup(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("vox-pack-sign-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pack_dir = root.join("pack");
        fs::create_dir_all(&pack_dir).expect("temp folder");
        fs::write(pack_dir.join("blocks.json"), b"[]").expect("file");
        (root, pack_dir)
    }

    /// Makes a key at `path` with `keygen` and returns its public key.
    fn key_at(path: &Path) -> [u8; 32] {
        let public = keygen_file(path).expect("keygen");
        signed_pack::key_from_hex(&public).expect("public key hex")
    }

    #[test]
    fn sign_then_verify_passes() {
        let (root, pack_dir) = setup("roundtrip");
        let key = root.join("key.txt");
        let publisher = key_at(&key);
        let (manifest, _) = build(&pack_dir, "vox-test", 1, publisher, None).expect("build");
        let (signed, id) = sign_file(&manifest, &key).expect("sign");
        assert_eq!(signed, root.join("pack.manifest.signed"));
        let bytes = fs::read(&signed).expect("signed file");
        assert_eq!(id, signed_pack::pack_id(&bytes));
        let verified = signed_pack::verify(&bytes, |k| *k == publisher).expect("the signed file verifies");
        assert_eq!(verified.id, id);
        verify_folder(&verified.manifest, &pack_dir).expect("the files match the signed manifest");
        // Ed25519 signing is deterministic: signing again writes the same bytes
        let again = sign_file(&manifest, &key).expect("signing again").0;
        assert_eq!(fs::read(again).expect("again"), bytes);
    }

    #[test]
    fn sign_refuses_a_key_in_a_git_work_tree() {
        let (root, pack_dir) = setup("git-key");
        let elsewhere = root.join("elsewhere.txt");
        let publisher = key_at(&elsewhere);
        let (manifest, _) = build(&pack_dir, "vox-test", 1, publisher, None).expect("build");
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).expect("a work tree");
        let key = repo.join("key.txt");
        fs::copy(&elsewhere, &key).expect("copy the key in");
        let err = sign_file(&manifest, &key).expect_err("a key in a work tree is refused");
        assert!(err.contains("git work tree"), "{err}");
        assert!(!root.join("pack.manifest.signed").exists(), "nothing is written");
    }

    #[test]
    fn keygen_refuses_a_path_in_a_git_work_tree() {
        let (root, _) = setup("git-out");
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).expect("a work tree");
        let err = keygen_file(&repo.join("key.txt")).expect_err("refused");
        assert!(err.contains("git work tree"), "{err}");
        assert!(!repo.join("key.txt").exists(), "no file is made");
    }

    #[test]
    fn keygen_refuses_to_overwrite() {
        let (root, _) = setup("overwrite");
        let key = root.join("key.txt");
        fs::write(&key, b"keep me\n").expect("an existing file");
        let err = keygen_file(&key).expect_err("an existing file is kept");
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(&key).expect("still there"), b"keep me\n");
    }

    #[cfg(unix)]
    #[test]
    fn keygen_file_is_not_group_or_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let (root, _) = setup("mode");
        let key = root.join("key.txt");
        keygen_file(&key).expect("keygen");
        let mode = fs::metadata(&key).expect("key").permissions().mode();
        assert_eq!(mode & 0o077, 0, "mode is {:o}", mode & 0o777);
        let text = fs::read_to_string(&key).expect("text");
        assert_eq!(text.len(), 65, "64 hex digits and a newline");
        assert!(text.ends_with('\n'));
        signed_pack::key_from_hex(text.trim_end_matches('\n')).expect("64 lower-case hex digits");
    }

    #[test]
    fn sign_refuses_a_key_for_another_publisher() {
        let (root, pack_dir) = setup("other");
        let key = root.join("key.txt");
        key_at(&key);
        let (manifest, _) = build(&pack_dir, "vox-test", 1, [7; 32], None).expect("build");
        let err = sign_file(&manifest, &key).expect_err("another publisher's key is refused");
        assert!(err.contains("publisher"), "{err}");
        assert!(!root.join("pack.manifest.signed").exists(), "nothing is written");
    }

    #[test]
    fn key_file_is_exactly_hex_and_an_optional_newline() {
        let (root, _) = setup("format");
        let key = root.join("key.txt");
        let hex = "ab".repeat(32);
        for (text, ok) in [
            (hex.clone(), true),
            (format!("{hex}\n"), true),
            (format!("{hex}\n\n"), false),
            (format!("{hex} "), false),
            (format!("{hex}\r\n"), false),
            (hex.to_uppercase(), false),
            (hex[..62].to_string(), false),
        ] {
            fs::write(&key, text.as_bytes()).expect("key file");
            assert_eq!(read_key(&key).is_ok(), ok, "{text:?}");
        }
    }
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
    }

    #[test]
    fn rule_files_take_their_kinds_anywhere() {
        assert_eq!(classify("data/reactions.json"), Ok((Kind::Reactions, "json".into(), 0)));
        assert_eq!(classify("acme/circuits.json"), Ok((Kind::Circuits, "json".into(), 0)));
        assert_eq!(classify("data/works.json"), Ok((Kind::Data, "json".into(), 0)));
    }

    #[test]
    fn credits_and_readmes_are_data_text_anywhere() {
        assert_eq!(classify("notes/readme.txt"), Ok((Kind::Data, "txt".into(), 0)));
        assert_eq!(classify("sounds/readme.md"), Ok((Kind::Data, "md".into(), 0)));
        assert_eq!(classify("data/props/readme.md"), Ok((Kind::Data, "md".into(), 0)));
        assert_eq!(classify("fonts/press-start-2p-ofl.txt"), Ok((Kind::Font, "txt".into(), 0)));
        assert!(classify("ui/shaders/readme.md").is_err(), "a shaders folder is refused whatever the file");
    }

    #[test]
    fn a_readme_builds_into_the_pack() {
        let dir = temp_dir("readme");
        put(&dir, "sounds/readme.md", b"credits");
        put(&dir, "data/props/readme.md", b"props");
        let (_, n) = build(&dir, "vox-test", 1, PUBLISHER, None).expect("readme files build");
        assert_eq!(n, 2);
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
        assert_eq!(classify("data/props/readme.md"), Ok((Kind::Data, "md".into(), 0)), "a prop folder's readme is data");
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
        f.set_len(signed_pack::max_file_bytes() + 1).expect("sparse length");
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
        assert!(matches!(verify_cmd(words(&["--official", "--official-key", "zz", "a.manifest"])), Err(Stop::Usage(_))), "a bad key");
        assert!(matches!(verify_cmd(words(&["--official-key", "00", "a.manifest"])), Err(Stop::Usage(_))));
        assert!(matches!(verify_cmd(words(&["--bogus", "a.manifest"])), Err(Stop::Usage(_))));
        assert!(matches!(verify_cmd(words(&[])), Err(Stop::Usage(_))), "no file");
    }
}

/// `upload --dry-run`: the plan's lines, the refusal without `--dry-run`, the quoting and the
/// checks. Each test works in its own folder under the system temp dir.
#[cfg(test)]
mod upload {
    use super::*;

    /// A folder of two files, and a signed manifest of it. The root holds the key, the unsigned
    /// manifest and the signed one; the folder is `root/pack`. Returns (folder, signed path).
    fn signed_pack(root: &Path) -> (PathBuf, PathBuf) {
        let _ = fs::remove_dir_all(root);
        let dir = root.join("pack");
        fs::create_dir_all(dir.join("textures")).expect("folder");
        fs::write(dir.join("blocks.json"), b"[]").expect("file");
        fs::write(dir.join("textures/colour.256.bc.ktx2"), b"ktx2 bytes").expect("file");
        let key = root.join("key.txt");
        let publisher = signed_pack::key_from_hex(&keygen_file(&key).expect("keygen")).expect("public key hex");
        let out = root.join("pack.manifest");
        build(&dir, "vox-test", 1, publisher, Some(out.as_path())).expect("build");
        let (signed, _) = sign_file(&out, &key).expect("sign");
        (dir, signed)
    }

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vox-pack-upload-{}-{tag}", std::process::id()))
    }

    #[test]
    fn plan_has_a_line_per_entry_then_the_manifest_and_head_last() {
        let (dir, signed) = signed_pack(&temp_root("plan"));
        let text = upload_plan(&signed, &dir, "vox-packs").expect("plan");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "two files, the manifest and the head: {text}");
        let loaded = load(&read(&signed).expect("signed"), false, None).expect("verifies");
        let m = &loaded.manifest;
        for (line, e) in lines.iter().zip(&m.entries) {
            assert!(line.contains(&format!("'vox-packs/{}'", signed_pack::key_hex(&e.hash))), "{line}");
            assert!(line.contains("--cache-control 'public, max-age=31536000, immutable'"), "{line}");
        }
        let id = loaded.id.expect("signed file has an id").to_hex();
        assert!(lines[2].contains(&format!("'vox-packs/{id}'")), "manifest by pack id: {}", lines[2]);
        let head = format!("'vox-packs/heads/{}/vox-test'", signed_pack::key_hex(&m.publisher));
        assert!(lines[3].contains(&head), "head pointer last: {}", lines[3]);
        assert!(lines.iter().all(|l| l.starts_with("npx wrangler r2 object put ") && l.contains(" --remote ")));
    }

    #[test]
    fn plan_holds_no_credential_text() {
        let (dir, signed) = signed_pack(&temp_root("creds"));
        let text = upload_plan(&signed, &dir, "vox-packs").expect("plan").to_ascii_lowercase();
        for word in ["token", "secret", "key="] {
            assert!(!text.contains(word), "{word} must not be printed");
        }
    }

    #[test]
    fn a_quote_in_the_path_is_shell_quoted() {
        let root = std::env::temp_dir().join(format!("vox-pack-upload-{}-it's", std::process::id()));
        let (dir, signed) = signed_pack(&root);
        let text = upload_plan(&signed, &dir, "vox-packs").expect("plan");
        let first = text.lines().next().expect("a line");
        let local = dir.join("blocks.json");
        let quoted = format!("'{}'", local.display().to_string().replace('\'', "'\\''"));
        assert!(first.contains(&format!("--file {quoted} ")), "{first}");
        assert_eq!(sh_quote("a'b c$d"), "'a'\\''b c$d'");
    }

    #[test]
    fn a_changed_file_is_refused() {
        let (dir, signed) = signed_pack(&temp_root("changed"));
        upload_plan(&signed, &dir, "vox-packs").expect("the folder matches before the change");
        // same length, other bytes: the hash fails
        fs::write(dir.join("blocks.json"), b"{}").expect("changed");
        assert!(upload_plan(&signed, &dir, "vox-packs").is_err(), "a changed file must refuse");
    }

    #[test]
    fn without_dry_run_it_refuses() {
        let (dir, signed) = signed_pack(&temp_root("refuse"));
        let args = vec![signed.display().to_string(), dir.display().to_string()];
        match upload_cmd(args.into_iter()) {
            Err(Stop::Usage(msg)) => assert_eq!(msg, "vox-pack does not upload; run the printed commands (--dry-run)"),
            _ => panic!("upload without --dry-run must refuse"),
        }
    }

    #[test]
    fn bucket_names_are_checked() {
        assert!(check_bucket("vox-packs").is_ok());
        assert!(check_bucket("Vox Packs").is_err());
        assert!(check_bucket("").is_err());
    }
}

/// `publishers sign`: the list's text, the serial, the succession and the refusals. Each test works
/// in its own folder under the system temp dir.
#[cfg(test)]
mod publishers {
    use super::*;

    fn setup(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vox-pack-publishers-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("temp folder");
        root
    }

    /// Makes a key file at `root/<name>` and returns its public key as hex.
    fn key(root: &Path, name: &str) -> String {
        keygen_file(&root.join(name)).expect("keygen")
    }

    fn write_list(root: &Path, text: &str) -> PathBuf {
        let path = root.join("list.txt");
        fs::write(&path, text).expect("list file");
        path
    }

    #[test]
    fn a_list_signs_and_verifies() {
        let root = setup("sign");
        let official_file = root.join("official.txt");
        let official = keygen_file(&official_file).expect("keygen");
        let alice = key(&root, "alice.txt");
        let list = write_list(&root, &format!("# approved\n\npublisher alice {alice} alice\n"));
        let (signed, parsed) = sign_list_file(&list, &official_file, None, None).expect("sign");
        assert_eq!(signed, root.join("list.txt.signed"));
        let bytes = fs::read(&signed).expect("signed list");
        let verified = signed_pack::verify_list(&bytes, &signed_pack::key_from_hex(&official).expect("hex")).expect("verifies");
        assert_eq!(verified, parsed);
        assert_eq!(verified.serial, 1, "no previous list: serial 1");
        assert_eq!(verified.publishers.len(), 1);
        assert_eq!(verified.publishers[0].name, "alice");
        assert_eq!(verified.publishers[0].prefix, "alice");
        assert!(verified.revoked.is_empty() && verified.successions.is_empty());
        assert!(verified.issued > 0, "issued is the clock's Unix time");
    }

    #[test]
    fn serial_goes_up_from_the_previous_list() {
        let root = setup("serial");
        let official_file = root.join("official.txt");
        let official = keygen_file(&official_file).expect("keygen");
        let alice = key(&root, "alice.txt");
        let bob = key(&root, "bob.txt");
        let first = write_list(&root, &format!("publisher alice {alice} alice\n"));
        let (signed, _) = sign_list_file(&first, &official_file, None, None).expect("first");
        let second = root.join("second.txt");
        fs::write(&second, format!("publisher alice {alice} alice\npublisher bob {bob} bob\n")).expect("list");
        let out = root.join("second.signed");
        let (written, list) = sign_list_file(&second, &official_file, Some(&signed), Some(&out)).expect("second");
        assert_eq!(written, out);
        assert_eq!(list.serial, 2);
        assert_eq!(list.publishers.len(), 2);
        let bytes = fs::read(&out).expect("signed list");
        let verified = signed_pack::verify_list(&bytes, &signed_pack::key_from_hex(&official).expect("hex")).expect("verifies");
        assert_eq!(verified.serial, 2);

        // a previous list signed by another official key cannot be the base
        let other = root.join("other.txt");
        keygen_file(&other).expect("keygen");
        let err = sign_list_file(&second, &other, Some(&signed), None).expect_err("another official key");
        assert!(err.contains("signed by the official key"), "{err}");
    }

    #[test]
    fn a_clashing_prefix_is_refused() {
        let root = setup("clash");
        let official = root.join("official.txt");
        keygen_file(&official).expect("keygen");
        let a = key(&root, "a.txt");
        let b = key(&root, "b.txt");
        for text in [
            format!("publisher a {a} game\npublisher b {b} game-tools\n"),
            format!("publisher a {a} vox-extra\n"),
        ] {
            let list = write_list(&root, &text);
            let err = sign_list_file(&list, &official, None, None).expect_err("a clash is refused");
            assert!(err.contains("clashes"), "{err}");
        }
        assert!(!root.join("list.txt.signed").exists(), "nothing is written");
    }

    #[test]
    fn a_succession_signed_by_the_old_key_verifies() {
        let root = setup("succeed");
        let official_file = root.join("official.txt");
        let official = keygen_file(&official_file).expect("keygen");
        let old = key(&root, "old.txt");
        let new = key(&root, "new.txt");
        let list = write_list(
            &root,
            &format!(
                "publisher oldname {old} oldname\npublisher newname {new} newname\nsucceed {old} {new} {}\n",
                root.join("old.txt").display()
            ),
        );
        let (signed, parsed) = sign_list_file(&list, &official_file, None, None).expect("sign");
        let bytes = fs::read(&signed).expect("signed list");
        let verified = signed_pack::verify_list(&bytes, &signed_pack::key_from_hex(&official).expect("hex")).expect("verifies");
        assert_eq!(verified, parsed);
        assert_eq!(verified.successions.len(), 1);
        assert_eq!(signed_pack::key_hex(&verified.successions[0].old), old);
        assert_eq!(signed_pack::key_hex(&verified.successions[0].new), new);

        // another key's file cannot make the succession: it must be the old key's
        let list = write_list(
            &root,
            &format!("publisher newname {new} newname\nsucceed {old} {new} {}\n", root.join("new.txt").display()),
        );
        let err = sign_list_file(&list, &official_file, None, None).expect_err("not the old key");
        assert!(err.contains(":2: ") && err.contains("not the old key"), "{err}");
    }

    #[test]
    fn a_bad_line_reports_its_number() {
        let root = setup("line");
        let official = root.join("official.txt");
        keygen_file(&official).expect("keygen");
        let a = key(&root, "a.txt");
        let zeros = "zz".repeat(32);
        for (text, line) in [
            (format!("# approved\n\npublisher a {a} a\nfrobnicate x\n"), 4),
            (format!("publisher a {a} a extra\n"), 1),
            (format!("publisher a {a}\n"), 1),
            (format!("revoke {zeros}\n"), 1),
            (format!("publisher a {a} a\nrevoke ABCD\n"), 2),
        ] {
            let list = write_list(&root, &text);
            let err = sign_list_file(&list, &official, None, None).expect_err("a bad line is refused");
            assert!(err.starts_with(&format!("{}:{line}: ", list.display())), "{err}");
        }
    }

    #[test]
    fn a_key_in_a_git_work_tree_is_refused() {
        let root = setup("git");
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).expect("a work tree");
        let spare = root.join("spare.txt");
        let a = keygen_file(&spare).expect("keygen");

        // the official key
        let official_in_repo = repo.join("official.txt");
        fs::copy(&spare, &official_in_repo).expect("copy the key in");
        let list = write_list(&root, &format!("publisher a {a} a\n"));
        let err = sign_list_file(&list, &official_in_repo, None, None).expect_err("refused");
        assert!(err.contains("git work tree"), "{err}");

        // a succession's old key
        let official = root.join("official.txt");
        keygen_file(&official).expect("keygen");
        let old_in_repo = repo.join("old.txt");
        fs::copy(&spare, &old_in_repo).expect("copy the key in");
        let new = key(&root, "new.txt");
        let list = write_list(
            &root,
            &format!("publisher n {new} n\nsucceed {a} {new} {}\n", old_in_repo.display()),
        );
        let err = sign_list_file(&list, &official, None, None).expect_err("refused");
        assert!(err.contains("git work tree"), "{err}");
        assert!(!root.join("list.txt.signed").exists(), "nothing is written");
    }
}
