//! Signed packs: the manifest that lists a pack's files, and the one byte form it is signed in.
//!
//! A pack is a set of data-only files (block definitions, textures, models, sounds) that a world
//! names and any host can serve. Its manifest says what the pack is (name, version, the
//! publisher's key) and lists each file by path, kind, format, length and hash. This module holds
//! the manifest's types, the checks on them and their encoding: no engine, no I/O, no clock.
//!
//! The encoding is postcard, and [`decode`] takes only the bytes [`encode`] would write, so
//! trailing bytes, unsorted entries and padded numbers are refused.
//!
//! The signed file is the body, then a 64-byte Ed25519 signature over [`PACK_DOMAIN`] and the
//! body ([`sign`], [`verify`]). Its [`PackId`] is BLAKE3 over those bytes. A file the pack names
//! is checked by length, then BLAKE3, whole or in pieces ([`check_file`], [`FileCheck`]). See
//! docs/design/signed-packs.md, sections 2 and 3.
//!
//! The publisher list (section 5) says which keys may publish, which are revoked, and which
//! key succeeds which. It is signed by the official key, offline, in the same shape as a pack
//! file ([`PublisherList`], [`sign_list`], [`verify_list`]); [`Trust`] answers the trust questions
//! (keys, successions, pack-name prefixes, freshness) from it. Time is passed in, never read.
//!
//! A world names the packs it wants as [`PackRef`]s, read from its settings by
//! [`refs_from_settings`]. [`accepts`] decides whether a verified manifest satisfies one,
//! [`HighWater`] keeps the highest version accepted for each publisher's pack, and [`check_deps`]
//! checks that a loaded set is complete. Fetching and choosing the newest version are not here.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// The manifest's layout version (its first field). A changed layout is version 2 and a new
/// signing domain, so an old reader refuses it rather than misreading it.
pub const FORMAT: u8 = 1;

// The caps below are the proposals of signed-packs.md section 3 ("all proposed"); this step
// fixes them in code, and the document follows the code.

/// The most bytes a manifest body may take. The signed file adds 64 signature bytes after it;
/// `verify` checks the whole signed file against this plus 64.
pub const MAX_BODY_BYTES: usize = 1 << 20;
/// The most entries in one pack (proposed).
pub const MAX_ENTRIES: usize = 4096;
/// The longest path, in bytes (proposed).
pub const MAX_PATH_BYTES: usize = 128;
/// The longest pack name, in characters (proposed, section 2).
pub const MAX_NAME_BYTES: usize = 32;
/// The most bytes in an entry's format tag. Section 2 gives only short examples such as `ktx2-bc`;
/// this limit is chosen here and is not in the document.
pub const MAX_FORMAT_BYTES: usize = 16;
/// The largest file on a native build (proposed).
pub const MAX_FILE_BYTES: u64 = 256 << 20;
/// The largest file on wasm32, where the browser holds the bytes twice while copying them and a
/// `usize` is 32 bits (proposed).
pub const MAX_FILE_BYTES_WASM: u64 = 128 << 20;
/// The most bytes all of one pack's files add up to (proposed).
pub const MAX_PACK_BYTES: u64 = 4 << 30;
/// The most `mirrors` a manifest names (proposed).
pub const MAX_MIRRORS: usize = 4;
/// The longest mirror address, in bytes (proposed).
pub const MAX_MIRROR_BYTES: usize = 256;
/// The most `depends` a manifest names (proposed).
pub const MAX_DEPENDS: usize = 8;
/// The signing domain: the publisher's signature covers this, then the body. It keeps a signature
/// made for another purpose (a ticket, a token) from passing as a pack's.
pub const PACK_DOMAIN: &[u8] = b"vox-pack-v1\0";
/// The length of the Ed25519 signature at the end of a signed file.
const SIG_BYTES: usize = 64;

/// The largest single file this build accepts. `len` is checked against it before anything is
/// decoded.
pub const fn max_file_bytes() -> u64 {
    if cfg!(target_arch = "wasm32") { MAX_FILE_BYTES_WASM } else { MAX_FILE_BYTES }
}

/// What a pack file is. The list is closed in version 1: a manifest naming another kind fails
/// verification. The order is the wire order (postcard writes the index, one byte here), so it
/// must not change.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Blocks,
    Shapes,
    Reactions,
    Materials,
    Texture,
    Prop,
    Model,
    Sound,
    Font,
    Image,
    Data,
    /// a `circuits` file: parts for the circuit solver (signed-packs.md section 7); added after
    /// `Data` so the earlier indexes keep their meaning
    Circuits,
}

/// A pack this one needs: its name, the key that publishes it, and the oldest version it accepts.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Depend {
    pub name: String,
    /// Ed25519 public key
    pub publisher: [u8; 32],
    pub min_version: u32,
}

/// One file in a pack.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// the logical path inside the pack (`textures/colour.256.bc.ktx2`); see [`check_path`]
    pub path: String,
    pub kind: Kind,
    /// a short ASCII tag for the file's format (`json`, `png`, `ktx2-bc`)
    pub format: String,
    /// the texture size in pixels, 0 for anything else
    pub px: u16,
    /// the file's length in bytes
    pub len: u64,
    /// BLAKE3 of the file, 32 bytes
    pub hash: [u8; 32],
}

/// A pack's manifest: what it is, who published it, and the files it holds.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// the layout version, [`FORMAT`]
    pub format: u8,
    /// the pack's name (see [`check_name`])
    pub name: String,
    /// only goes up
    pub version: u32,
    /// the publisher's Ed25519 public key
    pub publisher: [u8; 32],
    pub depends: Vec<Depend>,
    /// sorted by path, no duplicates
    pub entries: Vec<Entry>,
    /// optional base URLs where the files can be fetched: a hint, not trusted
    pub mirrors: Vec<String>,
}

/// The manifest's one byte form. Infallible: these plain types always serialise.
pub fn encode(m: &Manifest) -> Vec<u8> {
    postcard::to_stdvec(m).expect("manifest")
}

/// Read a manifest, refusing anything [`encode`] would not have written: trailing bytes, a cap
/// exceeded, a bad path or name, unsorted or repeated entries, or a number written in a longer
/// form than it needs.
pub fn decode(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_BODY_BYTES {
        return Err(format!("the manifest is {} bytes; at most {MAX_BODY_BYTES} are allowed", bytes.len()));
    }
    let (m, rest): (Manifest, &[u8]) = postcard::take_from_bytes(bytes).map_err(|_| "bad manifest")?;
    if !rest.is_empty() {
        return Err("there are bytes after the manifest".into());
    }
    check(&m)?;
    if encode(&m) != bytes {
        return Err("the manifest is not in its canonical form".into());
    }
    Ok(m)
}

/// The checks on a manifest's fields and caps (not the byte form; [`decode`] does that).
fn check(m: &Manifest) -> Result<(), String> {
    if m.format != FORMAT {
        return Err(format!("the manifest is format {}; this build reads format {FORMAT}", m.format));
    }
    check_name(&m.name)?;
    if m.depends.len() > MAX_DEPENDS {
        return Err(format!("a pack depends on at most {MAX_DEPENDS} packs"));
    }
    for d in &m.depends {
        check_name(&d.name)?;
    }
    if m.mirrors.len() > MAX_MIRRORS {
        return Err(format!("a pack names at most {MAX_MIRRORS} mirrors"));
    }
    for url in &m.mirrors {
        if url.is_empty() || url.len() > MAX_MIRROR_BYTES || url.chars().any(char::is_control) {
            return Err(format!("a mirror must be 1 to {MAX_MIRROR_BYTES} bytes with no control characters"));
        }
        // a mirror is fetched like a reference's url, so it gets the same address rule: https to a
        // plain host, no credentials. The fetch makes the address checks on top of this.
        check_ref_url(url)?;
    }
    if m.entries.len() > MAX_ENTRIES {
        return Err(format!("a pack holds at most {MAX_ENTRIES} entries"));
    }
    let mut total: u64 = 0;
    let mut prev: Option<&str> = None;
    for e in &m.entries {
        check_path(&e.path)?;
        if prev.is_some_and(|p| e.path.as_str() <= p) {
            return Err("the entries are not sorted by path, or a path is repeated".into());
        }
        prev = Some(&e.path);
        check_tag(&e.format)?;
        if e.len > max_file_bytes() || usize::try_from(e.len).is_err() {
            return Err(format!("a file is larger than {} bytes", max_file_bytes()));
        }
        // a sum over the whole pack, checked so that hostile lengths cannot wrap it
        total = total.checked_add(e.len).ok_or("the pack's files add up to too much")?;
        if total > MAX_PACK_BYTES {
            return Err(format!("the pack's files add up to more than {MAX_PACK_BYTES} bytes"));
        }
    }
    Ok(())
}

/// A pack name: 1 to [`MAX_NAME_BYTES`] of lowercase letters, digits and `-`, not starting or ending
/// with `-`. The Worker's `/packs/heads/` pattern (apps/edge/src/worker.ts) uses the same rule, so a
/// head this refuses is never one it has to serve.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err("a pack name is 1 to 32 characters of a-z, 0-9 and -, not starting or ending with -".into())
    }
}

/// A format tag: 1 to [`MAX_FORMAT_BYTES`] of lowercase letters, digits and `-`.
fn check_tag(tag: &str) -> Result<(), String> {
    let ok = !tag.is_empty()
        && tag.len() <= MAX_FORMAT_BYTES
        && tag.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err("a format tag is short lowercase ASCII (a-z, 0-9, -)".into()) }
}

/// A path inside a pack: 1 to [`MAX_PATH_BYTES`] bytes of `a-z 0-9 . _ - /`, with no empty part
/// (so no leading, trailing or doubled `/`), no part that is `.` or `..`, no part ending in `.`,
/// and no part whose text before its first `.` is a Windows device name. The device-name rule is
/// for Windows clients: the desktop cache is by hash, but a path must stay safe if it is ever
/// written to disk there.
pub fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(format!("a path is 1 to {MAX_PATH_BYTES} bytes"));
    }
    if !path.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'/')) {
        return Err("a path may only hold a-z, 0-9, . _ - and /".into());
    }
    for part in path.split('/') {
        if part.is_empty() {
            return Err("a path has an empty part (a leading, trailing or doubled /)".into());
        }
        if part == "." || part == ".." {
            return Err("a path may not have a part that is . or ..".into());
        }
        if part.ends_with('.') {
            return Err("a path part may not end in .".into());
        }
        if is_device_name(part) {
            return Err("a path part is a Windows device name (con, nul, com1, ...)".into());
        }
    }
    Ok(())
}

