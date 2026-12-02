//! The far field on the server: which far tiles each player is sent, and the tiles kept to
//! send them (docs/design/far-field-octree.md, "Server: keeping and sending far tiles").
//!
//! [`FarField`] holds the octree of each tile somebody wants. A tile is built from the world's
//! chunks the first time it is wanted, and an edit to a held tile updates it in place. [`FarInterest`]
//! is one player's side: which tiles at what depth (the rings beyond full detail, nearest
//! first), what each was last sent, and a byte budget that paces what goes out. Nothing here
//! touches the network or the world thread; the world feeds it chunks and sends its output.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::time::Duration;

use vox_core::octree::{Classes, MAX_DEPTH, Tile, TILE_BLOCKS, TileKey, tile_of};
use vox_core::world::{Bounds, CHUNK, Cell, Chunk, ChunkKey};
use vox_core::wire::{MAX_MESSAGE, View};

use crate::interest::{DEFAULT_KBPS, Limits, MOST_KBPS};

/// Tiles held at once, as a soft limit. Past this the tile used longest ago is dropped, but only
/// one used neither in this tick nor the last (see [`FarField::ensure`]). When every held tile was
/// used in the last two ticks the field grows past this instead, so the limit is in effect the
/// tiles wanted in those two ticks, and a steady set of wanted tiles is never rebuilt.
pub const MAX_HELD_TILES: usize = 256;
/// Seconds after an edit before a player who holds the older tile is sent the new one. Edits in
/// a burst then reach each player as one tile, not one tile per edit.
pub const REBUILD_EVERY: f64 = 3.0;
/// The most tiles wanted at once. A backstop for a large world with wide rings: the farthest
/// tiles are the ones dropped.
pub const MAX_WANTED_TILES: usize = 16_384;
/// A build (see [`FarField::note_build`]) that takes longer than this skips the next tick's build,
/// so the world thread's other work is not held up for more than one such build in two ticks.
pub const SLOW_BUILD: Duration = Duration::from_millis(8);
/// Tiles built off the world thread at once (`world.rs`, `start_far_build`). A planet tile's far
/// tiles past its own bounds are built that way, and at most this many run together.
pub const BUILDS_AT_ONCE: usize = 2;
/// The floor of the far tiles' budget, kilobits a second.
const MIN_FAR_KBPS: u32 = 16;
/// The far tiles get this fraction of the view's budget; the chunks get the rest.
const FAR_SHARE: u32 = 4;
/// Seconds of far-tile budget that may be saved up.
const BURST_SECONDS: f64 = 1.0;
/// Ring levels past this are not told apart. A level this far out is past any world's bounds.
const MAX_LEVEL: u8 = 40;

/// The ring a tile is in, from its horizontal distance to the view's centre and the radius of
/// full detail `R` (both in blocks). Level 1 covers everything closer than `2R`, and each further
/// level doubles the distance: 2R is level 2, 4R level 3, 8R level 4. A tile is wanted when its
/// level is at most the view's rings, so `rings` coarser rings reach `R << rings`.
pub fn ring_level(distance: i64, radius: i64) -> u8 {
    let mut edge = radius.max(1);
    let mut level = 1;
    while level < MAX_LEVEL && distance >= edge.saturating_mul(2) {
        edge = edge.saturating_mul(2);
        level += 1;
    }
    level
}

/// The depth a ring's tiles are sent at: level 1 at the finest (9, half a metre), each ring one
/// coarser, and never below 1.
pub fn depth_for_level(level: u8) -> u8 {
    (MAX_DEPTH + 1) - level.clamp(1, MAX_DEPTH)
}

/// The square root of `n`, rounded down. The float guess is corrected in integers, so the
/// answer is exact (the distances are i128 because a view's centre can be far off the tiles).
fn isqrt(n: i128) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut r = (n as f64).sqrt() as i128;
    while r * r > n {
        r -= 1;
    }
    while (r + 1) * (r + 1) <= n {
        r += 1;
    }
    r as i64
}

/// Horizontal distance in blocks from (`x`, `z`) to the nearest point of tile `key`'s box. Height
/// is left out: a tile is wanted by how far it is across the ground, and the world's height is
/// already cut by its bounds.
fn tile_distance(key: TileKey, x: i64, z: i64) -> i64 {
    let tile = TILE_BLOCKS as i64;
    let gap = |k: i32, p: i64| {
        let lo = k as i64 * tile;
        let hi = lo + tile - 1;
        if p < lo {
            lo - p
        } else if p > hi {
            p - hi
        } else {
            0
        }
    };
    isqrt((gap(key[0], x) as i128).pow(2) + (gap(key[2], z) as i128).pow(2))
}

/// One tile held by the field.
struct Held {
    tile: Tile,
    /// bumped by every edit; a player who was sent an older version is sent this one
    version: u32,
    /// when the tile first changed since anyone was last sent it; cleared by [`FarField::wire`]
    changed_at: Option<f64>,
    /// the last `ensure` that asked for it, for choosing what to evict
    last_used: u64,
    /// encoded bytes by depth, each tagged with the version they encode
    wire: HashMap<u8, (u32, Vec<u8>)>,
}

/// The tiles held for the players of one world.
#[derive(Default)]
pub struct FarField {
    tiles: HashMap<TileKey, Held>,
    /// the last version handed out. It only grows, even across a rebuild or [`FarField::clear`],
    /// so a tile rebuilt after eviction never looks like the copy a player already holds.
    versions: u32,
    /// the tick counter (see [`FarField::next_tick`]); each `last_used` is a number from it
    ticks: u64,
    /// tiles built so far. The tests count them: a steady set of wanted tiles builds none.
    builds: u64,
    /// the last build took longer than [`SLOW_BUILD`]
    slow: bool,
    /// tiles being built off the world thread (`begin_build`): not picked again until they come back
    pending: HashSet<TileKey>,
    /// pending tiles that an edit or a restore landed in while they were built: their result is
    /// dropped when it comes back, so the tile is built again from the chunks as they are then
    stale: HashSet<TileKey>,
}

