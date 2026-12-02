//! Choosing the pack entries this client uses (from a pack's manifest, only the files a device at
//! this texture size and GPU format draws, and only the kinds the client has a decoder for), and
//! fetching them: a state machine per pack that asks a [`Fetcher`] for the signed manifest and
//! then for each wanted file, checks what comes back, keeps it in a [`Cache`] and hands it to
//! [`crate::files`] (docs/design/resource-packs.md, sections 4 and 9).
//!
//! The state machine does no I/O of its own and never blocks: the network is behind [`Fetcher`]
//! and the disk behind [`Cache`], and the caller drives it by calling [`PackFetch::poll`].

use vox_core::pack::{
    Entry, HighWater, Kind, Manifest, PackId, PackRef, PackUse, Trust, Verified, accepts, check_file, check_uses,
    key_from_hex, key_hex, verify, MAX_BODY_BYTES,
};

use crate::files;
use crate::materials::{PackFormat, effective_px};

/// The kinds this client reads from a pack. `shapes`, `reactions` and `materials` are not built
/// yet (resource-packs.md, section 2), so no decoder for them exists and no entry of those kinds
/// is fetched.
pub const USED_KINDS: [Kind; 8] = [
    Kind::Blocks,
    Kind::Texture,
    Kind::Prop,
    Kind::Model,
    Kind::Sound,
    Kind::Font,
    Kind::Image,
    Kind::Data,
];

/// The entries of `m` this client uses for `kind`.
///
/// For [`Kind::Texture`] only the entries at `px` whose tag is `ktx2-<format>` (`format` is the
/// bare name, such as `bc`) are kept; without both, none are. Other kinds return every entry of
/// that kind, `px` and `format` ignored. A kind the client does not use gives none.
pub fn select<'a>(m: &'a Manifest, kind: Kind, px: Option<u32>, format: Option<&str>) -> Vec<&'a Entry> {
    if !USED_KINDS.contains(&kind) {
        return Vec::new();
    }
    m.entries
        .iter()
        .filter(|e| e.kind == kind)
        .filter(|e| match kind {
            Kind::Texture => match (px, format) {
                // the tag is `ktx2-` and the format name; strip_prefix avoids building a string per entry
                (Some(px), Some(f)) => e.px as u32 == px && e.format.strip_prefix("ktx2-") == Some(f),
                _ => false,
            },
            _ => true,
        })
        .collect()
}

/// The texture entries for a device that draws at `px` in `fmt`. The size is the one the device
/// actually draws ([`effective_px`]: raw is capped), so a request for 1024 raw gets the 256 raw set.
pub fn texture_entries(m: &Manifest, px: u32, fmt: PackFormat) -> Vec<&Entry> {
    select(m, Kind::Texture, Some(effective_px(px, fmt)), Some(fmt.as_str()))
}

/// The address the official packs are served from, before any other (resource-packs.md, section 4).
/// The server keeps the same string (`bins/vox-server/src/packs.rs`).
pub const OFFICIAL_HOST: &str = "https://vox.fail/packs";

/// The most a signed manifest may take: the body cap and its 64-byte signature, plus one byte so
/// that a longer file reaches [`verify`] and is refused there rather than cut short.
const MANIFEST_READ: u64 = MAX_BODY_BYTES as u64 + 64 + 1;

/// Fetches addresses without blocking. [`Fetcher::request`] starts one and returns at once;
/// [`Fetcher::take`] hands the answer over once it has come in. The browser and native drivers
/// implement it (step R4.5); tests use a fake.
pub trait Fetcher {
    /// Starts a fetch of `url`, reading at most `max_bytes`. The caller checks the length and the
    /// hash of what comes back; the fetcher only stops reading.
    fn request(&mut self, url: &str, max_bytes: u64);
    /// The answer to an earlier `request` of `url`, or `None` while it is still pending.
    fn take(&mut self, url: &str) -> Option<Result<Vec<u8>, String>>;
}

/// Files kept by their BLAKE3 hash. What [`Cache::get`] returns is checked again before use, so a
/// damaged copy is fetched again.
pub trait Cache {
    fn get(&mut self, hash: &[u8; 32]) -> Option<Vec<u8>>;
    fn put(&mut self, hash: &[u8; 32], bytes: &[u8]);
}

/// Where one pack is in its fetch (resource-packs.md, section 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackState {
    /// listed by the world; nothing asked yet
    Needed,
    /// the signed manifest is being fetched (or read from the cache)
    Manifest,
    /// the manifest is accepted; `done` of `total` files are in
    Files { done: usize, total: usize },
    /// every file the device uses is in [`crate::files`]
    Ready,
    /// it cannot be had, and why; a new fetch tries again
    Missing(String),
}

/// What one [`PackFetch::poll`] found. The caller stops polling once `done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub ready: usize,
    pub missing: usize,
    /// every pack is ready or missing
    pub done: bool,
}