/// Whether the text before a part's first `.` is a Windows device name: `con`, `prn`, `aux`,
/// `nul`, or `com1` to `com9` and `lpt1` to `lpt9`. Windows reads `nul.txt` as the device too.
fn is_device_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").as_bytes();
    match stem {
        b"con" | b"prn" | b"aux" | b"nul" => true,
        [b'c', b'o', b'm', d] | [b'l', b'p', b't', d] => (b'1'..=b'9').contains(d),
        _ => false,
    }
}

/// A pack's id: BLAKE3 over its whole signed file (body, then signature). It names one exact
/// signed manifest, so it is the value a world pins to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackId(pub [u8; 32]);

impl PackId {
    /// 64 lower-case hex digits.
    pub fn to_hex(self) -> String {
        key_hex(&self.0)
    }

    /// Reads 64 lower-case hex digits; upper case and anything else is refused.
    pub fn from_hex(s: &str) -> Result<PackId, String> {
        key_from_hex(s).map(PackId).map_err(|_| "a pack id is 64 lower-case hex digits".into())
    }
}

/// A key or an id as 64 lower-case hex digits. Lower case only, so one key is one string in
/// every place it is written (levels, `Welcome`, lists).
pub fn key_hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads 64 lower-case hex digits back into 32 bytes. Anything else (upper case, spaces, another
/// length) is refused.
pub fn key_from_hex(s: &str) -> Result<[u8; 32], String> {
    let raw = s.as_bytes();
    if raw.len() != 64 || !raw.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)) {
        return Err("a key is 64 lower-case hex digits".into());
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        // the text is ASCII hex by the check above, so the slice is on character boundaries
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| "not hex")?;
    }
    Ok(out)
}

/// The id of a signed file: BLAKE3 over all of its bytes, body and signature.
pub fn pack_id(signed: &[u8]) -> PackId {
    PackId(*blake3::hash(signed).as_bytes())
}

/// The signed file for `m`: its body, then the publisher's signature over [`PACK_DOMAIN`] and the
/// body. `key` must be the key whose public half is `m.publisher`; [`verify`] refuses the file
/// otherwise.
pub fn sign(m: &Manifest, key: &SigningKey) -> Vec<u8> {
    let body = encode(m);
    let sig = key.sign(&[PACK_DOMAIN, &body].concat());
    [body, sig.to_bytes().to_vec()].concat()
}

/// A signed pack that checked out: its manifest and the id of its exact signed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub manifest: Manifest,
    pub id: PackId,
}

/// Check a signed file and read its manifest. The steps run in this order, each before anything
/// that depends on it: the whole file's size against the body cap plus the signature; the body
/// parsed only far enough to read the publisher key; `trusted` on that key; the signature, with
/// `verify_strict` (so small-order keys and non-canonical signatures fail); and only then
/// [`decode`], which also refuses a body that is not in its canonical form.
pub fn verify(bytes: &[u8], trusted: impl Fn(&[u8; 32]) -> bool) -> Result<Verified, String> {
    let cap = MAX_BODY_BYTES + SIG_BYTES;
    if bytes.len() > cap {
        return Err(format!("the pack file is {} bytes; at most {cap} are allowed", bytes.len()));
    }
    if bytes.len() < SIG_BYTES {
        return Err("the pack file is too short to hold a signature".into());
    }
    let (body, sig) = bytes.split_at(bytes.len() - SIG_BYTES);
    // only the publisher key is read from this parse; nothing else is used before the signature passes
    let (m, _): (Manifest, &[u8]) = postcard::take_from_bytes(body).map_err(|_| "bad manifest")?;
    let key = VerifyingKey::from_bytes(&m.publisher).map_err(|_| "not a public key")?;
    if !trusted(&m.publisher) {
        return Err("this pack's publisher is not trusted".into());
    }
    let sig = Signature::from_slice(sig).map_err(|_| "bad signature")?;
    key.verify_strict(&[PACK_DOMAIN, body].concat(), &sig)
        .map_err(|_| "this pack wasn't signed by its publisher")?;
    let manifest = decode(body)?;
    Ok(Verified { manifest, id: pack_id(bytes) })
}

/// Streams one file into its length and BLAKE3 check: feed the bytes in pieces with
/// [`FileCheck::update`], then [`FileCheck::finish`]. More bytes than the entry's `len` are
/// refused as they arrive, so a host cannot stream past the length the pack names.
pub struct FileCheck {
    hasher: blake3::Hasher,
    len: u64,
    seen: u64,
    hash: [u8; 32],
}

impl FileCheck {
    pub fn new(e: &Entry) -> FileCheck {
        FileCheck { hasher: blake3::Hasher::new(), len: e.len, seen: 0, hash: e.hash }
    }

    /// Counts and hashes one piece. Refused (and nothing taken) if it would pass the entry's length.
    pub fn update(&mut self, bytes: &[u8]) -> Result<(), String> {
        let n = bytes.len() as u64;
        // `seen` never passes `len`, so this subtraction cannot wrap
        if n > self.len - self.seen {
            return Err(format!("the file is longer than its entry's {} bytes", self.len));
        }
        self.hasher.update(bytes);
        self.seen += n;
        Ok(())
    }

    /// Checks the length, then the hash.
    pub fn finish(self) -> Result<(), String> {
        if self.seen != self.len {
            return Err(format!("the file is {} bytes; its entry says {}", self.seen, self.len));
        }
        if *self.hasher.finalize().as_bytes() != self.hash {
            return Err("the file's hash does not match its entry".into());
        }
        Ok(())
    }
}

/// Checks one whole file against its entry: the length first, then BLAKE3.
pub fn check_file(e: &Entry, bytes: &[u8]) -> Result<(), String> {
    let mut check = FileCheck::new(e);
    check.update(bytes)?;
    check.finish()
}

/// The publisher list's signing domain: the official key signs this, then the body.
pub const LIST_DOMAIN: &[u8] = b"vox-publishers-v1\0";
/// The succession's signing domain: the old key signs this, then `old` and `new` (section 5).
pub const SUCCESSION_DOMAIN: &[u8] = b"vox-succession-v1\0";
/// The built-in official prefix (section 7): `vox` and `vox-*` are official packs only.
pub const OFFICIAL_PREFIX: &str = "vox";

/// The official publisher's public key, 64 lower-case hex digits (section 5, step R2.4). Its private
/// half is a key file on the owner's machine, offline: it is never in the repository, never in CI and
/// never read by any program here. CI only verifies signed files against this public half.
pub const OFFICIAL_KEY_HEX: &str = "7e035f8bfce50439d8fd82879a3cc8a3f9c74697c81834d7cf99fa750ceca870";

/// The built-in official key as bytes. [`OFFICIAL_KEY_HEX`] is checked by the test `official` to be
/// 64 lower-case hex digits, so the parse cannot fail at run time.
pub fn official_key() -> [u8; 32] {
    key_from_hex(OFFICIAL_KEY_HEX).expect("OFFICIAL_KEY_HEX is 64 lower-case hex digits")
}

// The caps on the list are chosen here (section 5 gives none); the document follows the code.

/// The most bytes a publisher list file may take, signature included.
pub const MAX_LIST_BYTES: usize = 1 << 18;
/// The most publishers in one list.
pub const MAX_PUBLISHERS: usize = 256;
/// The most revoked keys in one list.
pub const MAX_REVOKED: usize = 4096;
/// The most successions in one list.
pub const MAX_SUCCESSIONS: usize = 256;
/// The longest publisher name (a label for people reading the list), in bytes.
pub const MAX_PUBLISHER_NAME_BYTES: usize = 64;

/// One approved publisher: a label, the key that signs its packs, and the pack-name prefix that
/// key may publish under (section 7).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Publisher {
    pub name: String,
    /// Ed25519 public key
    pub key: [u8; 32],
    /// lowercase letters, digits and `-`, not starting or ending with `-`; a pack name is this or
    /// this followed by `-` and more
    pub prefix: String,
}

/// `new` replaces `old`. The signature is by `old`, over [`SUCCESSION_DOMAIN`], `old` and `new`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    pub old: [u8; 32],
    pub new: [u8; 32],
    /// 64 bytes. A `Vec` because serde has no impl for an array this long.
    pub signature: Vec<u8>,
}

/// The approved publishers, as the directory serves them and the official key signs them.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PublisherList {
    /// only goes up; a client refuses a lower one than it holds ([`Trust::accept_newer`])
    pub serial: u32,
    /// Unix seconds; [`Trust::fresh`] reads it
    pub issued: u64,
    pub publishers: Vec<Publisher>,
    pub revoked: Vec<[u8; 32]>,
    pub successions: Vec<Succession>,
}

/// The list's one byte form. Infallible: these plain types always serialise.
pub fn encode_list(l: &PublisherList) -> Vec<u8> {
    postcard::to_stdvec(l).expect("publisher list")
}

/// Read a publisher list, refusing anything [`encode_list`] would not have written, and anything
/// [`check_list`] refuses. `official` is the key the list must be signed by; the signature itself
/// is checked by [`verify_list`], which calls this.
pub fn decode_list(bytes: &[u8], official: &[u8; 32]) -> Result<PublisherList, String> {
    if bytes.len() > MAX_LIST_BYTES {
        return Err(format!("the publisher list is {} bytes; at most {MAX_LIST_BYTES} are allowed", bytes.len()));
    }
    let (l, rest): (PublisherList, &[u8]) = postcard::take_from_bytes(bytes).map_err(|_| "bad publisher list")?;
    if !rest.is_empty() {
        return Err("there are bytes after the publisher list".into());
    }
    check_list(&l, official)?;
    if encode_list(&l) != bytes {
        return Err("the publisher list is not in its canonical form".into());
    }
    Ok(l)
}

/// Whether `name` is `prefix`, or `prefix` followed by `-` and more.
fn under_prefix(name: &str, prefix: &str) -> bool {
    name == prefix || name.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('-'))
}

/// Whether two prefixes may not both be in one list: equal, or one is the other followed by `-`.
fn clash(a: &str, b: &str) -> bool {
    under_prefix(a, b) || under_prefix(b, a)
}

/// The bytes a succession's signature covers.
fn succession_message(old: &[u8; 32], new: &[u8; 32]) -> Vec<u8> {
    [SUCCESSION_DOMAIN, old, new].concat()
}