impl FarField {
    fn next_version(&mut self) -> u32 {
        // wraps only after four billion edits; nothing is compared that far apart
        self.versions = self.versions.wrapping_add(1);
        self.versions
    }

    /// Starts a tick and returns its number. Every [`FarField::touch`] and [`FarField::ensure`] is
    /// stamped with the tick it is in.
    pub fn next_tick(&mut self) -> u64 {
        self.ticks += 1;
        self.ticks
    }

    /// Whether this tick may build a tile. Not after a build that took over [`SLOW_BUILD`]: that
    /// build's tick is the one skipped. Call once per tick, before [`FarField::ensure`].
    pub fn may_build(&mut self) -> bool {
        !std::mem::take(&mut self.slow)
    }

    /// Records how long a build took, as the world measures it around [`FarField::ensure`].
    pub fn note_build(&mut self, took: Duration) {
        self.slow = took > SLOW_BUILD;
    }

    /// Marks held tile `key` as used at `now_tick`, so it is not evicted in that tick or the next.
    /// False if the tile is not held.
    pub fn touch(&mut self, key: TileKey, now_tick: u64) -> bool {
        match self.tiles.get_mut(&key) {
            Some(h) => {
                h.last_used = now_tick;
                true
            }
            None => false,
        }
    }

    /// Hold tile `key`, building it from the world's chunks (`chunk`, with heights in `chunk_y`)
    /// if it is not held. Each call marks it as used at `now_tick`. When the field is full, the
    /// tile used longest ago is dropped, unless it was used in `now_tick` or the one before: then
    /// the field grows instead (the cap is soft, see [`MAX_HELD_TILES`]).
    pub fn ensure<'a>(
        &mut self,
        key: TileKey,
        chunk: impl Fn(ChunkKey) -> Option<&'a Chunk>,
        chunk_y: RangeInclusive<i32>,
        classes: &Classes,
        now_tick: u64,
    ) {
        if let Some(h) = self.tiles.get_mut(&key) {
            h.last_used = now_tick;
            return;
        }
        self.make_room(now_tick);
        self.builds += 1;
        let tile = Tile::build(key, chunk, chunk_y, classes);
        self.insert(key, tile, now_tick);
    }

    /// When the field is full, drops the tile used longest ago (see [`FarField::ensure`]).
    fn make_room(&mut self, now_tick: u64) {
        if self.tiles.len() >= MAX_HELD_TILES {
            let oldest = self.tiles.iter().min_by_key(|(_, h)| h.last_used).map(|(k, h)| (*k, h.last_used));
            if let Some((k, used)) = oldest
                && used.saturating_add(1) < now_tick
            {
                self.tiles.remove(&k);
            }
        }
    }

    fn insert(&mut self, key: TileKey, tile: Tile, now_tick: u64) {
        let version = self.next_version();
        self.tiles.insert(key, Held { tile, version, changed_at: None, last_used: now_tick, wire: HashMap::new() });
    }

    /// The tick the last [`FarField::next_tick`] started.
    pub fn current_tick(&self) -> u64 {
        self.ticks
    }

    /// Marks tile `key` as being built off the world thread. It is not picked again until the build
    /// comes back ([`FarField::insert_built`]) or fails ([`FarField::build_failed`]).
    pub fn begin_build(&mut self, key: TileKey) {
        self.pending.insert(key);
    }

    /// How many tiles are being built off the world thread.
    pub fn building(&self) -> usize {
        self.pending.len()
    }

    /// Whether tile `key` is being built off the world thread.
    pub fn is_pending(&self, key: TileKey) -> bool {
        self.pending.contains(&key)
    }

    /// Holds a tile built off the world thread (see `begin_build`), as [`FarField::ensure`] would
    /// hold it. The build is dropped if an edit or a restore landed in it while it was built (see
    /// `stale`): the tile is then wanted and not held, so it is built again from the chunks as they
    /// are now. A tile already held is kept as it is.
    pub fn insert_built(&mut self, key: TileKey, tile: Tile, now_tick: u64) {
        self.pending.remove(&key);
        if self.stale.remove(&key) || self.tiles.contains_key(&key) {
            return;
        }
        self.make_room(now_tick);
        self.builds += 1;
        self.insert(key, tile, now_tick);
    }

    /// A build that failed (its thread panicked) is no longer in flight. The tile is wanted and not
    /// held, so it is asked for again.
    pub fn build_failed(&mut self, key: TileKey) {
        self.pending.remove(&key);
        self.stale.remove(&key);
    }

    /// An edit at `cell`, whose block is now what `get` says. Only a held tile changes: one not
    /// held is built from the chunks (which already have the edit) when it is next wanted.
    pub fn edit(&mut self, cell: Cell, get: impl Fn(Cell) -> u16, classes: &Classes, now_secs: f64) {
        let key = tile_of(cell);
        // a tile being built off the thread was cloned from the chunks before this edit, so its
        // result would lack it: the result is dropped when it comes back (see `insert_built`)
        if self.pending.contains(&key) {
            self.stale.insert(key);
        }
        if !self.tiles.contains_key(&key) {
            return;
        }
        let version = self.next_version();
        if let Some(h) = self.tiles.get_mut(&key) {
            h.tile.update_cell(cell, get, classes);
            h.version = version;
            h.changed_at.get_or_insert(now_secs);
            h.wire.clear();
        }
    }

    /// Forget every tile (after a snapshot restore): they are rebuilt from the chunks when wanted.
    pub fn clear(&mut self) {
        self.tiles.clear();
        // a build in flight was cloned from the chunks before the restore: its result is dropped
        self.stale.extend(self.pending.iter().copied());
    }

    /// The encoded tile at `depth` (clamped to the octree's range), from the cache when the
    /// version is still the one encoded. Taking the bytes counts as sending them, so the rebuild
    /// delay ([`REBUILD_EVERY`]) runs from the next edit.
    fn wire(&mut self, key: TileKey, depth: u8) -> Option<&[u8]> {
        let depth = depth.min(MAX_DEPTH);
        let h = self.tiles.get_mut(&key)?;
        h.changed_at = None;
        let fresh = matches!(h.wire.get(&depth), Some((v, _)) if *v == h.version);
        if !fresh {
            let bytes = h.tile.encode(depth);
            h.wire.insert(depth, (h.version, bytes));
        }
        h.wire.get(&depth).map(|(_, b)| b.as_slice())
    }

    /// The bytes of tile `key` at `depth`, or None if it is not held.
    #[cfg(test)]
    pub fn bytes(&mut self, key: TileKey, depth: u8) -> Option<Vec<u8>> {
        self.wire(key, depth).map(<[u8]>::to_vec)
    }

    /// Whether tile `key` is held.
    pub fn holds(&self, key: TileKey) -> bool {
        self.tiles.contains_key(&key)
    }

    /// Whether tile `key` is held and holds no blocks (air is never sent).
    pub fn is_empty_tile(&self, key: TileKey) -> bool {
        self.tiles.get(&key).is_some_and(|h| h.tile.is_empty())
    }

    /// The version of tile `key`, or None if it is not held.
    pub fn version(&self, key: TileKey) -> Option<u32> {
        self.tiles.get(&key).map(|h| h.version)
    }

    /// When tile `key` first changed since it was last taken for sending; None if it is not
    /// held or has not changed since.
    pub fn changed_at(&self, key: TileKey) -> Option<f64> {
        self.tiles.get(&key).and_then(|h| h.changed_at)
    }
}