/// One pack of the world's list, with its state and what the current step is doing.
struct Pack {
    usage: PackUse,
    /// the publisher's key and the pack id, parsed from the list (checked by `check_uses`)
    key: [u8; 32],
    id: PackId,
    state: PackState,
    /// the addresses to try in order, and the index of the one in use
    bases: Vec<String>,
    base: usize,
    /// the files the manifest says the device uses, and the index of the one being fetched
    wanted: Vec<Entry>,
    next: usize,
    /// bytes of the world's budget this pack takes (set when its manifest is accepted)
    need: u64,
}

impl Pack {
    fn new(usage: PackUse) -> Result<Pack, String> {
        Ok(Pack {
            key: key_from_hex(&usage.publisher)?,
            id: PackId::from_hex(&usage.id)?,
            usage,
            state: PackState::Needed,
            bases: Vec::new(),
            base: 0,
            wanted: Vec::new(),
            next: 0,
            need: 0,
        })
    }
}

/// The fetch for one world's packs. Each pack runs its own state machine; [`PackFetch::poll`]
/// drives them. Only one request is outstanding at a time, for the first pack that is not
/// finished, so the fetcher's answers never meet two packs asking for one address.
pub struct PackFetch {
    packs: Vec<Pack>,
    trust: Trust,
    high: HighWater,
    /// the files a manifest says this device uses ([`select`] and [`texture_entries`] pick them)
    wanted: fn(&Manifest) -> Vec<Entry>,
    /// the most bytes the world's packs may take together
    budget: u64,
    inflight: bool,
    /// set when an accepted manifest moved a high-water mark; [`PackFetch::high_water_changed`] reads it
    changed: bool,
}

impl PackFetch {
    /// A fetch for `uses` (the list a `Welcome` carries; checked here by `check_uses`). `high` is
    /// the caller's high-water marks, read from its file; a version below a mark is refused. Read
    /// it back with [`PackFetch::high_water`] to save the marks this fetch moved.
    pub fn new(
        uses: Vec<PackUse>,
        trust: Trust,
        high: HighWater,
        wanted: fn(&Manifest) -> Vec<Entry>,
        budget_bytes: u64,
    ) -> Result<PackFetch, String> {
        Ok(PackFetch { packs: packs_of(uses)?, trust, high, wanted, budget: budget_bytes, inflight: false, changed: false })
    }

    /// A new list (a `Travel` to another world). Ready packs that the new list holds again keep
    /// their state; the files of every other id are forgotten, so a pack not listed any more is
    /// not read from [`crate::files`].
    pub fn set_uses(&mut self, uses: Vec<PackUse>) -> Result<(), String> {
        let fresh = packs_of(uses)?;
        let mut old = std::mem::take(&mut self.packs);
        let mut kept = Vec::with_capacity(fresh.len());
        for f in fresh {
            match old.iter().position(|p| p.id == f.id && p.state == PackState::Ready) {
                Some(j) => kept.push(old.swap_remove(j)),
                None => kept.push(f),
            }
        }
        for p in &old {
            if !kept.iter().any(|q| q.id == p.id) {
                files::forget(&pack_dir(p.id));
            }
        }
        self.packs = kept;
        // the request in hand (if any) was for a pack that may now be gone, so its answer is not
        // waited for. The fetcher may still hold that answer; a driver should drop it too. Every
        // answer is checked before use, so a stale one can only cost a retry.
        self.inflight = false;
        Ok(())
    }

    /// The high-water marks, with the ones this fetch accepted.
    pub fn high_water(&self) -> &HighWater {
        &self.high
    }

    /// Whether an accepted manifest has moved a high-water mark since the last call. Reading it
    /// clears the flag, so a driver writes [`PackFetch::high_water`] to its file only when this is
    /// true (and keeps the marks in memory if that write fails).
    pub fn high_water_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Each pack of the list with its state, in list order.
    pub fn states(&self) -> impl Iterator<Item = (&PackUse, &PackState)> {
        self.packs.iter().map(|p| (&p.usage, &p.state))
    }

    /// Moves the fetch on as far as the fetcher's answers and the cache allow, then says where it
    /// stands. Never blocks: a pack waiting for an answer returns at once, and the next call takes
    /// it up. Call it until [`Progress::done`].
    pub fn poll(&mut self, fetcher: &mut dyn Fetcher, cache: &mut dyn Cache) -> Progress {
        for i in 0..self.packs.len() {
            if matches!(self.packs[i].state, PackState::Ready | PackState::Missing(_)) {
                continue;
            }
            // `drive` returns only when the pack is finished or waiting for an answer
            if self.drive(i, fetcher, cache) {
                break;
            }
        }
        self.progress()
    }

    fn progress(&self) -> Progress {
        let ready = self.packs.iter().filter(|p| p.state == PackState::Ready).count();
        let missing = self.packs.iter().filter(|p| matches!(p.state, PackState::Missing(_))).count();
        Progress { ready, missing, done: ready + missing == self.packs.len() }
    }