/// Whether a succession's signature is by its old key.
fn succession_ok(s: &Succession) -> bool {
    let (Ok(key), Ok(sig)) = (VerifyingKey::from_bytes(&s.old), Signature::from_slice(s.signature.as_slice())) else {
        return false;
    };
    key.verify_strict(&succession_message(&s.old, &s.new), &sig).is_ok()
}

/// The succession by `old` naming `new`. Signed by `old`, so only the old key's holder can make it.
pub fn succession(old: &SigningKey, new: &[u8; 32]) -> Succession {
    let old_bytes = old.verifying_key().to_bytes();
    let sig = old.sign(&succession_message(&old_bytes, new));
    Succession { old: old_bytes, new: *new, signature: sig.to_bytes().to_vec() }
}

/// The checks on a list, shared by [`decode_list`], [`sign_list`] and [`verify_list`], so the tool
/// can never sign a list that clients refuse. They cover the caps, names and prefixes, the prefix
/// clashes (the built-in `vox` counts), duplicate keys, the official key's place (never a
/// publisher, never revoked, never replaced), and the succession rules of section 5, signatures
/// included. `official` is the key the list is signed by.
fn check_list(l: &PublisherList, official: &[u8; 32]) -> Result<(), String> {
    if l.publishers.len() > MAX_PUBLISHERS {
        return Err(format!("a list holds at most {MAX_PUBLISHERS} publishers"));
    }
    if l.revoked.len() > MAX_REVOKED {
        return Err(format!("a list holds at most {MAX_REVOKED} revoked keys"));
    }
    if l.successions.len() > MAX_SUCCESSIONS {
        return Err(format!("a list holds at most {MAX_SUCCESSIONS} successions"));
    }
    // A list cannot revoke the official key: with no list the official key is trusted, and a
    // list that revoked it would switch every official pack off. Rotating it needs a new client
    // build (signed-packs.md section 5).
    if l.revoked.contains(official) {
        return Err("the official key cannot be revoked by a list; rotating it needs a client build".into());
    }
    let mut prefixes: Vec<&str> = vec![OFFICIAL_PREFIX];
    let mut keys: Vec<&[u8; 32]> = Vec::new();
    for p in &l.publishers {
        if p.name.is_empty() || p.name.len() > MAX_PUBLISHER_NAME_BYTES || p.name.chars().any(char::is_control) {
            return Err(format!("a publisher name is 1 to {MAX_PUBLISHER_NAME_BYTES} bytes with no control characters"));
        }
        check_name(&p.prefix)
            .map_err(|_| "a publisher's prefix is 1 to 32 characters of a-z, 0-9 and -, not starting or ending with -".to_string())?;
        if prefixes.iter().any(|q| clash(q, &p.prefix)) {
            return Err(format!("the prefix {} clashes with another prefix in the list", p.prefix));
        }
        if VerifyingKey::from_bytes(&p.key).is_err() {
            return Err("a publisher's key is not a public key".into());
        }
        if p.key == *official {
            return Err("the official key is listed as a publisher".into());
        }
        if keys.contains(&&p.key) {
            return Err("a key is listed as a publisher twice".into());
        }
        prefixes.push(&p.prefix);
        keys.push(&p.key);
    }
    for (i, s) in l.successions.iter().enumerate() {
        if s.signature.len() != SIG_BYTES {
            return Err("a succession's signature is 64 bytes".into());
        }
        if s.old == s.new {
            return Err("a succession names the same key twice".into());
        }
        if s.old == *official {
            return Err("a succession cannot replace the official key; rotating it needs a client build".into());
        }
        if l.successions[..i].iter().any(|t| t.old == s.old) {
            return Err("a list holds one succession for each old key".into());
        }
        // one step only: a key that is replaced may not also be a successor
        if l.successions.iter().any(|t| t.old == s.new) {
            return Err("a succession's new key is itself an old key in the list".into());
        }
        if !succession_ok(s) {
            return Err("a succession is not signed by its old key".into());
        }
        if !l.publishers.iter().any(|p| p.key == s.new) {
            return Err("a succession names a key that is not an approved publisher".into());
        }
    }
    Ok(())
}

/// The signed list file for `l`: its body, then the official key's signature over [`LIST_DOMAIN`]
/// and the body. `key` must be the official key; [`verify_list`] refuses the file otherwise. The
/// same checks as [`verify_list`] run first, so a list that clients would refuse is not signed.
pub fn sign_list(l: &PublisherList, key: &SigningKey) -> Result<Vec<u8>, String> {
    let body = encode_list(l);
    if body.len() + SIG_BYTES > MAX_LIST_BYTES {
        return Err(format!("the publisher list is more than {MAX_LIST_BYTES} bytes"));
    }
    check_list(l, &key.verifying_key().to_bytes())?;
    let sig = key.sign(&[LIST_DOMAIN, &body].concat());
    Ok([body, sig.to_bytes().to_vec()].concat())
}

/// Check a signed list and read it. Size first, then the official signature (`verify_strict`),
/// and only then the body is decoded and checked by [`check_list`] (the official key may not be a
/// publisher, and every succession must be signed by its old key and name an approved publisher).
pub fn verify_list(bytes: &[u8], official: &[u8; 32]) -> Result<PublisherList, String> {
    if bytes.len() > MAX_LIST_BYTES {
        return Err(format!("the publisher list is {} bytes; at most {MAX_LIST_BYTES} are allowed", bytes.len()));
    }
    if bytes.len() < SIG_BYTES {
        return Err("the publisher list is too short to hold a signature".into());
    }
    let (body, sig) = bytes.split_at(bytes.len() - SIG_BYTES);
    let key = VerifyingKey::from_bytes(official).map_err(|_| "the official key is not a public key")?;
    let sig = Signature::from_slice(sig).map_err(|_| "bad signature")?;
    key.verify_strict(&[LIST_DOMAIN, body].concat(), &sig)
        .map_err(|_| "the publisher list wasn't signed by the official key")?;
    decode_list(body, official)
}

/// What a client trusts: the built-in official key and the last publisher list it verified
/// (none on a first run, or offline). Lists come in through [`verify_list`] and
/// [`Trust::accept_newer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trust {
    pub official: [u8; 32],
    pub list: Option<PublisherList>,
}

impl Trust {
    /// Whether packs signed by `key` may load. A revoked key is refused everywhere, the official
    /// key included (though [`check_list`] never lets a list revoke it, so that case needs a
    /// `Trust` built by hand). Otherwise the official key and any approved publisher are trusted.
    pub fn trusts(&self, key: &[u8; 32]) -> bool {
        if self.revoked(key) {
            return false;
        }
        *key == self.official || self.approved(key)
    }

    /// Whether `new` stands for `old`: the list holds the one succession naming `new` for `old`,
    /// its signature is by `old` (checked again here, since `Trust`'s fields are public), and
    /// `new` is an approved publisher that is not revoked.
    pub fn speaks_for(&self, old: &[u8; 32], new: &[u8; 32]) -> bool {
        let Some(l) = &self.list else {
            return false;
        };
        let Some(s) = l.successions.iter().find(|s| s.old == *old) else {
            return false;
        };
        s.new == *new && succession_ok(s) && self.approved(new) && !self.revoked(new)
    }

    /// Whether a pack name fits the prefix of the publisher `publisher` names (section 7). A
    /// successor's prefix stands in for an old key that is no longer listed. Unknown keys fail.
    pub fn name_ok(&self, publisher: &[u8; 32], name: &str) -> bool {
        let Some(prefix) = self.prefix_of(publisher) else {
            return false;
        };
        check_name(name).is_ok() && under_prefix(name, prefix)
    }

    /// Whether the list is no more than `max_age_secs` past its `issued`. With no list there is
    /// nothing to be fresh, so this is false; the official key needs no list, so it is not asked.
    pub fn fresh(&self, now_secs: u64, max_age_secs: u64) -> bool {
        self.list.as_ref().is_some_and(|l| now_secs.saturating_sub(l.issued) <= max_age_secs)
    }

    /// Take a list if its serial is not lower than the one held, and if its serial is the same its
    /// `issued` is not earlier. Pass only a list from [`verify_list`]; this does not check the
    /// signature.
    pub fn accept_newer(&mut self, list: PublisherList) -> Result<(), String> {
        match &self.list {
            Some(held) if list.serial < held.serial || (list.serial == held.serial && list.issued < held.issued) => {
                Err(format!(
                    "the publisher list is serial {} issued {}; this client holds serial {} issued {}",
                    list.serial, list.issued, held.serial, held.issued
                ))
            }
            _ => {
                self.list = Some(list);
                Ok(())
            }
        }
    }

    fn approved(&self, key: &[u8; 32]) -> bool {
        self.list.as_ref().is_some_and(|l| l.publishers.iter().any(|p| p.key == *key))
    }

    fn revoked(&self, key: &[u8; 32]) -> bool {
        self.list.as_ref().is_some_and(|l| l.revoked.contains(key))
    }

    /// The prefix of `key`: the built-in one for the official key, else its listed prefix, else
    /// (one step only) the prefix of the key it succeeds.
    fn prefix_of(&self, key: &[u8; 32]) -> Option<&str> {
        if *key == self.official {
            return Some(OFFICIAL_PREFIX);
        }
        let l = self.list.as_ref()?;
        if let Some(p) = l.publishers.iter().find(|p| p.key == *key) {
            return Some(&p.prefix);
        }
        let s = l.successions.iter().find(|s| s.old == *key)?;
        l.publishers.iter().find(|p| p.key == s.new).map(|p| p.prefix.as_str())
    }
}

/// The most packs a world loads, `vox` included (signed-packs.md section 6, proposed).
pub const MAX_WORLD_PACKS: usize = 16;
/// The most `urls` one reference lists (section 6, proposed).
pub const MAX_REF_URLS: usize = 4;
/// The longest reference URL, in bytes (section 6, proposed).
pub const MAX_REF_URL_BYTES: usize = 256;
/// The most packs on one dependency chain, the top pack included (section 6, proposed; the
/// document does not say whether it counts the top pack, and this reads it so).
pub const MAX_DEPTH: usize = 4;
/// The most bytes [`HighWater::from_text`] reads. A full table of [`MAX_MARKS`] lines is about 450 KB.
pub const MAX_MARK_BYTES: usize = 1 << 19;
/// The most (publisher, name) marks one table holds.
pub const MAX_MARKS: usize = 4096;