/// A tile one player should have: where, at what depth, and how far from the view's centre.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Want {
    key: TileKey,
    depth: u8,
    dist: i64,
}

/// Sort nearest first and keep the [`MAX_WANTED_TILES`] nearest. Doing this as the list grows
/// keeps its memory bounded; a tile dropped now is farther than all the ones kept.
fn keep_nearest(wanted: &mut Vec<Want>) {
    wanted.sort_by_key(|w| (w.dist, w.key));
    wanted.truncate(MAX_WANTED_TILES);
}

/// One player's far tiles: what they should have, and what they were sent.
#[derive(Debug)]
pub struct FarInterest {
    /// the view as granted: clamped to the world's limits
    view: View,
    /// the centre, radius and rings `wanted` was worked out for
    layout: Option<(ChunkKey, u16, u8)>,
    /// the tiles wanted, nearest first
    wanted: Vec<Want>,
    /// what each tile was last sent: the depth it was wanted at, and the version. The bytes may
    /// have gone at a shallower depth (see [`FarInterest::take_paced`]); this records the want.
    sent: HashMap<TileKey, (u8, u32)>,
    /// the tiles whose bytes were sent, and that no empty version has since replaced. An edit that
    /// empties one of them is sent once, so the client clears it. Air is never sent, so it is never
    /// here.
    shown: HashSet<TileKey>,
    /// bytes it may be sent now
    tokens: f64,
}

impl FarInterest {
    /// A view, clamped to `limits` and to what any world allows.
    pub fn new(view: View, limits: Limits, bounds: Bounds) -> FarInterest {
        let mut i = FarInterest {
            view,
            layout: None,
            wanted: Vec::new(),
            sent: HashMap::new(),
            shown: HashSet::new(),
            tokens: 0.0,
        };
        i.set_view(view, limits, bounds);
        i
    }

    /// A new view (the player moved, or changed radius or rings). The tiles wanted are worked
    /// out again. Tiles sent past the rings and two tiles more are forgotten, so a later view
    /// sends them again. Returns whether the layout changed (a budget change alone does not).
    pub fn set_view(&mut self, view: View, limits: Limits, bounds: Bounds) -> bool {
        let v = view.sane();
        let budget = if v.budget_kbps == 0 { DEFAULT_KBPS } else { v.budget_kbps.min(MOST_KBPS) };
        let radius = v.radius.min(limits.radius).max(1) as i64;
        let rings = v.rings.min(limits.rings);
        // the centre comes from the network: held to the world's chunks and a radius round them
        // (as interest.rs does), with plain min and max so nothing can panic
        let chunk = CHUNK as i64;
        let pad = radius + 1;
        let lo = bounds.lo.map(|b| (b as i64).div_euclid(chunk) - pad);
        let hi = bounds.hi.map(|b| (b as i64).div_euclid(chunk) + pad);
        let centre = ChunkKey([0, 1, 2].map(|i| (v.centre.0[i] as i64).max(lo[i]).min(hi[i]) as i32));
        self.view = View { centre, radius: radius as u16, rings, budget_kbps: budget };

        let key = (centre, radius as u16, rings);
        if self.layout == Some(key) {
            return false;
        }
        self.layout = Some(key);

        // distances are from the centre chunk's corner, in blocks
        let r_blocks = radius * chunk;
        let (px, pz) = (centre.0[0] as i64 * chunk, centre.0[2] as i64 * chunk);
        // a tile at level L is wanted when L <= rings, that is, closer than R << rings
        let span = r_blocks << rings.min(MAX_LEVEL);

        let mut wanted = Vec::new();
        if rings >= 1 {
            let tile = TILE_BLOCKS as i64;
            let first = bounds.lo.map(|b| (b as i64).div_euclid(tile));
            let last = bounds.hi.map(|b| (b as i64 - 1).div_euclid(tile));
            // only tiles inside the world, and only those a span away from the centre
            let half = span / tile + 1;
            let (cx, cz) = (px.div_euclid(tile), pz.div_euclid(tile));
            for tx in (cx - half).max(first[0])..=(cx + half).min(last[0]) {
                for ty in first[1]..=last[1] {
                    for tz in (cz - half).max(first[2])..=(cz + half).min(last[2]) {
                        let key = [tx as i32, ty as i32, tz as i32];
                        let dist = tile_distance(key, px, pz);
                        if dist >= span {
                            continue;
                        }
                        let level = ring_level(dist, r_blocks);
                        if level <= rings {
                            wanted.push(Want { key, depth: depth_for_level(level), dist });
                            if wanted.len() >= 2 * MAX_WANTED_TILES {
                                keep_nearest(&mut wanted);
                            }
                        }
                    }
                }
            }
        }
        keep_nearest(&mut wanted);
        self.wanted = wanted;

        // a tile sent past the rings and two tiles more is forgotten, as chunks are (interest.rs)
        let keep = span + 2 * TILE_BLOCKS as i64;
        self.sent.retain(|k, _| tile_distance(*k, px, pz) <= keep);
        self.shown.retain(|k| self.sent.contains_key(k));
        true
    }