    /// Runs pack `i` until it is finished (false) or waiting for an answer (true).
    fn drive(&mut self, i: usize, fetcher: &mut dyn Fetcher, cache: &mut dyn Cache) -> bool {
        loop {
            let waiting = match self.packs[i].state {
                PackState::Needed => {
                    self.begin(i);
                    false
                }
                PackState::Manifest => self.manifest_step(i, fetcher, cache),
                PackState::Files { .. } => self.file_step(i, fetcher, cache),
                PackState::Ready | PackState::Missing(_) => return false,
            };
            if waiting {
                return true;
            }
        }
    }

    /// Starts pack `i`: its manifest is asked for at each address its use lists.
    fn begin(&mut self, i: usize) {
        let official = self.packs[i].key == self.trust.official;
        let p = &mut self.packs[i];
        p.bases = addresses(&p.usage, official, &[]);
        p.base = 0;
        p.state = PackState::Manifest;
    }

    /// One step of a pack fetching its manifest: the cache first (a copy is checked as a fetched
    /// one is), then the next address.
    fn manifest_step(&mut self, i: usize, fetcher: &mut dyn Fetcher, cache: &mut dyn Cache) -> bool {
        let id = self.packs[i].id;
        if !self.inflight && self.packs[i].base == 0 && let Some(bytes) = cache.get(&id.0) {
            match self.check_manifest(i, &bytes) {
                Ok(v) => {
                    self.accept(i, v);
                    return false;
                }
                Err(e) => crate::note!("{}: the cached manifest is damaged ({e}); fetching it again", self.packs[i].usage.name),
            }
        }
        let base = self.packs[i].base;
        let Some(root) = self.packs[i].bases.get(base).cloned() else {
            self.refuse(i, "no address has its signed manifest".into());
            return false;
        };
        let url = format!("{root}/{}", id.to_hex());
        if !self.inflight {
            fetcher.request(&url, MANIFEST_READ);
            self.inflight = true;
            return true;
        }
        match fetcher.take(&url) {
            None => true,
            Some(answer) => {
                self.inflight = false;
                match answer.and_then(|bytes| self.check_manifest(i, &bytes).map(|v| (v, bytes))) {
                    Ok((v, bytes)) => {
                        cache.put(&id.0, &bytes);
                        self.accept(i, v);
                    }
                    Err(e) => {
                        crate::note!("{}: {e} from {root}; trying the next address", self.packs[i].usage.name);
                        self.packs[i].base += 1;
                    }
                }
                false
            }
        }
    }

    /// One step of a pack fetching its files: the next file from the cache (checked again), or the
    /// next address for it.
    fn file_step(&mut self, i: usize, fetcher: &mut dyn Fetcher, cache: &mut dyn Cache) -> bool {
        let p = &self.packs[i];
        let entry = p.wanted[p.next].clone();
        let base = p.base;
        if !self.inflight && base == 0 && let Some(bytes) = cache.get(&entry.hash) {
            match check_file(&entry, &bytes) {
                Ok(()) => {
                    self.file_done(i, bytes);
                    return false;
                }
                Err(e) => crate::note!("a cached copy of {} is damaged ({e}); fetching it again", entry.path),
            }
        }
        let Some(root) = self.packs[i].bases.get(base).cloned() else {
            self.refuse(i, format!("{} is at no address that has it", entry.path));
            return false;
        };
        let url = format!("{root}/{}", key_hex(&entry.hash));
        if !self.inflight {
            // one byte more than the entry's length, so a longer file is seen and refused
            fetcher.request(&url, entry.len.saturating_add(1));
            self.inflight = true;
            return true;
        }
        match fetcher.take(&url) {
            None => true,
            Some(answer) => {
                self.inflight = false;
                match answer.and_then(|bytes| check_file(&entry, &bytes).map(|()| bytes)) {
                    Ok(bytes) => {
                        cache.put(&entry.hash, &bytes);
                        self.file_done(i, bytes);
                    }
                    Err(e) => {
                        crate::note!("{}: {e} from {root}; trying the next address", entry.path);
                        self.packs[i].base += 1;
                    }
                }
                false
            }
        }
    }

    /// Checks a signed file as the pack's manifest: it verifies (trusted key, signature, canonical
    /// body), and it is the file the list's id names. A wrong id is a bad address, not a refusal.
    fn check_manifest(&self, i: usize, bytes: &[u8]) -> Result<Verified, String> {
        let v = verify(bytes, |k| self.trust.trusts(k))?;
        if v.id != self.packs[i].id {
            return Err("the file is not the one its id names".into());
        }
        Ok(v)
    }

