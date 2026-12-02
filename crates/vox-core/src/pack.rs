//! Resource packs: the manifest that lists a pack's files, and the one byte form it is signed in.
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
//! docs/design/resource-packs.md, sections 2 and 3.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// The manifest's layout version (its first field). A changed layout is version 2 and a new
/// signing domain, so an old reader refuses it rather than misreading it.
pub const FORMAT: u8 = 1;

// The caps below are the proposals of resource-packs.md section 3 ("all proposed"); this step
// fixes them in code, and the document follows the code.

/// The most bytes a manifest body may take. The signed file adds 64 signature bytes after it;
/// the signing step checks the whole file against this plus 64.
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

/// A pack name: 1 to [`MAX_NAME_BYTES`] of lowercase letters, digits and `-`.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err("a pack name is 1 to 32 characters of a-z, 0-9 and -".into()) }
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
        bad[kind_at] = 11; // one past Kind::Data, the last kind
        assert!(decode(&bad).is_err());
        assert!(decode(&bytes).is_ok());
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