    /// Whether tile `key` at `depth` should be sent or built now. A tile not held is due, so the
    /// caller builds it with [`FarField::ensure`]. A tile sent at a coarser depth than now wanted
    /// is due. So is one held at a newer version, once the rebuild delay has passed since its
    /// change (or it was taken for sending, which clears the wait).
    fn needs(&self, key: TileKey, depth: u8, now_secs: f64, held: &FarField) -> bool {
        if !held.holds(key) {
            return true;
        }
        match self.sent.get(&key) {
            None => true,
            Some(&(sent_depth, sent_version)) => {
                sent_depth < depth
                    || (held.version(key) != Some(sent_version)
                        && held.changed_at(key).is_none_or(|t| now_secs - t >= REBUILD_EVERY))
            }
        }
    }

    /// The tiles to send now, nearest first, each with the depth it is wanted at. Tests only:
    /// the world sends through [`FarInterest::take_paced`].
    #[cfg(test)]
    pub fn due(&self, now_secs: f64, held: &FarField) -> Vec<(TileKey, u8)> {
        self.wanted
            .iter()
            .filter(|w| self.needs(w.key, w.depth, now_secs, held))
            .map(|w| (w.key, w.depth))
            .collect()
    }

    /// Marks every held tile this player wants as used at `tick`, so eviction leaves it alone.
    pub fn touch_held(&self, field: &mut FarField, tick: u64) {
        for w in &self.wanted {
            field.touch(w.key, tick);
        }
    }

    /// The nearest tile wanted and not held, with its distance (`wanted` is nearest first).
    fn nearest_missing(&self, held: &FarField) -> Option<(i64, TileKey)> {
        self.wanted.iter().find(|w| !held.holds(w.key) && !held.is_pending(w.key)).map(|w| (w.dist, w.key))
    }

    /// Bytes a second for far tiles: a quarter of the view's budget, at least 16 kbps.
    fn bytes_per_second(&self) -> f64 {
        let kbps = (self.view.budget_kbps / FAR_SHARE).max(MIN_FAR_KBPS);
        kbps as f64 * 1000.0 / 8.0
    }

    /// The far tiles to send now, `dt` seconds after the last call, nearest first, while the
    /// budget lasts. Each comes with the depth its bytes are at. A tile whose bytes at its wanted
    /// depth are over one frame ([`MAX_MESSAGE`]) goes at the deepest shallower depth that fits;
    /// if not even depth 1 fits, it is counted as sent and not retried until it changes. Air is
    /// counted as sent without bytes, and a tile an edit has emptied is sent once, empty, to a
    /// player who held it (see `shown`). Tiles not yet held are skipped (see `needs`).
    /// At least one goes whenever the budget is not in debt, so a tile bigger than a second's
    /// budget still gets through.
    pub fn take_paced(&mut self, dt: f64, now_secs: f64, field: &mut FarField) -> Vec<(TileKey, u8, Vec<u8>)> {
        let per_second = self.bytes_per_second();
        self.tokens = (self.tokens + per_second * dt.max(0.0)).min(per_second * BURST_SECONDS);
        // taken out so the loop can read `self` (through `needs`) while it records what it sent
        let wanted = std::mem::take(&mut self.wanted);
        let mut out = Vec::new();
        for w in &wanted {
            if self.tokens <= 0.0 {
                break;
            }
            if !field.holds(w.key) || !self.needs(w.key, w.depth, now_secs, field) {
                continue;
            }
            let Some(version) = field.version(w.key) else { continue };
            let empty = field.is_empty_tile(w.key);
            // `fit` also takes the tile for sending (which clears its rebuild wait), even when
            // the bytes are not sent
            let bytes = fit(field, w.key, w.depth);
            self.sent.insert(w.key, (w.depth, version));
            let Some((depth, bytes)) = bytes else { continue };
            if empty {
                // air is never sent; a tile the player holds that an edit has emptied is sent once
                if !self.shown.remove(&w.key) {
                    continue;
                }
            } else {
                self.shown.insert(w.key);
            }
            self.tokens -= bytes.len() as f64;
            out.push((w.key, depth, bytes));
        }
        self.wanted = wanted;
        out
    }
}