    /// Takes a verified manifest for pack `i`: the list's name and publisher (a pin on its id), the
    /// trust rules, the high-water mark, and the world's budget. Then its files are wanted, or it
    /// is ready when none are.
    fn accept(&mut self, i: usize, v: Verified) {
        let p = &self.packs[i];
        let r = PackRef { name: p.usage.name.clone(), publisher: p.key, min_version: 0, pin: Some(p.id), urls: Vec::new() };
        if let Err(e) = accepts(&r, &v, &self.trust).and_then(|()| self.high.check(&v)) {
            return self.refuse(i, e);
        }
        let wanted = (self.wanted)(&v.manifest);
        let need = wanted.iter().fold(0u64, |sum, e| sum.saturating_add(e.len));
        let held = self.packs.iter().fold(0u64, |sum, p| sum.saturating_add(p.need));
        if held.saturating_add(need) > self.budget {
            let left = self.budget.saturating_sub(held);
            return self.refuse(i, format!("its files need {need} bytes; the world's byte budget has {left} left"));
        }
        // the mark moves only now: the manifest has verified and been accepted
        let before = self.high.clone();
        self.high.note(&v);
        self.changed |= self.high != before;
        let official = self.packs[i].key == self.trust.official;
        let bases = addresses(&self.packs[i].usage, official, &v.manifest.mirrors);
        let p = &mut self.packs[i];
        p.bases = bases;
        p.base = 0;
        p.need = need;
        p.next = 0;
        p.wanted = wanted;
        p.state = if p.wanted.is_empty() {
            PackState::Ready
        } else {
            PackState::Files { done: 0, total: p.wanted.len() }
        };
        crate::note!("{} version {}: {} files to get", p.usage.name, v.manifest.version, p.wanted.len());
    }

    /// A verified file of pack `i` (the bytes are checked): it goes into [`crate::files`] under the
    /// pack's id, so two packs of one name never share an entry.
    fn file_done(&mut self, i: usize, bytes: Vec<u8>) {
        let p = &mut self.packs[i];
        let path = format!("{}{}", pack_dir(p.id), p.wanted[p.next].path);
        files::put(&path, bytes);
        p.next += 1;
        p.base = 0;
        p.state = if p.next == p.wanted.len() {
            PackState::Ready
        } else {
            PackState::Files { done: p.next, total: p.wanted.len() }
        };
    }

    /// Pack `i` cannot be had: its state says why, and its share of the budget is released.
    fn refuse(&mut self, i: usize, why: String) {
        let p = &mut self.packs[i];
        crate::note!("pack {} is missing: {why}", p.usage.name);
        p.need = 0;
        p.wanted.clear();
        p.state = PackState::Missing(why);
    }
}

/// The packs of a list, checked (`check_uses`) and in list order.
fn packs_of(uses: Vec<PackUse>) -> Result<Vec<Pack>, String> {
    check_uses(&uses)?;
    uses.into_iter().map(Pack::new).collect()
}

/// The folder a pack's files live in under [`crate::files`]: its id, not its name.
fn pack_dir(id: PackId) -> String {
    format!("packs/{}/", id.to_hex())
}

/// The addresses a pack is asked at, in order (section 4): the official host for a pack the official
/// key signs, then the use's urls, then the manifest's mirrors (none for the manifest itself).
fn addresses(usage: &PackUse, official: bool, mirrors: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if official {
        out.push(OFFICIAL_HOST.into());
    }
    out.extend(usage.urls.iter().cloned());
    out.extend(mirrors.iter().cloned());
    out.into_iter().map(|u| u.trim_end_matches('/').to_string()).collect()
}

#[cfg(test)]
mod select {
    use super::*;

    /// A manifest with the four sizes in four formats (`bc`, `astc`, `etc2`, `raw`), one texture
    /// per size and format, plus one entry of each used and unused kind.
    fn manifest() -> Manifest {
        let mut entries = Vec::new();
        for (px, fmt) in [(128u16, "bc"), (256, "bc"), (512, "bc"), (1024, "bc")]
            .into_iter()
            .chain([(128, "astc"), (256, "astc"), (512, "astc"), (1024, "astc")])
            .chain([(128, "etc2"), (256, "etc2"), (512, "etc2"), (1024, "etc2")])
            .chain([(128, "raw"), (256, "raw"), (512, "raw"), (1024, "raw")])
        {
            entries.push(entry(&format!("textures/colour.{px}.{fmt}.ktx2"), Kind::Texture, &format!("ktx2-{fmt}"), px));
        }
        entries.push(entry("data/blocks.json", Kind::Blocks, "json", 0));
        entries.push(entry("shapes/cube.json", Kind::Shapes, "json", 0));
        entries.push(entry("reactions/fire.json", Kind::Reactions, "json", 0));
        entries.push(entry("materials/index.json", Kind::Materials, "json", 0));
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Manifest {
            format: vox_core::pack::FORMAT,
            name: "vox-textures".into(),
            version: 1,
            publisher: [7; 32],
            depends: Vec::new(),
            entries,
            mirrors: Vec::new(),
        }
    }

    fn entry(path: &str, kind: Kind, format: &str, px: u16) -> Entry {
        Entry { path: path.into(), kind, format: format.into(), px, len: 1, hash: [0; 32] }
    }