/// A pack a world names: the key that publishes it, its name, the oldest version it accepts, an
/// optional pin to one exact signed file, and where to fetch it (signed-packs.md section 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRef {
    pub name: String,
    /// Ed25519 public key
    pub publisher: [u8; 32],
    pub min_version: u32,
    pub pin: Option<PackId>,
    pub urls: Vec<String>,
}

/// One entry of a world's `signed_packs` key as written. Unknown keys are refused, so a typo in a
/// reference is an error rather than a silently ignored pin.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRef {
    name: String,
    publisher: String,
    #[serde(default)]
    min_version: u32,
    pin: Option<String>,
    #[serde(default)]
    urls: Vec<String>,
}

/// A reference to an official pack: any version, from the built-in official host (no `urls`).
fn official_ref(name: &str, official: &[u8; 32]) -> PackRef {
    PackRef { name: name.into(), publisher: *official, min_version: 0, pin: None, urls: Vec::new() }
}

/// The references a world's settings name. `json` is `Settings::json`, the level's `world` object
/// as text.
///
/// With no `signed_packs` key the world gets the official default: `vox` and `vox-textures`, any version.
/// Otherwise the listed packs are read, and `vox` is added first when the list leaves it out,
/// since every palette's bare names are its blocks. `official` is the key that publishes the
/// official packs (the built-in key, passed in until step R2.4 builds it in).
///
/// Refused: a key or pin that is not 64 lower-case hex digits, a name outside [`check_name`], a
/// URL that is not `https://` to a host of `a-z`, `0-9`, `.` and `-` with an optional `:port` (no
/// `http`, no credentials, not even to loopback: local play is the fetch layer's business), a URL
/// over [`MAX_REF_URL_BYTES`] or with spaces or control characters, more than
/// [`MAX_REF_URLS`] URLs in one reference, more than [`MAX_WORLD_PACKS`] packs in all, the same
/// name listed twice, and any unknown key in a reference.
pub fn refs_from_settings(json: &str, official: &[u8; 32]) -> Result<Vec<PackRef>, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("the world's settings are not JSON: {e}"))?;
    let obj = v.as_object().ok_or("the world's settings are not a JSON object")?;
    let Some(packs) = obj.get("signed_packs") else {
        return Ok(vec![official_ref("vox", official), official_ref("vox-textures", official)]);
    };
    let items = packs.as_array().ok_or("the world's packs must be a list")?;
    // checked before any reference is read, so a long list costs nothing
    if items.len() > MAX_WORLD_PACKS {
        return Err(format!("a world lists at most {MAX_WORLD_PACKS} packs"));
    }
    let mut refs: Vec<PackRef> = Vec::with_capacity(items.len() + 1);
    for item in items {
        let raw: RawRef =
            serde_json::from_value(item.clone()).map_err(|e| format!("a pack reference is wrong: {e}"))?;
        let r = ref_from_raw(raw)?;
        if refs.iter().any(|q| q.name == r.name) {
            return Err(format!("the world lists {} twice", r.name));
        }
        refs.push(r);
    }
    if !refs.iter().any(|r| r.name == "vox") {
        refs.insert(0, official_ref("vox", official));
    }
    if refs.len() > MAX_WORLD_PACKS {
        return Err(format!("a world loads at most {MAX_WORLD_PACKS} packs, vox included"));
    }
    Ok(refs)
}

fn ref_from_raw(raw: RawRef) -> Result<PackRef, String> {
    check_name(&raw.name)?;
    let publisher = key_from_hex(&raw.publisher)?;
    let pin = raw.pin.as_deref().map(PackId::from_hex).transpose()?;
    if raw.urls.len() > MAX_REF_URLS {
        return Err(format!("a pack reference lists at most {MAX_REF_URLS} urls"));
    }
    for url in &raw.urls {
        check_ref_url(url)?;
    }
    Ok(PackRef { name: raw.name, publisher, min_version: raw.min_version, pin, urls: raw.urls })
}

/// Whether a reference URL is `https://` to a host name, optionally with a port. The fetch layer
/// makes the address checks (section 10); this refuses what would send a fetch to the wrong place
/// before it gets there: an empty host, a credential (`@`), a backslash that a browser reads as a
/// slash, an upper-case or odd host name, and a port that is not digits.
fn check_ref_url(url: &str) -> Result<(), String> {
    if url.len() > MAX_REF_URL_BYTES {
        return Err(format!("a pack url is at most {MAX_REF_URL_BYTES} bytes"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("a pack url has no spaces or control characters".into());
    }
    let rest = url.strip_prefix("https://").ok_or("a pack url is https://")?;
    // the authority ends at the first `/`, `?` or `#`; `@` and `\` are not in the host set, so
    // they are refused here
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host_ok = !host.is_empty()
        && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !host_ok || !port_ok {
        return Err("a pack url is https:// then a host of a-z, 0-9, . and - with an optional :port".into());
    }
    Ok(())
}

/// A pack as a world's `Welcome` names it: the version and file the server resolved, and where to
/// fetch it (signed-packs.md section 6). Keys and the id are hex, as a level writes them, so one
/// key or id is one string everywhere. The client checks what it fetched against this (step R4.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackUse {
    pub name: String,
    /// the publisher's key: 64 lower-case hex digits
    pub publisher: String,
    pub version: u32,
    /// the pack id (the signed manifest's hash): 64 lower-case hex digits
    pub id: String,
    /// where to fetch it (none for an official default)
    pub urls: Vec<String>,
}

impl PackUse {
    /// Checks one entry from the network with the rules a reference is held to: a name, hex
    /// keys, at most [`MAX_REF_URLS`] URLs, each `https://` and at most [`MAX_REF_URL_BYTES`].
    pub fn check(&self) -> Result<(), String> {
        check_name(&self.name)?;
        key_from_hex(&self.publisher)?;
        PackId::from_hex(&self.id)?;
        if self.urls.len() > MAX_REF_URLS {
            return Err(format!("a pack lists at most {MAX_REF_URLS} urls"));
        }
        for url in &self.urls {
            check_ref_url(url)?;
        }
        Ok(())
    }
}

/// Checks a world's resolved packs as a `Welcome` carries them: at most [`MAX_WORLD_PACKS`]
/// entries, each passing [`PackUse::check`].
pub fn check_uses(list: &[PackUse]) -> Result<(), String> {
    if list.len() > MAX_WORLD_PACKS {
        return Err(format!("a world lists at most {MAX_WORLD_PACKS} packs"));
    }
    list.iter().try_for_each(PackUse::check)?;
    // as refs_from_settings refuses: one name once, so a client never meets two packs it cannot tell apart
    for (i, u) in list.iter().enumerate() {
        if list[..i].iter().any(|o| o.name == u.name) {
            return Err(format!("a world lists {} twice", u.name));
        }
    }
    Ok(())
}

/// Whether a verified manifest satisfies a reference. It must be published by the reference's
/// key, or by a key that succeeds it (section 5); that key must be trusted now (a revoked key
/// fails here even if the file verified earlier); the manifest's name must be the reference's and
/// a name the reference's publisher may use (section 7: the prefix of the key the world names, or
/// of its successor when it is no longer listed). Then either the file is the pinned one (a pin
/// overrides `min_version`), or, with no pin, its version is at least `min_version`.
pub fn accepts(r: &PackRef, v: &Verified, trust: &Trust) -> Result<(), String> {
    let from = v.manifest.publisher;
    if from != r.publisher && !trust.speaks_for(&r.publisher, &from) {
        return Err(format!("{} is not published by the key the world names", r.name));
    }
    if !trust.trusts(&from) {
        return Err(format!("{}'s publisher is not trusted now", r.name));
    }
    if v.manifest.name != r.name {
        return Err(format!("the pack is {}, not {}", v.manifest.name, r.name));
    }
    if !trust.name_ok(&r.publisher, &r.name) {
        return Err(format!("{} is not a name its publisher may use", r.name));
    }
    match r.pin {
        Some(pin) if v.id != pin => Err(format!("{} is not the pinned file", r.name)),
        Some(_) => Ok(()),
        None if v.manifest.version < r.min_version => Err(format!(
            "{} is version {}; the world needs {} or later",
            r.name, v.manifest.version, r.min_version
        )),
        None => Ok(()),
    }
}

/// The highest version of each `(publisher, name)` this process has verified and accepted
/// (signed-packs.md section 4). It defends a world with no `signed_packs` key, which takes the official
/// packs at any version: a host cannot roll a client back to an older signed manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HighWater {
    marks: BTreeMap<([u8; 32], String), u32>,
}

impl HighWater {
    /// Refuses a manifest whose version is below the mark of its `(publisher, name)`. A pin does
    /// not get round this: a pinned file below the mark is refused too.
    pub fn check(&self, v: &Verified) -> Result<(), String> {
        let mark = self.marks.get(&(v.manifest.publisher, v.manifest.name.clone())).copied().unwrap_or(0);
        if v.manifest.version < mark {
            return Err(format!(
                "{} is version {}; this build has accepted version {mark}",
                v.manifest.name, v.manifest.version
            ));
        }
        Ok(())
    }

    /// Moves the mark up to this manifest's version, never down. Call it only after [`check`] has
    /// passed and the pack was accepted.
    ///
    /// [`check`]: HighWater::check
    pub fn note(&mut self, v: &Verified) {
        let mark = self.marks.entry((v.manifest.publisher, v.manifest.name.clone())).or_insert(0);
        *mark = (*mark).max(v.manifest.version);
    }

    /// The marks as text: one `<publisher hex> <name> <version>` line each, sorted. The caller
    /// writes it to disk; [`HighWater::from_text`] reads it back.
    pub fn to_text(&self) -> String {
        self.marks.iter().map(|((key, name), v)| format!("{} {name} {v}\n", key_hex(key))).collect()
    }

    /// Reads [`HighWater::to_text`]'s form back. The text is untrusted: its size and line count
    /// are capped, each line is checked, and the text must be exactly what `to_text` would write
    /// (sorted, no repeats, no stray spaces), so a damaged or hand-edited file is refused.
    pub fn from_text(text: &str) -> Result<HighWater, String> {
        if text.len() > MAX_MARK_BYTES {
            return Err(format!("the high-water file is {} bytes; at most {MAX_MARK_BYTES} are allowed", text.len()));
        }
        let mut hw = HighWater::default();
        for line in text.lines() {
            if hw.marks.len() >= MAX_MARKS {
                return Err(format!("the high-water file holds more than {MAX_MARKS} marks"));
            }
            let mut parts = line.split(' ');
            let (Some(key), Some(name), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err("a high-water line is: publisher name version".into());
            };
            let key = key_from_hex(key)?;
            check_name(name)?;
            let version: u32 = version.parse().map_err(|_| "a high-water version is a number".to_string())?;
            hw.marks.insert((key, name.to_string()), version);
        }
        if hw.to_text() != text {
            return Err("the high-water file is not in its canonical form".into());
        }
        Ok(hw)
    }
}