/// The tile to build this tick: the nearest wanted tile not held and not being built, across the
/// interests. A tie goes
/// round the interests from `start`, so no player is always first.
pub fn pick_build(interests: &[&FarInterest], held: &FarField, start: usize) -> Option<TileKey> {
    let n = interests.len();
    if n == 0 {
        return None;
    }
    let mut best: Option<(i64, TileKey)> = None;
    for step in 0..n {
        let i = interests[(start % n + step) % n];
        if let Some((dist, key)) = i.nearest_missing(held)
            && best.is_none_or(|(d, _)| dist < d)
        {
            best = Some((dist, key));
        }
    }
    best.map(|(_, key)| key)
}

/// The deepest depth at or below `depth` whose bytes fit one frame, with those bytes. None when
/// not even depth 1 fits.
fn fit(field: &mut FarField, key: TileKey, depth: u8) -> Option<(u8, Vec<u8>)> {
    (1..=depth.min(MAX_DEPTH)).rev().find_map(|d| {
        let bytes = field.wire(key, d)?;
        (bytes.len() <= MAX_MESSAGE).then(|| (d, bytes.to_vec()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::wire::MAX_VIEW_RADIUS;
    use vox_core::world::World;

    const BOUNDS: Bounds = Bounds { lo: [-4096, -64, -4096], hi: [4096, 192, 4096] };
    const LIMITS: Limits = Limits { radius: 16, rings: 8 };

    fn ys() -> RangeInclusive<i32> {
        -2..=5
    }

    fn view(c: [i32; 3], radius: u16, rings: u8) -> View {
        View { centre: ChunkKey(c), radius, rings, budget_kbps: 0 }
    }

    /// Ground: a layer of blocks at y = 0, across the chunk.
    fn flat_chunk(k: ChunkKey) -> Chunk {
        let mut c = Chunk::default();
        let o = k.origin();
        for x in 0..CHUNK {
            for z in 0..CHUNK {
                c.set([o[0] + x, 0, o[2] + z], 1);
            }
        }
        c
    }

    /// Blocks of three kinds at random: a chunk that encodes big (about 9 KB at depth 9).
    fn noisy_chunk(k: ChunkKey, seed: u32) -> Chunk {
        let mut c = Chunk::default();
        let o = k.origin();
        let mut s = seed.wrapping_mul(0x9E37_79B9) | 1;
        for x in 0..CHUNK {
            for y in 0..CHUNK {
                for z in 0..CHUNK {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    c.set([o[0] + x, o[1] + y, o[2] + z], (s % 3) as u16 + 1);
                }
            }
        }
        c
    }

    /// Flat ground in chunks x and z 0..4 (tile [0,0,0]), and one chunk in tile [2,0,0].
    fn flat_world() -> World {
        let mut w = World::new(BOUNDS, 4);
        for cx in 0..4 {
            for cz in 0..4 {
                let k = ChunkKey([cx, 0, cz]);
                w.put_chunk(k, flat_chunk(k));
            }
        }
        let far = ChunkKey([64, 0, 0]);
        w.put_chunk(far, flat_chunk(far));
        w
    }

    fn build(field: &mut FarField, w: &World, key: TileKey, tick: u64) {
        field.ensure(key, |k| w.chunk(k), ys(), &Classes::all_solid(), tick);
    }

    #[test]
    fn a_tile_built_off_the_thread_is_held_unless_an_edit_landed_in_it() {
        let w = flat_world();
        let classes = Classes::all_solid();
        let built = |k: TileKey| Tile::build(k, |c| w.chunk(c), ys(), &classes);
        let mut field = FarField::default();
        let i = FarInterest::new(view([0, 0, 0], 8, 4), LIMITS, BOUNDS);

        // a tile being built is not picked again, and is not held until it comes back
        field.begin_build([0, 0, 0]);
        assert_ne!(pick_build(&[&i], &field, 0), Some([0, 0, 0]));
        field.insert_built([0, 0, 0], built([0, 0, 0]), 1);
        assert!(field.holds([0, 0, 0]) && !field.is_pending([0, 0, 0]));
        assert_eq!(field.building(), 0);

        // an edit that lands while tile [2, 0, 0] is built is not in its chunks: the result is dropped,
        // and the tile is wanted again
        field.begin_build([2, 0, 0]);
        field.edit([2048, 0, 0], |_| 1, &classes, 0.0);
        field.insert_built([2, 0, 0], built([2, 0, 0]), 1);
        assert!(!field.holds([2, 0, 0]));
        assert!(pick_build(&[&i], &field, 0).is_some());

        // the build begun after the edit is kept
        field.begin_build([2, 0, 0]);
        field.insert_built([2, 0, 0], built([2, 0, 0]), 1);
        assert!(field.holds([2, 0, 0]));
    }

    #[test]
    fn rings_double_with_distance_and_depth_halves_with_each_ring() {
        let r = 256;
        assert_eq!(ring_level(0, r), 1);
        assert_eq!(ring_level(r - 1, r), 1);
        assert_eq!(ring_level(r + 1, r), 1, "just past the radius is still level 1");
        assert_eq!(ring_level(2 * r, r), 2);
        assert_eq!(ring_level(4 * r, r), 3);
        assert_eq!(ring_level(8 * r, r), 4);
        assert_eq!(ring_level(i64::MAX, r), MAX_LEVEL, "saturates, never overflows");
        assert_eq!(depth_for_level(1), 9);
        assert_eq!(depth_for_level(2), 8);
        assert_eq!(depth_for_level(4), 6);
        assert_eq!(depth_for_level(9), 1);
        assert_eq!(depth_for_level(200), 1);
        assert_eq!(depth_for_level(0), 9);
    }

    #[test]
    fn a_near_tile_is_depth_9_and_a_far_one_is_coarser() {
        let w = flat_world();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        build(&mut field, &w, [2, 0, 0], 0);
        // radius 8 chunks (256 blocks), 4 rings: tile [2,0,0] is 2048 blocks off, level 4
        let mut i = FarInterest::new(view([0, 0, 0], 8, 4), LIMITS, BOUNDS);
        let due = i.due(0.0, &field);
        assert!(due.contains(&([0, 0, 0], 9)), "{due:?}");
        assert!(due.contains(&([2, 0, 0], 6)), "{due:?}");
        let sent = i.take_paced(100.0, 0.0, &mut field);
        assert!(sent.iter().any(|(k, d, _)| *k == [0, 0, 0] && *d == 9));
        assert!(sent.iter().any(|(k, d, _)| *k == [2, 0, 0] && *d == 6));
        for (k, d, bytes) in &sent {
            let t = Tile::decode(*k, bytes, 4).unwrap();
            assert_eq!(t.key(), *k, "depth {d}");
        }
    }

    #[test]
    fn wanted_tiles_come_nearest_first() {
        let i = FarInterest::new(view([0, 0, 0], 8, 3), LIMITS, BOUNDS);
        // tiles are wanted by ground distance, so the tiles above and below the centre tile tie
        assert_eq!(i.wanted[0].dist, 0);
        assert!(i.wanted[..2].iter().all(|w| w.dist == 0 && w.key[0] == 0 && w.key[2] == 0));
        assert!(i.wanted.windows(2).all(|p| p[0].dist <= p[1].dist));
    }

    #[test]
    fn an_edit_is_sent_at_a_newer_version_after_three_seconds() {
        let mut w = flat_world();
        let classes = Classes::all_solid();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        // one ring: the near tiles only
        let mut i = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        let first = i.take_paced(10.0, 0.0, &mut field);
        assert!(first.iter().any(|(k, d, _)| *k == [0, 0, 0] && *d == 9));
        let old_version = field.version([0, 0, 0]).unwrap();
        let old_bytes = field.bytes([0, 0, 0], 9).unwrap();

        // a whole half-metre cell of block 2 on the ground, at t = 1 s. One block alone would
        // not show: a leaf takes its commonest solid block (the far field's rule), so fill it.
        let cell: Vec<Cell> = (4..6).flat_map(|x| (0..2).flat_map(move |y| (4..6).map(move |z| [x, y, z]))).collect();
        for c in &cell {
            w.set(*c, 2);
        }
        for c in &cell {
            field.edit(*c, |c| w.get(c), &classes, 1.0);
        }
        assert_ne!(field.version([0, 0, 0]).unwrap(), old_version);
        assert_eq!(field.changed_at([0, 0, 0]), Some(1.0));
        assert!(!i.due(2.5, &field).contains(&([0, 0, 0], 9)), "1.5 s after the edit: wait");
        assert!(i.due(4.0, &field).contains(&([0, 0, 0], 9)), "3 s after the edit: due");

        let resent = i.take_paced(10.0, 4.0, &mut field);
        let (_, d, bytes) = resent.iter().find(|(k, _, _)| *k == [0, 0, 0]).expect("resent");
        assert_eq!(*d, 9);
        assert_ne!(bytes, &old_bytes, "the new block is in it");
        assert!(!i.due(5.0, &field).contains(&([0, 0, 0], 9)), "sent at the new version: not due");
    }

    #[test]
    fn a_tile_too_big_for_one_frame_is_sent_at_a_depth_that_fits() {
        let mut w = World::new(BOUNDS, 4);
        // eight noisy chunks in tile [0,0,0]: about 75 KB at depth 9, about 9 KB at depth 8
        for cx in 0..8 {
            let k = ChunkKey([cx, 0, 0]);
            w.put_chunk(k, noisy_chunk(k, cx as u32 + 1));
        }
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        assert!(field.bytes([0, 0, 0], 9).unwrap().len() > MAX_MESSAGE, "premise: too big at depth 9");

        let mut i = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        let sent = i.take_paced(10.0, 0.0, &mut field);
        let (_, d, bytes) = sent.iter().find(|s| s.0 == [0, 0, 0]).expect("sent");
        assert_eq!(*d, 8);
        assert!(bytes.len() <= MAX_MESSAGE);
        assert_eq!(i.sent[&[0, 0, 0]], (9, field.version([0, 0, 0]).unwrap()), "recorded as the depth wanted");
        assert!(i.due(0.0, &field).iter().all(|(k, _)| *k != [0, 0, 0]), "sent: not due again");
    }

    #[test]
    fn at_a_low_budget_one_tile_goes_per_second_of_budget() {
        let mut w = World::new(BOUNDS, 4);
        // two noisy chunks, in tiles [0,0,0] and [-1,0,0]: each about 9 KB at depth 9
        w.put_chunk(ChunkKey([0, 0, 0]), noisy_chunk(ChunkKey([0, 0, 0]), 7));
        w.put_chunk(ChunkKey([-1, 0, 0]), noisy_chunk(ChunkKey([-1, 0, 0]), 9));
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        build(&mut field, &w, [-1, 0, 0], 0);
        // 16 kbps is 2,000 bytes a second, and that is also the most saved up
        let mut i = FarInterest::new(View { budget_kbps: 16, ..view([0, 0, 0], 8, 1) }, LIMITS, BOUNDS);
        let a = i.take_paced(1.0, 0.0, &mut field);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].0, [0, 0, 0], "nearest first");
        assert!(i.take_paced(0.0, 0.0, &mut field).is_empty(), "in debt for the first");
        let b = i.take_paced(10.0, 0.0, &mut field);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].0, [-1, 0, 0]);
    }

    #[test]
    fn air_is_never_sent_but_is_not_due_again() {
        let w = flat_world();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        // tile [1,0,0] has no chunks in it: air, 1024 blocks off, level 3 with 3 rings
        build(&mut field, &w, [1, 0, 0], 0);
        assert!(field.is_empty_tile([1, 0, 0]));
        let mut i = FarInterest::new(view([0, 0, 0], 8, 3), LIMITS, BOUNDS);
        let sent = i.take_paced(100.0, 0.0, &mut field);
        assert!(sent.iter().all(|(k, _, _)| *k != [1, 0, 0]), "air is not sent");
        assert!(!i.due(0.0, &field).contains(&([1, 0, 0], 7)), "but counts as sent");
    }

    #[test]
    fn clear_forgets_every_tile() {
        let w = flat_world();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        let before = field.version([0, 0, 0]).unwrap();
        field.clear();
        assert!(!field.holds([0, 0, 0]));
        assert!(field.bytes([0, 0, 0], 9).is_none());
        assert_eq!(field.version([0, 0, 0]), None);
        build(&mut field, &w, [0, 0, 0], 1);
        assert!(field.version([0, 0, 0]).unwrap() > before, "a rebuild is a newer version");
    }

    #[test]
    fn past_256_held_tiles_the_least_recently_used_is_dropped() {
        let mut field = FarField::default();
        let classes = Classes::all_solid();
        for n in 0..MAX_HELD_TILES as i32 {
            field.ensure([n, 0, 0], |_| None, ys(), &classes, n as u64);
        }
        assert_eq!(field.tiles.len(), MAX_HELD_TILES);
        // use tile 0 again, so tile 1 is now the least recently used
        field.ensure([0, 0, 0], |_| None, ys(), &classes, 300);
        field.ensure([MAX_HELD_TILES as i32, 0, 0], |_| None, ys(), &classes, 301);
        assert_eq!(field.tiles.len(), MAX_HELD_TILES);
        assert!(field.holds([0, 0, 0]) && field.holds([MAX_HELD_TILES as i32, 0, 0]));
        assert!(!field.holds([1, 0, 0]), "the one used longest ago went");
    }

    #[test]
    fn a_hostile_view_neither_panics_nor_grows_without_bound() {
        let hostile = View { centre: ChunkKey([i32::MAX; 3]), radius: u16::MAX, rings: 255, budget_kbps: u32::MAX };
        let limits = Limits { radius: u16::MAX, rings: u8::MAX };
        let field = FarField::default();
        // the world's own bounds, and a wide one whose tiles all lie within reach
        let wide = Bounds { lo: [-(1 << 30), -64, -(1 << 30)], hi: [1 << 30, 192, 1 << 30] };
        for bounds in [BOUNDS, wide] {
            let mut i = FarInterest::new(hostile, limits, bounds);
            assert!(i.view.radius <= MAX_VIEW_RADIUS && i.view.rings <= vox_core::wire::MAX_VIEW_RINGS);
            assert!(i.wanted.len() <= MAX_WANTED_TILES);
            assert!(i.due(0.0, &field).len() <= MAX_WANTED_TILES);
            assert!(i.take_paced(1.0, 0.0, &mut FarField::default()).is_empty());
        }
    }

    #[test]
    fn a_view_that_only_changes_its_budget_changes_no_layout() {
        let mut i = FarInterest::new(view([0, 0, 0], 8, 2), LIMITS, BOUNDS);
        assert!(!i.set_view(View { budget_kbps: 500, ..view([0, 0, 0], 8, 2) }, LIMITS, BOUNDS));
        assert!(i.set_view(view([3, 0, 0], 8, 2), LIMITS, BOUNDS));
    }

    #[test]
    fn a_tile_sent_far_behind_the_view_is_forgotten() {
        let w = flat_world();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        let mut i = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        assert_eq!(i.take_paced(10.0, 0.0, &mut field).len(), 1);
        // 3840 blocks off: past the 512-block span and two tiles more
        i.set_view(view([120, 0, 0], 8, 1), LIMITS, BOUNDS);
        assert!(!i.sent.contains_key(&[0, 0, 0]));
    }

    /// One tick of the world's far work with no chunks: touch what is held and wanted, then build
    /// one tile, as `stream_far` does.
    fn run_tick(field: &mut FarField, interests: &[&FarInterest]) {
        let tick = field.next_tick();
        for f in interests {
            f.touch_held(field, tick);
        }
        if let Some(key) = pick_build(interests, field, tick as usize) {
            field.ensure(key, |_| None, ys(), &Classes::all_solid(), tick);
        }
    }

    #[test]
    fn a_steady_set_past_the_cap_is_never_rebuilt() {
        // 300 tiles wanted, 150 by each of two players: more than MAX_HELD_TILES
        let mut a = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        let mut b = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        a.wanted = (0..150).map(|n| Want { key: [n, 0, 0], depth: 9, dist: n as i64 }).collect();
        b.wanted = (0..150).map(|n| Want { key: [n, 0, 1], depth: 9, dist: n as i64 }).collect();
        let interests = [&a, &b];
        let mut field = FarField::default();
        // the first pass: one build a tick, so 300 ticks
        for _ in 0..300 {
            run_tick(&mut field, &interests);
        }
        assert_eq!(field.builds, 300, "the first pass builds each wanted tile once");
        assert_eq!(field.tiles.len(), 300, "past the old cap, none of them was dropped");
        for _ in 0..20 {
            run_tick(&mut field, &interests);
        }
        assert_eq!(field.builds, 300, "the steady state builds nothing");
        assert_eq!(field.tiles.len(), 300);
    }

    #[test]
    fn a_tile_used_in_this_tick_or_the_last_is_not_evicted() {
        let mut field = FarField::default();
        let classes = Classes::all_solid();
        for n in 0..MAX_HELD_TILES as i32 {
            field.ensure([n, 0, 0], |_| None, ys(), &classes, 10);
        }
        // all were used in tick 10, so the field grows past its cap rather than drop one
        field.ensure([1000, 0, 0], |_| None, ys(), &classes, 10);
        assert_eq!(field.tiles.len(), MAX_HELD_TILES + 1);
        // in tick 12 the tiles of tick 10 are stale, so one goes to make room
        field.ensure([1001, 0, 0], |_| None, ys(), &classes, 12);
        assert_eq!(field.tiles.len(), MAX_HELD_TILES + 1);
        assert!(field.holds([1001, 0, 0]));
    }

    #[test]
    fn touch_marks_a_held_tile_only() {
        let mut field = FarField::default();
        assert!(!field.touch([0, 0, 0], 5), "not held: nothing to touch");
        field.ensure([0, 0, 0], |_| None, ys(), &Classes::all_solid(), 1);
        assert!(field.touch([0, 0, 0], 5));
        assert_eq!(field.tiles[&[0, 0, 0]].last_used, 5);
    }

    #[test]
    fn the_build_goes_to_the_nearest_missing_tile_and_ties_rotate() {
        let mut a = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        let mut b = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        a.wanted = vec![Want { key: [0, 0, 0], depth: 9, dist: 0 }, Want { key: [5, 0, 0], depth: 9, dist: 5 }];
        b.wanted = vec![Want { key: [0, 0, 1], depth: 9, dist: 0 }, Want { key: [3, 0, 0], depth: 9, dist: 3 }];
        let mut field = FarField::default();
        assert_eq!(pick_build(&[&a, &b], &field, 0), Some([0, 0, 0]), "a tie goes to the first from 0");
        assert_eq!(pick_build(&[&a, &b], &field, 1), Some([0, 0, 1]), "and to the first from 1");
        field.ensure([0, 0, 0], |_| None, ys(), &Classes::all_solid(), 0);
        assert_eq!(pick_build(&[&a, &b], &field, 0), Some([0, 0, 1]));
        field.ensure([0, 0, 1], |_| None, ys(), &Classes::all_solid(), 0);
        assert_eq!(pick_build(&[&a, &b], &field, 0), Some([3, 0, 0]), "nearest across players");
        assert_eq!(pick_build(&[], &field, 0), None);
    }

    #[test]
    fn a_slow_build_skips_the_next_tick() {
        let mut field = FarField::default();
        assert!(field.may_build());
        field.note_build(SLOW_BUILD + Duration::from_millis(1));
        assert!(!field.may_build(), "the tick after a slow build builds nothing");
        assert!(field.may_build());
        field.note_build(Duration::from_millis(3));
        assert!(field.may_build());
    }

    #[test]
    fn a_tile_an_edit_empties_is_sent_empty_once() {
        // a leaf is 2 blocks across and shows only when at least half its blocks are solid, so
        // fill a whole one (the cells 0..2 in each axis) and empty it again
        let leaf: Vec<Cell> = (0..2).flat_map(|x| (0..2).flat_map(move |y| (0..2).map(move |z| [x, y, z]))).collect();
        let mut w = World::new(BOUNDS, 4);
        let mut c = Chunk::default();
        for cell in &leaf {
            c.set(*cell, 1);
        }
        w.put_chunk(ChunkKey([0, 0, 0]), c);
        let classes = Classes::all_solid();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        let mut i = FarInterest::new(view([0, 0, 0], 8, 1), LIMITS, BOUNDS);
        assert_eq!(i.take_paced(10.0, 0.0, &mut field).len(), 1, "the block is sent");
        for cell in &leaf {
            w.set(*cell, 0);
            field.edit(*cell, |c| w.get(c), &classes, 1.0);
        }
        assert!(field.is_empty_tile([0, 0, 0]), "premise: the edit emptied the tile");
        assert!(i.take_paced(10.0, 2.0, &mut field).is_empty(), "within the rebuild delay");
        let sent = i.take_paced(10.0, 4.0, &mut field);
        assert_eq!(sent.len(), 1, "the emptied tile is sent");
        assert_eq!(sent[0].0, [0, 0, 0]);
        assert!(Tile::decode([0, 0, 0], &sent[0].2, 4).unwrap().is_empty(), "as an empty tile");
        assert!(i.take_paced(10.0, 10.0, &mut field).is_empty(), "and not again");
    }

    #[test]
    fn an_empty_tile_never_sent_is_not_sent_when_it_changes() {
        // a tile that was never sent (air) and is edited while empty: nothing goes out
        let mut w = World::new(BOUNDS, 4);
        w.put_chunk(ChunkKey([0, 0, 0]), flat_chunk(ChunkKey([0, 0, 0])));
        let classes = Classes::all_solid();
        let mut field = FarField::default();
        build(&mut field, &w, [0, 0, 0], 0);
        build(&mut field, &w, [1, 0, 0], 0);
        // four rings: tile [1,0,0] is 1024 blocks off, which is level 4
        let mut i = FarInterest::new(view([0, 0, 0], 8, 4), LIMITS, BOUNDS);
        assert!(i.wanted.iter().any(|w| w.key == [1, 0, 0]), "premise: the air tile is wanted");
        // the first take counts the air as sent
        let first = i.take_paced(100.0, 0.0, &mut field);
        assert!(first.iter().all(|(k, _, _)| *k != [1, 0, 0]));
        // an edit into the air tile (a held tile) makes it non-empty, then empty again, later
        w.set([1024, 0, 0], 1);
        field.edit([1024, 0, 0], |c| w.get(c), &classes, 1.0);
        w.set([1024, 0, 0], 0);
        field.edit([1024, 0, 0], |c| w.get(c), &classes, 1.0);
        assert!(field.is_empty_tile([1, 0, 0]), "premise: back to air");
        assert!(i.take_paced(100.0, 10.0, &mut field).iter().all(|(k, _, _)| *k != [1, 0, 0]), "never sent, so not sent empty");
    }
}