    #[test]
    fn asking_for_256_bc_gives_only_that() {
        let m = manifest();
        let got = select(&m, Kind::Texture, Some(256), Some("bc"));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "textures/colour.256.bc.ktx2");
        // the same through the device's size and format
        let via = texture_entries(&m, 256, PackFormat::Bc);
        assert_eq!(via.len(), 1);
        assert_eq!(via[0].path, "textures/colour.256.bc.ktx2");
    }

    #[test]
    fn texture_needs_both_px_and_format() {
        let m = manifest();
        assert!(select(&m, Kind::Texture, None, Some("bc")).is_empty());
        assert!(select(&m, Kind::Texture, Some(256), None).is_empty());
        assert!(select(&m, Kind::Texture, Some(300), Some("bc")).is_empty());
        assert_eq!(select(&m, Kind::Texture, Some(256), Some("astc")).len(), 1);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn raw_is_capped_on_native() {
        // raw is drawn at most at 256 on native (materials::effective_px), so 1024 raw gives the 256 set
        let m = manifest();
        let got = texture_entries(&m, 1024, PackFormat::Raw);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "textures/colour.256.raw.ktx2");
    }

    #[test]
    fn kind_the_client_has_no_use_for_gives_none() {
        let m = manifest();
        assert!(select(&m, Kind::Shapes, None, None).is_empty());
        assert!(select(&m, Kind::Reactions, None, None).is_empty());
        assert!(select(&m, Kind::Materials, None, None).is_empty());
    }

    #[test]
    fn used_kinds_return_all_their_entries() {
        let m = manifest();
        let got = select(&m, Kind::Blocks, None, None);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "data/blocks.json");
    }
}

#[cfg(test)]
mod state {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;

    use vox_core::auth::key_from_seed;
    use vox_core::pack::{FORMAT, Publisher, PublisherList, pack_id, sign};

    const A: &str = "https://a.example/packs";
    const B: &str = "https://b.example/packs";

    /// Answers from a table of addresses. `late` takes are pending first. `asked` is every
    /// request, with its byte limit.
    #[derive(Clone, Default)]
    struct Fake {
        host: HashMap<String, Vec<u8>>,
        asked: Vec<(String, u64)>,
        answers: HashMap<String, Result<Vec<u8>, String>>,
        late: u32,
    }

    impl Fake {
        fn serve(&mut self, url: String, bytes: Vec<u8>) {
            self.host.insert(url, bytes);
        }

        /// The byte limit of the request for `url`, if it was asked.
        fn was_asked(&self, url: &str) -> Option<u64> {
            self.asked.iter().find(|(u, _)| u == url).map(|(_, max)| *max)
        }
    }

    impl Fetcher for Fake {
        fn request(&mut self, url: &str, max_bytes: u64) {
            self.asked.push((url.to_string(), max_bytes));
            let answer = match self.host.get(url) {
                Some(b) => Ok(b[..(b.len() as u64).min(max_bytes) as usize].to_vec()),
                None => Err(format!("nothing at {url}")),
            };
            self.answers.insert(url.to_string(), answer);
        }

        fn take(&mut self, url: &str) -> Option<Result<Vec<u8>, String>> {
            if self.late > 0 {
                self.late -= 1;
                return None;
            }
            self.answers.remove(url)
        }
    }

    #[derive(Default)]
    struct Mem(HashMap<[u8; 32], Vec<u8>>);

    impl Cache for Mem {
        fn get(&mut self, hash: &[u8; 32]) -> Option<Vec<u8>> {
            self.0.get(hash).cloned()
        }

        fn put(&mut self, hash: &[u8; 32], bytes: &[u8]) {
            self.0.insert(*hash, bytes.to_vec());
        }
    }

    /// The publisher with seed `seed` is approved for `vox-*` names; the official key is another.
    fn trust_for(seed: u8) -> Trust {
        let key = key_from_seed([seed; 32]).verifying_key().to_bytes();
        Trust {
            official: key_from_seed([200; 32]).verifying_key().to_bytes(),
            list: Some(PublisherList {
                serial: 1,
                issued: 0,
                publishers: vec![Publisher { name: "test".into(), key, prefix: "vox".into() }],
                revoked: Vec::new(),
                successions: Vec::new(),
            }),
        }
    }

    struct Published {
        signed: Vec<u8>,
        id: PackId,
        usage: PackUse,
    }