/// Checks the packs a world loads together, each a [`Verified`] file: every dependency a pack
/// names is in the set with at least its `min_version`, no chain is deeper than [`MAX_DEPTH`],
/// no pack depends on itself through others, and no (publisher, name) is in the set twice.
/// A dependency names its publisher's key exactly: a pack signed by a successor of that key does
/// not satisfy it.
pub fn check_deps(packs: &[Verified]) -> Result<(), String> {
    for (i, p) in packs.iter().enumerate() {
        let dup = packs[..i]
            .iter()
            .any(|q| q.manifest.publisher == p.manifest.publisher && q.manifest.name == p.manifest.name);
        if dup {
            return Err(format!("{} is loaded twice", p.manifest.name));
        }
    }
    for i in 0..packs.len() {
        visit(packs, i, &mut Vec::new())?;
    }
    Ok(())
}

/// Walks the dependencies of `packs[i]`. `path` holds the packs above it on this walk, so a
/// pack that is already there is a cycle. Each step is bounded by [`MAX_DEPTH`], so the walk
/// stops early on a long chain and the recursion stays short. Every path is walked, not just the
/// first one to reach a pack, so a deep chain is not hidden behind a shallow one.
fn visit(packs: &[Verified], i: usize, path: &mut Vec<usize>) -> Result<(), String> {
    if path.contains(&i) {
        return Err(format!("{} depends on itself through other packs", packs[i].manifest.name));
    }
    if path.len() >= MAX_DEPTH {
        return Err(format!("a chain of packs is deeper than {MAX_DEPTH}"));
    }
    path.push(i);
    let m = &packs[i].manifest;
    for d in &m.depends {
        let j = packs
            .iter()
            .position(|q| q.manifest.name == d.name && q.manifest.publisher == d.publisher)
            .ok_or_else(|| format!("{} needs {}, which the world does not list", m.name, d.name))?;
        if packs[j].manifest.version < d.min_version {
            return Err(format!(
                "{} needs {} version {} or later; the world has {}",
                m.name, d.name, d.min_version, packs[j].manifest.version
            ));
        }
        visit(packs, j, path)?;
    }
    path.pop();
    Ok(())
}

#[cfg(test)]
mod manifest {
    use super::*;

    fn entry(path: &str, len: u64) -> Entry {
        Entry { path: path.into(), kind: Kind::Model, format: "glb".into(), px: 0, len, hash: [7; 32] }
    }

    fn manifest(entries: Vec<Entry>) -> Manifest {
        Manifest {
            format: FORMAT,
            name: "acme-castle".into(),
            version: 3,
            publisher: [9; 32],
            depends: vec![Depend { name: "vox".into(), publisher: [1; 32], min_version: 1 }],
            entries,
            mirrors: vec!["https://mirror.test/packs".into()],
        }
    }

    /// The error `decode` gives for `m`'s bytes; panics if it accepts them.
    fn refused(m: &Manifest) -> String {
        match decode(&encode(m)) {
            Ok(_) => panic!("decode accepted {m:?}"),
            Err(e) => e,
        }
    }

    #[test]
    fn round_trip() {
        let m = manifest(vec![entry("models/dog.glb", 10), entry("textures/colour.256.bc.ktx2", 20)]);
        let bytes = encode(&m);
        assert_eq!(decode(&bytes), Ok(m));
    }

    #[test]
    fn refuses_unsorted_and_duplicated_paths() {
        let unsorted = manifest(vec![entry("textures/a.png", 1), entry("models/dog.glb", 1)]);
        assert!(refused(&unsorted).contains("sorted"));
        let duplicated = manifest(vec![entry("models/dog.glb", 1), entry("models/dog.glb", 2)]);
        assert!(refused(&duplicated).contains("sorted"));
    }

    #[test]
    fn refuses_over_long_paths() {
        let at_cap = "a".repeat(MAX_PATH_BYTES);
        assert!(decode(&encode(&manifest(vec![entry(&at_cap, 1)]))).is_ok());
        let over = "a".repeat(MAX_PATH_BYTES + 1);
        assert!(refused(&manifest(vec![entry(&over, 1)])).contains("path"));
    }

    #[test]
    fn refuses_dotdot_and_absolute_paths() {
        for path in ["../a", "a/../b", "a/./b", "/a", "a//b", "a/"] {
            assert!(refused(&manifest(vec![entry(path, 1)])).contains("path"), "{path} was accepted");
        }
    }

    #[test]
    fn refuses_trailing_bytes() {
        let mut bytes = encode(&manifest(vec![entry("models/dog.glb", 1)]));
        bytes.push(0);
        assert!(decode(&bytes).unwrap_err().contains("after the manifest"));
    }

    #[test]
    fn refuses_too_many_entries() {
        let entries = |n: usize| (0..n).map(|i| entry(&format!("f/{i:05}"), 1)).collect::<Vec<_>>();
        assert!(decode(&encode(&manifest(entries(MAX_ENTRIES)))).is_ok());
        assert!(refused(&manifest(entries(MAX_ENTRIES + 1))).contains("entries"));
    }

    #[test]
    fn refuses_a_len_over_the_cap() {
        assert!(refused(&manifest(vec![entry("models/dog.glb", max_file_bytes() + 1)])).contains("larger"));
    }

    #[test]
    fn refuses_an_unknown_kind_byte() {
        let e = entry("a", 1);
        let bytes = encode(&manifest(vec![e.clone()]));
        // the entry's bytes: a one-byte path length, the path, then the kind's one-byte index
        let entry_bytes = postcard::to_stdvec(&e).unwrap();
        let at = bytes.windows(entry_bytes.len()).position(|w| w == entry_bytes.as_slice()).unwrap();
        let kind_at = at + 2;
        assert_eq!(bytes[kind_at], 6, "Kind::Model is index 6");
        let mut bad = bytes.clone();
        bad[kind_at] = 12; // one past Kind::Circuits, the last kind
        assert!(decode(&bad).is_err());
        assert!(decode(&bytes).is_ok());
    }

    #[test]
    fn a_name_may_not_start_or_end_with_a_dash() {
        for name in ["-x", "x-", "-", "a-", "-a"] {
            assert!(check_name(name).is_err(), "{name} was accepted");
        }
        for name in ["x", "0", "a-b", "vox-1", "a".repeat(32).as_str()] {
            assert!(check_name(name).is_ok(), "{name} was refused");
        }
        assert!(check_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn a_mirror_must_be_a_plain_https_address() {
        for mirror in [
            "http://mirror.test/packs",
            "https://user:pw@mirror.test/packs",
            "https://vox.fail@evil.example/",
            "https://Mirror.test/packs",
            "https://",
        ] {
            let m = Manifest { mirrors: vec![mirror.into()], ..manifest(vec![]) };
            assert!(refused(&m).contains("https"), "{mirror} was accepted");
        }
        let good = Manifest { mirrors: vec!["https://mirror.example:8443/packs".into()], ..manifest(vec![]) };
        assert!(decode(&encode(&good)).is_ok());
    }

    #[test]
    fn refuses_windows_device_names() {
        for path in ["con", "textures/con.png", "nul.txt", "models/com1.glb", "lpt9", "foo."] {
            assert!(refused(&manifest(vec![entry(path, 1)])).contains("path"), "{path} was accepted");
        }
        // only the device name itself, not a longer word that starts with it
        assert!(decode(&encode(&manifest(vec![entry("models/console.glb", 1)]))).is_ok());
    }
}

#[cfg(test)]
mod sign {
    use super::*;
    use crate::auth::key_from_seed;
    use std::cell::Cell;

    fn publisher() -> SigningKey {
        key_from_seed([21; 32])
    }

    fn entry(path: &str, data: &[u8]) -> Entry {
        Entry {
            path: path.into(),
            kind: Kind::Data,
            format: "json".into(),
            px: 0,
            len: data.len() as u64,
            hash: *blake3::hash(data).as_bytes(),
        }
    }

    /// A manifest with one entry for `data`, and its signed file.
    fn signed(data: &[u8]) -> (Manifest, Vec<u8>) {
        let m = Manifest {
            format: FORMAT,
            name: "acme-castle".into(),
            version: 3,
            publisher: publisher().verifying_key().to_bytes(),
            depends: vec![],
            entries: vec![entry("data/castle.json", data)],
            mirrors: vec!["https://mirror.test/packs".into()],
        };
        let bytes = sign(&m, &publisher());
        (m, bytes)
    }

    fn trust_only_publisher(key: &[u8; 32]) -> bool {
        *key == publisher().verifying_key().to_bytes()
    }

    /// A body signed over `prefix` and the body (not over [`PACK_DOMAIN`]).
    fn sign_with_prefix(m: &Manifest, prefix: &[u8]) -> Vec<u8> {
        let body = encode(m);
        let sig = publisher().sign(&[prefix, &body].concat());
        [body, sig.to_bytes().to_vec()].concat()
    }

    #[test]
    fn a_good_file_verifies() {
        let (m, bytes) = signed(b"{}");
        let v = verify(&bytes, trust_only_publisher).unwrap();
        assert_eq!(v.manifest, m);
        assert_eq!(v.id, pack_id(&bytes));
        assert_eq!(v.id.0, *blake3::hash(&bytes).as_bytes());
        assert_eq!(decode(&bytes[..bytes.len() - SIG_BYTES]).unwrap(), m);
    }

    #[test]
    fn a_changed_manifest_byte_fails() {
        let (_, mut bytes) = signed(b"{}");
        let at = bytes.windows(4).position(|w| w == b"acme").unwrap();
        bytes[at] = b'b';
        assert!(verify(&bytes, trust_only_publisher).unwrap_err().contains("signed"));
    }

    #[test]
    fn a_changed_entry_hash_fails() {
        let (_, mut bytes) = signed(b"{}");
        let hash = *blake3::hash(b"{}").as_bytes();
        let at = bytes.windows(32).position(|w| w == hash).unwrap();
        bytes[at + 5] ^= 1;
        assert!(verify(&bytes, trust_only_publisher).is_err());
    }

    #[test]
    fn a_signature_for_another_domain_fails() {
        let (m, _) = signed(b"{}");
        // a ticket's domain (auth.rs TICKET_DOMAIN), and no domain at all
        assert!(verify(&sign_with_prefix(&m, b"vox ticket\0"), trust_only_publisher).is_err());
        assert!(verify(&sign_with_prefix(&m, b""), trust_only_publisher).is_err());
    }

    #[test]
    fn an_untrusted_key_is_refused_before_the_signature_is_read() {
        let (_, bytes) = signed(b"{}");
        // a zeroed signature would fail if it were ever checked; the trust error shows it was not
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - SIG_BYTES..].fill(0);
        let asked = Cell::new(false);
        let err = verify(&bad, |_| {
            asked.set(true);
            false
        })
        .unwrap_err();
        assert!(asked.get());
        assert!(err.contains("not trusted"), "{err}");
    }

    #[test]
    fn a_file_over_the_cap_is_refused_before_anything_else() {
        let big = vec![0u8; MAX_BODY_BYTES + SIG_BYTES + 1];
        assert!(verify(&big, |_| false).unwrap_err().contains("bytes"));
    }

    #[test]
    fn upper_case_hex_is_refused() {
        let key = [0xab; 32];
        assert_eq!(key_from_hex(&key_hex(&key)).unwrap(), key);
        assert!(key_from_hex(&key_hex(&key).to_uppercase()).is_err());
        let id = PackId([0xab; 32]).to_hex();
        assert_eq!(PackId::from_hex(&id).unwrap(), PackId([0xab; 32]));
        assert!(PackId::from_hex(&id.to_uppercase()).is_err());
        assert!(PackId::from_hex(&id[..63]).is_err());
    }

    #[test]
    fn a_changed_file_fails_check_file_and_the_streamed_check() {
        let data = b"castle data".to_vec();
        let e = entry("data/castle.json", &data);
        assert!(check_file(&e, &data).is_ok());
        let mut bad = data.clone();
        bad[0] ^= 1;
        assert!(check_file(&e, &bad).unwrap_err().contains("hash"));
        assert!(check_file(&e, &data[..5]).unwrap_err().contains("bytes"));

        let streamed = |bytes: &[u8]| -> Result<(), String> {
            let mut check = FileCheck::new(&e);
            for piece in bytes.chunks(3) {
                check.update(piece)?;
            }
            check.finish()
        };
        assert!(streamed(&data).is_ok());
        assert!(streamed(&bad).is_err());
        assert!(streamed(&data[..5]).is_err());
        let mut long = data.clone();
        long.push(0);
        assert!(streamed(&long).unwrap_err().contains("longer"));
    }

    #[test]
    fn the_id_changes_with_any_byte() {
        let (_, bytes) = signed(b"{}");
        let id = pack_id(&bytes);
        for i in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[i] ^= 1;
            assert_ne!(pack_id(&changed), id, "byte {i}");
        }
    }
}

#[cfg(test)]
mod trust {
    use super::*;
    use crate::auth::key_from_seed;

    const DAY: u64 = 24 * 3600;
    const ISSUED: u64 = 1_800_000_000;

    fn official() -> SigningKey {
        key_from_seed([30; 32])
    }

    fn acme() -> SigningKey {
        key_from_seed([31; 32])
    }

    /// A key that is never listed.
    fn other() -> SigningKey {
        key_from_seed([32; 32])
    }

    /// A successor of `acme`.
    fn heir() -> SigningKey {
        key_from_seed([33; 32])
    }

    fn key_of(k: &SigningKey) -> [u8; 32] {
        k.verifying_key().to_bytes()
    }

    fn publisher(k: &SigningKey, prefix: &str) -> Publisher {
        Publisher { name: format!("{prefix} publisher"), key: key_of(k), prefix: prefix.into() }
    }

    fn list(serial: u32, publishers: Vec<Publisher>) -> PublisherList {
        PublisherList { serial, issued: ISSUED, publishers, revoked: vec![], successions: vec![] }
    }

    /// The official key's signed file for `l`; panics if `sign_list` refuses it.
    fn signed(l: &PublisherList) -> Vec<u8> {
        sign_list(l, &official()).unwrap()
    }

    /// The file for `l` with no checks, for the refusals `verify_list` must make itself.
    fn signed_unchecked(l: &PublisherList) -> Vec<u8> {
        let body = encode_list(l);
        let sig = official().sign(&[LIST_DOMAIN, &body].concat());
        [body, sig.to_bytes().to_vec()].concat()
    }

    /// A list that is verified and then held by a `Trust`.
    fn trust_with(l: &PublisherList) -> Trust {
        let got = verify_list(&signed(l), &key_of(&official())).unwrap();
        Trust { official: key_of(&official()), list: Some(got) }
    }

    #[test]
    fn an_approved_key_is_trusted() {
        let t = trust_with(&list(1, vec![publisher(&acme(), "acme")]));
        assert!(t.trusts(&key_of(&acme())));
        assert!(t.trusts(&key_of(&official())));
    }

    #[test]
    fn an_unlisted_key_is_not_trusted() {
        let t = trust_with(&list(1, vec![publisher(&acme(), "acme")]));
        assert!(!t.trusts(&key_of(&other())));
    }

    #[test]
    fn a_revoked_key_is_not_trusted_even_if_listed() {
        let mut l = list(1, vec![publisher(&acme(), "acme")]);
        l.revoked.push(key_of(&acme()));
        let t = trust_with(&l);
        assert!(!t.trusts(&key_of(&acme())));
    }

    #[test]
    fn the_official_key_works_with_no_list() {
        let t = Trust { official: key_of(&official()), list: None };
        assert!(t.trusts(&key_of(&official())));
        assert!(!t.trusts(&key_of(&acme())));
        assert!(t.name_ok(&key_of(&official()), "vox-textures"));
    }

    #[test]
    fn a_succession_lets_the_new_key_stand_for_the_old() {
        // the old key is no longer listed; its successor holds the prefix
        let mut l = list(1, vec![publisher(&heir(), "acme")]);
        l.successions.push(succession(&acme(), &key_of(&heir())));
        let t = trust_with(&l);
        assert!(t.speaks_for(&key_of(&acme()), &key_of(&heir())));
        assert!(t.trusts(&key_of(&heir())));
        assert!(!t.trusts(&key_of(&acme())));
        assert!(t.name_ok(&key_of(&acme()), "acme-castle"));
        assert!(!t.speaks_for(&key_of(&acme()), &key_of(&other())));
    }