    /// A pack `vox-textures` at `version`, published by seed `seed`, holding `files`, and listed at
    /// two addresses (A, then B).
    fn publish(seed: u8, version: u32, files: &[(&str, &[u8])]) -> Published {
        let key = key_from_seed([seed; 32]);
        let publisher = key.verifying_key().to_bytes();
        let mut entries: Vec<Entry> = files
            .iter()
            .map(|(path, bytes)| Entry {
                path: path.to_string(),
                kind: Kind::Data,
                format: "json".into(),
                px: 0,
                len: bytes.len() as u64,
                hash: *blake3::hash(bytes).as_bytes(),
            })
            .collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let m = Manifest {
            format: FORMAT,
            name: "vox-textures".into(),
            version,
            publisher,
            depends: Vec::new(),
            entries,
            mirrors: Vec::new(),
        };
        let signed = sign(&m, &key);
        let id = pack_id(&signed);
        let usage = PackUse {
            name: "vox-textures".into(),
            publisher: key_hex(&publisher),
            version,
            id: id.to_hex(),
            urls: vec![A.into(), B.into()],
        };
        Published { signed, id, usage }
    }

    fn file_url(base: &str, bytes: &[u8]) -> String {
        format!("{base}/{}", key_hex(blake3::hash(bytes).as_bytes()))
    }

    /// Serves the signed manifest and `files` at `base`.
    fn serve(fake: &mut Fake, base: &str, p: &Published, files: &[(&str, &[u8])]) {
        fake.serve(format!("{base}/{}", p.id.to_hex()), p.signed.clone());
        for (_, bytes) in files {
            fake.serve(file_url(base, bytes), bytes.to_vec());
        }
    }

    fn all(m: &Manifest) -> Vec<Entry> {
        m.entries.clone()
    }

    fn start(uses: Vec<PackUse>, seed: u8, high: HighWater, budget: u64) -> PackFetch {
        PackFetch::new(uses, trust_for(seed), high, all, budget).unwrap()
    }

    /// Polls until the fetch is done, as the frame loop would.
    fn run(f: &mut PackFetch, fake: &mut Fake, cache: &mut Mem) -> Progress {
        for _ in 0..64 {
            let p = f.poll(&mut *fake, &mut *cache);
            if p.done {
                return p;
            }
        }
        panic!("the fetch did not finish");
    }

    /// A file of pack `p` as `files::read` gives it back.
    fn read_back(p: &Published, path: &str) -> Option<Vec<u8>> {
        files::read(Path::new(&format!("packs/{}/{path}", p.id.to_hex())))
    }

    #[test]
    fn a_bad_hash_is_dropped_and_the_next_base_tried() {
        let good: &[u8] = b"{\"a\":1}";
        let bad: &[u8] = b"{\"a\":2}";
        let files = [("data/one.json", good)];
        let p = publish(31, 1, &files);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[]);
        // the first address has the right name and the wrong bytes
        fake.serve(file_url(A, good), bad.to_vec());
        serve(&mut fake, B, &p, &files);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 31, HighWater::default(), 1 << 20);
        let done = run(&mut f, &mut fake, &mut cache);
        assert_eq!((done.ready, done.missing), (1, 0));
        assert!(fake.was_asked(&file_url(A, good)).is_some());
        assert!(fake.was_asked(&file_url(B, good)).is_some());
        assert_eq!(read_back(&p, "data/one.json"), Some(good.to_vec()));
    }

    #[test]
    fn a_cached_file_is_not_fetched_again() {
        let bytes: &[u8] = b"{\"a\":1}";
        let files = [("data/one.json", bytes)];
        let p = publish(32, 1, &files);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[]);
        let mut cache = Mem::default();
        cache.put(blake3::hash(bytes).as_bytes(), bytes);
        let mut f = start(vec![p.usage.clone()], 32, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert!(fake.was_asked(&file_url(A, bytes)).is_none());
        assert_eq!(read_back(&p, "data/one.json"), Some(bytes.to_vec()));
    }

    #[test]
    fn a_damaged_cached_file_is_fetched_again_and_the_cache_mended() {
        let good: &[u8] = b"{\"a\":1}";
        let files = [("data/one.json", good)];
        let p = publish(33, 1, &files);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &files);
        let mut cache = Mem::default();
        // the same length, other bytes: the check on read refuses it
        cache.put(blake3::hash(good).as_bytes(), b"{\"a\":9}");
        let mut f = start(vec![p.usage.clone()], 33, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert!(fake.was_asked(&file_url(A, good)).is_some());
        assert_eq!(read_back(&p, "data/one.json"), Some(good.to_vec()));
        assert_eq!(cache.0.get(blake3::hash(good).as_bytes()), Some(&good.to_vec()));
    }

    #[test]
    fn a_file_over_its_length_is_stopped_and_the_next_base_tried() {
        let good: &[u8] = b"{\"a\":1}";
        let files = [("data/one.json", good)];
        let p = publish(34, 1, &files);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[]);
        let mut long = good.to_vec();
        long.extend_from_slice(b"xxxx");
        fake.serve(file_url(A, good), long);
        serve(&mut fake, B, &p, &files);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 34, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        // the request reads at most the length plus one, so the longer file shows and is refused
        assert_eq!(fake.was_asked(&file_url(A, good)), Some(good.len() as u64 + 1));
        assert_eq!(fake.was_asked(&file_url(B, good)), Some(good.len() as u64 + 1));
        assert_eq!(read_back(&p, "data/one.json"), Some(good.to_vec()));
    }

    #[test]
    fn a_pack_of_the_same_name_and_another_id_gets_its_own_entries() {
        let one: &[u8] = b"one";
        let two: &[u8] = b"two";
        let v1 = publish(35, 1, &[("data/x.json", one)]);
        let v2 = publish(35, 2, &[("data/x.json", two)]);
        assert_ne!(v1.id, v2.id);
        let mut fake = Fake::default();
        serve(&mut fake, A, &v1, &[("data/x.json", one)]);
        serve(&mut fake, A, &v2, &[("data/x.json", two)]);
        let mut cache = Mem::default();
        let mut f1 = start(vec![v1.usage.clone()], 35, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f1, &mut fake, &mut cache).ready, 1);
        let mut f2 = start(vec![v2.usage.clone()], 35, f1.high_water().clone(), 1 << 20);
        assert_eq!(run(&mut f2, &mut fake, &mut cache).ready, 1);
        assert_eq!(read_back(&v1, "data/x.json"), Some(one.to_vec()));
        assert_eq!(read_back(&v2, "data/x.json"), Some(two.to_vec()));
    }

    #[test]
    fn a_lower_version_than_the_mark_is_refused() {
        let one: &[u8] = b"one";
        let new = publish(36, 5, &[("data/x.json", one)]);
        let old = publish(36, 2, &[("data/x.json", one)]);
        let mut hw = HighWater::default();
        hw.note(&verify(&new.signed, |_| true).unwrap());
        let mut fake = Fake::default();
        serve(&mut fake, A, &old, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![old.usage.clone()], 36, hw, 1 << 20);
        let done = run(&mut f, &mut fake, &mut cache);
        assert_eq!((done.ready, done.missing), (0, 1));
        let (_, state) = f.states().next().unwrap();
        assert!(matches!(state, PackState::Missing(why) if why.contains("accepted version 5")), "{state:?}");
        assert!(fake.was_asked(&file_url(A, one)).is_none());
        assert_eq!(read_back(&old, "data/x.json"), None);
    }

    #[test]
    fn the_entries_of_a_pack_the_new_list_lacks_are_forgotten() {
        let one: &[u8] = b"one";
        let p = publish(37, 1, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 37, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert_eq!(read_back(&p, "data/x.json"), Some(one.to_vec()));
        f.set_uses(Vec::new()).unwrap();
        assert_eq!(read_back(&p, "data/x.json"), None);
    }

    #[test]
    fn a_pack_past_the_byte_budget_is_refused() {
        let a: &[u8] = b"0123456789";
        let b: &[u8] = b"abcdefghijklmnopqrst";
        let files = [("data/a.json", a), ("data/b.json", b)];
        let p = publish(38, 1, &files);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &files);
        let mut cache = Mem::default();
        // 30 bytes are needed
        let mut small = start(vec![p.usage.clone()], 38, HighWater::default(), 25);
        let done = run(&mut small, &mut fake, &mut cache);
        assert_eq!((done.ready, done.missing), (0, 1));
        let (_, state) = small.states().next().unwrap();
        assert!(matches!(state, PackState::Missing(why) if why.contains("budget")), "{state:?}");
        assert!(fake.was_asked(&file_url(A, a)).is_none());
        let mut fit = start(vec![p.usage.clone()], 38, HighWater::default(), 30);
        assert_eq!(run(&mut fit, &mut fake, &mut cache).ready, 1);
    }

    #[test]
    fn a_pending_answer_waits_and_the_next_poll_takes_it() {
        let one: &[u8] = b"one";
        let p = publish(39, 1, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        fake.late = 2;
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 39, HighWater::default(), 1 << 20);
        let first = f.poll(&mut fake, &mut cache);
        assert!(!first.done);
        assert_eq!(f.states().next().unwrap().1, &PackState::Manifest);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
    }

    /// Runs one fetch of `p` (served at A and B) under `trust`, and gives the pack's state.
    fn fetch_with(p: &Published, trust: Trust, fake: &mut Fake) -> PackState {
        let mut cache = Mem::default();
        let mut f = PackFetch::new(vec![p.usage.clone()], trust, HighWater::default(), all, 1 << 20).unwrap();
        run(&mut f, fake, &mut cache);
        f.states().next().unwrap().1.clone()
    }

    #[test]
    fn an_official_pack_asks_the_official_host_first() {
        let one: &[u8] = b"one";
        let p = publish(40, 1, &[("data/x.json", one)]);
        // the pack's publisher is the official key, so its pack comes from the official host first
        let trust = Trust { official: key_from_seed([40; 32]).verifying_key().to_bytes(), list: None };
        let mut fake = Fake::default();
        serve(&mut fake, OFFICIAL_HOST, &p, &[("data/x.json", one)]);
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = PackFetch::new(vec![p.usage.clone()], trust, HighWater::default(), all, 1 << 20).unwrap();
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert_eq!(fake.asked[0].0, format!("{OFFICIAL_HOST}/{}", p.id.to_hex()));
        assert!(fake.was_asked(&file_url(OFFICIAL_HOST, one)).is_some());
        // the first address answered, so the use's own url was never asked
        assert!(fake.was_asked(&format!("{A}/{}", p.id.to_hex())).is_none());
        assert_eq!(read_back(&p, "data/x.json"), Some(one.to_vec()));
    }

    #[test]
    fn a_pack_not_signed_by_the_official_key_never_asks_the_official_host() {
        let one: &[u8] = b"one";
        let p = publish(41, 1, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        serve(&mut fake, OFFICIAL_HOST, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 41, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert!(fake.asked.iter().all(|(u, _)| !u.starts_with(OFFICIAL_HOST)));
    }

    #[test]
    fn a_manifest_for_another_id_moves_on_to_the_next_base() {
        let one: &[u8] = b"one";
        let p = publish(42, 1, &[("data/x.json", one)]);
        let other = publish(42, 2, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        // at A, the address of this id holds another, validly signed, manifest
        fake.serve(format!("{A}/{}", p.id.to_hex()), other.signed.clone());
        serve(&mut fake, B, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 42, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        assert!(fake.was_asked(&format!("{B}/{}", p.id.to_hex())).is_some());
        assert_eq!(read_back(&p, "data/x.json"), Some(one.to_vec()));
    }

    #[test]
    fn an_untrusted_revoked_or_badly_signed_manifest_is_dropped() {
        let one: &[u8] = b"one";
        let p = publish(43, 1, &[("data/x.json", one)]);
        let mut good = Fake::default();
        serve(&mut good, A, &p, &[("data/x.json", one)]);
        serve(&mut good, B, &p, &[("data/x.json", one)]);

        // untrusted: the list approves another publisher only
        let mut fake = good.clone();
        assert!(matches!(fetch_with(&p, trust_for(44), &mut fake), PackState::Missing(_)));

        // revoked: approved, but listed as revoked
        let mut revoked = trust_for(43);
        let key = key_from_seed([43; 32]).verifying_key().to_bytes();
        revoked.list.as_mut().unwrap().revoked.push(key);
        let mut fake = good.clone();
        assert!(matches!(fetch_with(&p, revoked, &mut fake), PackState::Missing(_)));

        // a bad signature: the last byte of the signed file is flipped at both addresses
        let mut bad = p.signed.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        let mut fake = Fake::default();
        fake.serve(format!("{A}/{}", p.id.to_hex()), bad.clone());
        fake.serve(format!("{B}/{}", p.id.to_hex()), bad);
        assert!(matches!(fetch_with(&p, trust_for(43), &mut fake), PackState::Missing(_)));
        assert_eq!(read_back(&p, "data/x.json"), None);
    }

    #[test]
    fn a_pack_with_no_address_is_missing() {
        let one: &[u8] = b"one";
        let mut p = publish(45, 1, &[("data/x.json", one)]);
        p.usage.urls.clear();
        let mut fake = Fake::default();
        let state = fetch_with(&p, trust_for(45), &mut fake);
        assert!(matches!(&state, PackState::Missing(why) if why.contains("no address")), "{state:?}");
        assert!(fake.asked.is_empty());
    }

    #[test]
    fn a_ready_pack_the_new_list_still_holds_keeps_its_state() {
        let one: &[u8] = b"one";
        let p = publish(46, 1, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 46, HighWater::default(), 1 << 20);
        assert_eq!(run(&mut f, &mut fake, &mut cache).ready, 1);
        let asked = fake.asked.len();
        f.set_uses(vec![p.usage.clone()]).unwrap();
        let done = f.poll(&mut fake, &mut cache);
        assert_eq!((done.ready, done.done), (1, true));
        assert_eq!(f.states().next().unwrap().1, &PackState::Ready);
        assert_eq!(fake.asked.len(), asked);
        assert_eq!(read_back(&p, "data/x.json"), Some(one.to_vec()));
    }

    #[test]
    fn the_high_water_flag_is_set_once_per_move() {
        let one: &[u8] = b"one";
        let p = publish(47, 3, &[("data/x.json", one)]);
        let mut fake = Fake::default();
        serve(&mut fake, A, &p, &[("data/x.json", one)]);
        let mut cache = Mem::default();
        let mut f = start(vec![p.usage.clone()], 47, HighWater::default(), 1 << 20);
        assert!(!f.high_water_changed());
        run(&mut f, &mut fake, &mut cache);
        assert!(f.high_water_changed());
        assert!(!f.high_water_changed());
        // the same version again moves no mark
        let mut again = start(vec![p.usage.clone()], 47, f.high_water().clone(), 1 << 20);
        run(&mut again, &mut fake, &mut cache);
        assert!(!again.high_water_changed());
    }
}