    #[test]
    fn a_succession_to_an_unapproved_key_is_refused() {
        let mut l = list(1, vec![]);
        l.successions.push(succession(&acme(), &key_of(&heir())));
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).unwrap_err().contains("approved"));
        // and a trust that holds it anyway does not stand for it
        let t = Trust { official: key_of(&official()), list: Some(l) };
        assert!(!t.speaks_for(&key_of(&acme()), &key_of(&heir())));
    }

    #[test]
    fn a_succession_to_a_revoked_key_does_not_stand() {
        let mut l = list(1, vec![publisher(&heir(), "acme")]);
        l.successions.push(succession(&acme(), &key_of(&heir())));
        l.revoked.push(key_of(&heir()));
        let t = trust_with(&l);
        assert!(!t.speaks_for(&key_of(&acme()), &key_of(&heir())));
        assert!(!t.trusts(&key_of(&heir())));
    }

    #[test]
    fn a_forged_succession_is_refused() {
        // signed by another key, but claiming to be the old key's
        let forged = succession(&other(), &key_of(&heir()));
        let mut l = list(1, vec![publisher(&heir(), "acme")]);
        l.successions.push(Succession { old: key_of(&acme()), new: key_of(&heir()), signature: forged.signature.clone() });
        // built without sign_list's checks: this is the forgery verify_list itself must refuse
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).unwrap_err().contains("old key"));
        let t = Trust { official: key_of(&official()), list: Some(l) };
        assert!(!t.speaks_for(&key_of(&acme()), &key_of(&heir())));
    }

    #[test]
    fn a_list_with_a_lower_serial_is_refused() {
        let mut t = Trust { official: key_of(&official()), list: None };
        t.accept_newer(list(2, vec![publisher(&acme(), "acme")])).unwrap();
        assert!(t.accept_newer(list(1, vec![])).unwrap_err().contains("serial"));
        assert!(t.trusts(&key_of(&acme())), "the held list is kept");
        t.accept_newer(list(3, vec![])).unwrap();
        assert!(!t.trusts(&key_of(&acme())));
    }

    #[test]
    fn an_equal_serial_with_an_earlier_issue_is_refused() {
        let mut t = Trust { official: key_of(&official()), list: None };
        t.accept_newer(list(2, vec![publisher(&acme(), "acme")])).unwrap();
        let mut earlier = list(2, vec![]);
        earlier.issued = ISSUED - 1;
        assert!(t.accept_newer(earlier).unwrap_err().contains("issued"));
        assert!(t.trusts(&key_of(&acme())), "the held list is kept");
        // the same serial and date is a re-issue, and is taken
        t.accept_newer(list(2, vec![])).unwrap();
        assert!(!t.trusts(&key_of(&acme())));
    }

    #[test]
    fn the_official_key_is_not_a_publisher_and_cannot_be_revoked_or_replaced() {
        let l = list(1, vec![publisher(&official(), "acme")]);
        assert!(sign_list(&l, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).unwrap_err().contains("listed as a publisher"));

        let mut revoke = list(1, vec![publisher(&acme(), "acme")]);
        revoke.revoked.push(key_of(&official()));
        assert!(sign_list(&revoke, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&revoke), &key_of(&official())).unwrap_err().contains("cannot be revoked"));

        let mut replace = list(1, vec![publisher(&heir(), "acme")]);
        replace.successions.push(succession(&official(), &key_of(&heir())));
        assert!(sign_list(&replace, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&replace), &key_of(&official())).unwrap_err().contains("replace the official key"));
    }

    #[test]
    fn a_key_listed_twice_is_refused() {
        let l = list(1, vec![publisher(&acme(), "acme"), publisher(&acme(), "other")]);
        assert!(sign_list(&l, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).unwrap_err().contains("twice"));
    }

    #[test]
    fn a_prefix_that_starts_or_ends_with_a_dash_is_refused() {
        for prefix in ["-x", "acme-"] {
            let l = list(1, vec![publisher(&acme(), prefix)]);
            assert!(sign_list(&l, &official()).is_err(), "{prefix} was accepted");
            assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).is_err());
        }
    }

    #[test]
    fn two_successions_for_one_old_key_are_refused() {
        let mut l = list(1, vec![publisher(&heir(), "acme"), publisher(&other(), "other")]);
        l.successions.push(succession(&acme(), &key_of(&heir())));
        l.successions.push(succession(&acme(), &key_of(&other())));
        assert!(sign_list(&l, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).unwrap_err().contains("one succession"));
    }

    #[test]
    fn a_new_key_that_is_also_an_old_key_is_refused() {
        let mut l = list(1, vec![publisher(&heir(), "acme"), publisher(&other(), "other")]);
        l.successions.push(succession(&acme(), &key_of(&heir())));
        l.successions.push(succession(&heir(), &key_of(&other())));
        assert!(sign_list(&l, &official()).is_err());
        assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).is_err());
    }

    #[test]
    fn clashing_prefixes_are_refused() {
        for (a, b) in [("acme", "acme-castle"), ("acme-castle", "acme"), ("acme", "acme")] {
            let l = list(1, vec![publisher(&acme(), a), publisher(&other(), b)]);
            assert!(sign_list(&l, &official()).is_err(), "{a} and {b} were accepted");
            assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).is_err());
        }
        // a prefix that only shares letters is not a clash
        let ok = list(1, vec![publisher(&acme(), "acme"), publisher(&other(), "acmecastle")]);
        assert!(sign_list(&ok, &official()).is_ok());
    }

    #[test]
    fn a_name_outside_its_publishers_prefix_is_refused() {
        let t = trust_with(&list(1, vec![publisher(&acme(), "acme")]));
        assert!(t.name_ok(&key_of(&acme()), "acme"));
        assert!(t.name_ok(&key_of(&acme()), "acme-castle"));
        assert!(!t.name_ok(&key_of(&acme()), "acmecastle"));
        assert!(!t.name_ok(&key_of(&acme()), "other-castle"));
        assert!(!t.name_ok(&key_of(&acme()), "Acme-castle"));
        assert!(!t.name_ok(&key_of(&other()), "acme-castle"), "an unlisted key names nothing");
    }

    #[test]
    fn vox_textures_is_official_only() {
        let t = trust_with(&list(1, vec![publisher(&acme(), "acme")]));
        assert!(t.name_ok(&key_of(&official()), "vox-textures"));
        assert!(t.name_ok(&key_of(&official()), "vox"));
        assert!(!t.name_ok(&key_of(&acme()), "vox-textures"));
        // no publisher may be given it
        assert!(sign_list(&list(1, vec![publisher(&acme(), "vox-textures")]), &official()).is_err());
    }

    #[test]
    fn a_listed_prefix_of_vox_is_refused() {
        for prefix in ["vox", "vox-x"] {
            let l = list(1, vec![publisher(&acme(), prefix)]);
            assert!(sign_list(&l, &official()).is_err(), "{prefix} was accepted");
            assert!(verify_list(&signed_unchecked(&l), &key_of(&official())).is_err());
        }
        assert!(sign_list(&list(1, vec![publisher(&acme(), "voxel")]), &official()).is_ok());
    }

    #[test]
    fn an_old_list_is_not_fresh() {
        let t = trust_with(&list(1, vec![publisher(&acme(), "acme")]));
        assert!(t.fresh(ISSUED, 30 * DAY));
        assert!(t.fresh(ISSUED + 30 * DAY, 30 * DAY));
        assert!(!t.fresh(ISSUED + 31 * DAY, 30 * DAY));
        let none = Trust { official: key_of(&official()), list: None };
        assert!(!none.fresh(ISSUED, 30 * DAY));
    }

    #[test]
    fn a_list_file_is_checked_by_its_signature_and_form() {
        let l = list(1, vec![publisher(&acme(), "acme")]);
        let bytes = signed(&l);
        assert_eq!(verify_list(&bytes, &key_of(&official())).unwrap(), l);
        // another key's signature
        let body = encode_list(&l);
        let by_other = [body.clone(), other().sign(&[LIST_DOMAIN, &body].concat()).to_bytes().to_vec()].concat();
        assert!(verify_list(&by_other, &key_of(&official())).is_err());
        // trailing bytes after the body
        let mut trailing = body.clone();
        trailing.push(0);
        assert!(decode_list(&trailing, &key_of(&official())).unwrap_err().contains("after"));
        // the serial 1 written in two bytes: postcard reads it, encode_list would not write it
        let padded = [vec![0x81, 0x00], body[1..].to_vec()].concat();
        assert!(decode_list(&padded, &key_of(&official())).is_err());
        // over the size cap
        assert!(verify_list(&vec![0u8; MAX_LIST_BYTES + 1], &key_of(&official())).is_err());
    }

    #[test]
    fn a_signature_from_the_other_domain_is_refused() {
        let (a, h) = (key_of(&acme()), key_of(&heir()));
        // a list signed over the succession domain
        let l = list(1, vec![publisher(&acme(), "acme")]);
        let body = encode_list(&l);
        let wrong_list = [body.clone(), official().sign(&[SUCCESSION_DOMAIN, &body].concat()).to_bytes().to_vec()].concat();
        assert!(verify_list(&wrong_list, &key_of(&official())).is_err());
        // a succession signed over the list domain
        let mut s = list(1, vec![publisher(&acme(), "acme"), publisher(&heir(), "heir")]);
        let sig = acme().sign(&[LIST_DOMAIN, &a, &h].concat());
        s.successions.push(Succession { old: a, new: h, signature: sig.to_bytes().to_vec() });
        assert!(verify_list(&signed_unchecked(&s), &key_of(&official())).unwrap_err().contains("old key"));
    }
}

#[cfg(test)]
mod refs {
    use super::*;
    use crate::auth::key_from_seed;

    const ISSUED: u64 = 1_800_000_000;

    fn official() -> SigningKey {
        key_from_seed([30; 32])
    }

    fn acme() -> SigningKey {
        key_from_seed([31; 32])
    }

    fn key_of(k: &SigningKey) -> [u8; 32] {
        k.verifying_key().to_bytes()
    }

    /// A trust that holds a verified list approving `acme` (prefix `acme`).
    fn trust_with_acme() -> Trust {
        let l = PublisherList {
            serial: 1,
            issued: ISSUED,
            publishers: vec![Publisher { name: "acme".into(), key: key_of(&acme()), prefix: "acme".into() }],
            revoked: vec![],
            successions: vec![],
        };
        let bytes = sign_list(&l, &official()).unwrap();
        Trust { official: key_of(&official()), list: Some(verify_list(&bytes, &key_of(&official())).unwrap()) }
    }

    fn manifest(name: &str, version: u32, publisher: &SigningKey, depends: Vec<Depend>) -> Manifest {
        Manifest {
            format: FORMAT,
            name: name.into(),
            version,
            publisher: key_of(publisher),
            depends,
            entries: vec![],
            mirrors: vec![],
        }
    }

    /// The signed file for `m`, verified. Trust is checked separately by `accepts`.
    fn verified(m: &Manifest, k: &SigningKey) -> Verified {
        verify(&sign(m, k), |_| true).unwrap()
    }

    fn reference(name: &str, publisher: &SigningKey, min_version: u32) -> PackRef {
        PackRef { name: name.into(), publisher: key_of(publisher), min_version, pin: None, urls: vec![] }
    }

    fn settings(packs: serde_json::Value) -> String {
        serde_json::json!({ "signed_packs": packs }).to_string()
    }

    fn acme_entry(name: &str) -> serde_json::Value {
        serde_json::json!({ "name": name, "publisher": key_hex(&key_of(&acme())) })
    }

    #[test]
    fn an_older_version_than_the_minimum_is_refused() {
        let v2 = verified(&manifest("acme-castle", 2, &acme(), vec![]), &acme());
        let t = trust_with_acme();
        assert!(accepts(&reference("acme-castle", &acme(), 3), &v2, &t).is_err());
        assert!(accepts(&reference("acme-castle", &acme(), 2), &v2, &t).is_ok());
    }

    #[test]
    fn a_pin_to_another_id_is_refused() {
        let v1 = verified(&manifest("acme-castle", 1, &acme(), vec![]), &acme());
        let v2 = verified(&manifest("acme-castle", 2, &acme(), vec![]), &acme());
        let t = trust_with_acme();
        let mut r = reference("acme-castle", &acme(), 0);
        r.pin = Some(v2.id);
        assert!(accepts(&r, &v1, &t).is_err());
        assert!(accepts(&r, &v2, &t).is_ok());
        // a pin overrides min_version: the pinned file is accepted whatever min_version says
        r.min_version = 9;
        assert!(accepts(&r, &v2, &t).is_ok());
    }

    #[test]
    fn a_missing_dependency_is_refused() {
        let base = verified(&manifest("acme-base", 2, &acme(), vec![]), &acme());
        let dep = Depend { name: "acme-base".into(), publisher: key_of(&acme()), min_version: 2 };
        let castle = verified(&manifest("acme-castle", 1, &acme(), vec![dep]), &acme());
        assert!(check_deps(std::slice::from_ref(&castle)).is_err());
        assert!(check_deps(&[castle.clone(), base.clone()]).is_ok());
        // a dependency present but below its minimum version
        let old_base = verified(&manifest("acme-base", 1, &acme(), vec![]), &acme());
        assert!(check_deps(&[castle, old_base]).is_err());
    }

    #[test]
    fn a_cycle_is_refused() {
        let to_b = Depend { name: "acme-b".into(), publisher: key_of(&acme()), min_version: 0 };
        let to_a = Depend { name: "acme-a".into(), publisher: key_of(&acme()), min_version: 0 };
        let a = verified(&manifest("acme-a", 1, &acme(), vec![to_b]), &acme());
        let b = verified(&manifest("acme-b", 1, &acme(), vec![to_a]), &acme());
        assert!(check_deps(&[a, b]).is_err());
    }

    #[test]
    fn a_chain_deeper_than_the_cap_is_refused() {
        // chain-1 depends on chain-2, and so on; `n` packs make a chain `n` deep
        let chain = |n: usize| -> Vec<Verified> {
            (1..=n)
                .map(|i| {
                    let deps = if i < n {
                        vec![Depend { name: format!("acme-{}", i + 1), publisher: key_of(&acme()), min_version: 0 }]
                    } else {
                        vec![]
                    };
                    verified(&manifest(&format!("acme-{i}"), 1, &acme(), deps), &acme())
                })
                .collect()
        };
        assert!(check_deps(&chain(MAX_DEPTH)).is_ok());
        assert!(check_deps(&chain(MAX_DEPTH + 1)).is_err());
    }

    #[test]
    fn too_many_packs_five_urls_and_an_http_url_are_refused() {
        let many: Vec<serde_json::Value> = (0..MAX_WORLD_PACKS).map(|i| acme_entry(&format!("acme-{i}"))).collect();
        // 16 listed plus vox added makes 17
        assert!(refs_from_settings(&settings(many.clone().into()), &key_of(&official())).is_err());
        let mut sixteen = many;
        sixteen.truncate(MAX_WORLD_PACKS - 1);
        assert!(refs_from_settings(&settings(sixteen.into()), &key_of(&official())).is_ok());

        let five = serde_json::json!({
            "name": "acme-castle",
            "publisher": key_hex(&key_of(&acme())),
            "urls": ["https://a.example", "https://b.example", "https://c.example", "https://d.example", "https://e.example"]
        });
        assert!(refs_from_settings(&settings(vec![five].into()), &key_of(&official())).is_err());

        let http = serde_json::json!({
            "name": "acme-castle",
            "publisher": key_hex(&key_of(&acme())),
            "urls": ["http://127.0.0.1:8000/packs"]
        });
        assert!(refs_from_settings(&settings(vec![http].into()), &key_of(&official())).is_err());

        let long = format!("https://{}", "a".repeat(MAX_REF_URL_BYTES));
        let long_entry = serde_json::json!({
            "name": "acme-castle",
            "publisher": key_hex(&key_of(&acme())),
            "urls": [long]
        });
        assert!(refs_from_settings(&settings(vec![long_entry].into()), &key_of(&official())).is_err());
    }

    #[test]
    fn a_world_with_no_packs_key_gets_the_two_official_packs() {
        let refs = refs_from_settings("{\"name\": \"void\"}", &key_of(&official())).unwrap();
        let names: Vec<&str> = refs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["vox", "vox-textures"]);
        for r in &refs {
            assert_eq!(r.publisher, key_of(&official()));
            assert_eq!(r.min_version, 0);
            assert_eq!(r.pin, None);
            assert!(r.urls.is_empty());
        }
    }

    #[test]
    fn vox_is_loaded_when_a_list_leaves_it_out() {
        let refs = refs_from_settings(&settings(vec![acme_entry("acme-castle")].into()), &key_of(&official())).unwrap();
        let vox: Vec<&PackRef> = refs.iter().filter(|r| r.name == "vox").collect();
        assert_eq!(vox.len(), 1);
        assert_eq!(vox[0].publisher, key_of(&official()));
        assert!(refs.iter().any(|r| r.name == "acme-castle"));

        // a listed vox is kept once, with the version the list gives
        let with_vox = serde_json::json!({
            "name": "vox",
            "publisher": key_hex(&key_of(&official())),
            "min_version": 3
        });
        let refs = refs_from_settings(&settings(vec![with_vox].into()), &key_of(&official())).unwrap();
        assert_eq!(refs.iter().filter(|r| r.name == "vox").count(), 1);
        assert_eq!(refs[0].min_version, 3);
    }

    #[test]
    fn an_upper_case_key_is_refused() {
        let upper = serde_json::json!({
            "name": "acme-castle",
            "publisher": key_hex(&key_of(&acme())).to_uppercase()
        });
        assert!(refs_from_settings(&settings(vec![upper].into()), &key_of(&official())).is_err());
        let upper_pin = serde_json::json!({
            "name": "acme-castle",
            "publisher": key_hex(&key_of(&acme())),
            "pin": "A".repeat(64)
        });
        assert!(refs_from_settings(&settings(vec![upper_pin].into()), &key_of(&official())).is_err());
    }

    fn other() -> SigningKey {
        key_from_seed([32; 32])
    }

    /// A key that succeeds `acme` in the succession tests.
    fn heir() -> SigningKey {
        key_from_seed([33; 32])
    }

    /// A trust that holds `l`, verified against the official key.
    fn trust_of(l: &PublisherList) -> Trust {
        let bytes = sign_list(l, &official()).unwrap();
        Trust { official: key_of(&official()), list: Some(verify_list(&bytes, &key_of(&official())).unwrap()) }
    }

    #[test]
    fn a_pack_from_a_key_the_world_does_not_name_is_refused() {
        let t = trust_with_acme();
        let v = verified(&manifest("acme-castle", 1, &other(), vec![]), &other());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &v, &t).is_err());
        let ok = verified(&manifest("acme-castle", 1, &acme(), vec![]), &acme());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &ok, &t).is_ok());
    }

    #[test]
    fn a_pack_with_another_name_is_refused() {
        let t = trust_with_acme();
        let v = verified(&manifest("acme-castle", 1, &acme(), vec![]), &acme());
        assert!(accepts(&reference("acme-tower", &acme(), 0), &v, &t).is_err());
    }

    #[test]
    fn a_name_outside_the_publishers_prefix_is_refused() {
        let t = trust_with_acme();
        let v = verified(&manifest("other-castle", 1, &acme(), vec![]), &acme());
        assert!(accepts(&reference("other-castle", &acme(), 0), &v, &t).is_err());
    }

    #[test]
    fn a_revoked_key_is_refused_even_though_the_file_verified() {
        let l = PublisherList {
            serial: 1,
            issued: ISSUED,
            publishers: vec![Publisher { name: "acme".into(), key: key_of(&acme()), prefix: "acme".into() }],
            revoked: vec![key_of(&acme())],
            successions: vec![],
        };
        let t = trust_of(&l);
        let v = verified(&manifest("acme-castle", 1, &acme(), vec![]), &acme());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &v, &t).is_err());
    }

    #[test]
    fn a_successor_stands_for_the_old_key_and_the_old_key_is_no_longer_trusted() {
        // acme is not listed; heir holds the prefix and succeeds acme
        let mut l = PublisherList {
            serial: 1,
            issued: ISSUED,
            publishers: vec![Publisher { name: "heir".into(), key: key_of(&heir()), prefix: "acme".into() }],
            revoked: vec![],
            successions: vec![],
        };
        l.successions.push(succession(&acme(), &key_of(&heir())));
        let t = trust_of(&l);
        let by_heir = verified(&manifest("acme-castle", 1, &heir(), vec![]), &heir());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &by_heir, &t).is_ok());
        let by_acme = verified(&manifest("acme-castle", 1, &acme(), vec![]), &acme());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &by_acme, &t).is_err());
    }

    #[test]
    fn a_successor_cannot_move_a_name_into_its_own_prefix() {
        // acme stays listed with prefix acme; heir succeeds it with prefix heir. A reference naming
        // acme checks the name against acme's prefix, so heir-castle is refused.
        let l = PublisherList {
            serial: 1,
            issued: ISSUED,
            publishers: vec![
                Publisher { name: "acme".into(), key: key_of(&acme()), prefix: "acme".into() },
                Publisher { name: "heir".into(), key: key_of(&heir()), prefix: "heir".into() },
            ],
            revoked: vec![],
            successions: vec![succession(&acme(), &key_of(&heir()))],
        };
        let t = trust_of(&l);
        let heir_castle = verified(&manifest("heir-castle", 1, &heir(), vec![]), &heir());
        assert!(accepts(&reference("heir-castle", &acme(), 0), &heir_castle, &t).is_err());
        let acme_castle = verified(&manifest("acme-castle", 1, &heir(), vec![]), &heir());
        assert!(accepts(&reference("acme-castle", &acme(), 0), &acme_castle, &t).is_ok());
    }

    #[test]
    fn a_url_is_https_to_a_plain_host_with_an_optional_port() {
        for url in [
            "https://mirror.test/packs",
            "https://mirror.example:8443/packs",
            "https://packs-1.vox.fail",
            "https://mirror.example?x@y",
        ] {
            assert!(check_ref_url(url).is_ok(), "{url} was refused");
        }
        for url in [
            "https://",
            "https:///packs",
            "https://:8443/packs",
            "https://user:pw@host.example/packs",
            "https://vox.fail@evil.example/",
            "https://evil\\@vox.fail",
            "https://evil.example\\packs",
            "https://host.example:/packs",
            "https://host.example:port/packs",
            "https://host.example:8443:1/",
            "https://Mirror.example/packs",
            "http://mirror.example/packs",
        ] {
            assert!(check_ref_url(url).is_err(), "{url} was accepted");
        }
    }

    #[test]
    fn a_manifest_below_the_high_water_mark_is_refused_even_when_pinned() {
        let v2 = verified(&manifest("acme-castle", 2, &acme(), vec![]), &acme());
        let v3 = verified(&manifest("acme-castle", 3, &acme(), vec![]), &acme());
        let t = trust_with_acme();
        let mut hw = HighWater::default();
        hw.note(&v3);
        assert!(hw.check(&v2).is_err());
        assert!(hw.check(&v3).is_ok());
        // pinned to the old file: the reference accepts it, the mark still refuses it
        let mut r = reference("acme-castle", &acme(), 0);
        r.pin = Some(v2.id);
        assert!(accepts(&r, &v2, &t).is_ok());
        assert!(hw.check(&v2).is_err());
        // the mark only goes up
        hw.note(&v2);
        assert!(hw.check(&v2).is_err());
    }

    #[test]
    fn the_high_water_mark_survives_a_write_and_read_back() {
        let v3 = verified(&manifest("acme-castle", 3, &acme(), vec![]), &acme());
        let v2 = verified(&manifest("acme-castle", 2, &acme(), vec![]), &acme());
        let mut hw = HighWater::default();
        hw.note(&v3);
        let text = hw.to_text();
        let back = HighWater::from_text(&text).unwrap();
        assert_eq!(back, hw);
        assert!(back.check(&v2).is_err());
        assert!(back.check(&v3).is_ok());
        // damaged or hand-edited text is refused
        assert!(HighWater::from_text("not a mark\n").is_err());
        assert!(HighWater::from_text(&text.replace(" 3\n", " 03\n")).is_err());
        assert!(HighWater::from_text(&format!("{text}{text}")).is_err());
    }
}

#[cfg(test)]
mod official {
    use super::*;

    /// The built-in key is 64 lower-case hex digits and a valid Ed25519 point, so the parse in
    /// [`official_key`] cannot fail and a signature check against it is not refused for its bytes.
    #[test]
    fn official() {
        let key = official_key();
        assert_eq!(key_hex(&key), OFFICIAL_KEY_HEX);
        assert!(VerifyingKey::from_bytes(&key).is_ok(), "the built-in key is not an Ed25519 point");
    }
}
