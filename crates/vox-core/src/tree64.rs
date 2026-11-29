//! The far field's 64-tree for the GPU (docs/design/tree64.md): the far octree (`octree.rs`)
//! cut into 4 × 4 × 4 nodes, built on the client for the roots near the camera. This module
//! builds it, looks cells up in it (the same read the shader does), walks a ray through it
//! ([`Tree64::cast`], the f64 reference; [`Tree64::cast_view`], the f32 root-local walk the shader
//! runs) and writes the buffer.
//!
//! Why 4 × 4 × 4: one node is two octree levels, so the tree is half as deep. A node's children
//! sit in one run of the node array, so the shader finds child `i` with a popcount of its mask.
//! Octree nodes that are one block throughout stay one node (`mask` 0, `block` set), as in the
//! octree, so a flat plain is a few entries.
//!
//! The octree is read through [`Cover`]: what an octree position holds, with the rules the
//! octree's own lookups use. A tile cut at a shallow depth, and a node with no children and a
//! block, are solid throughout, so their children are solid too.

use crate::octree::{MAX_TILE_KEY, Tile, TileKey};
use std::collections::BTreeMap;

/// "RT46" as a little-endian u32: word 0 of the buffer.
pub const MAGIC: u32 = 0x3634_5452;
/// The buffer's layout version: word 1.
pub const VERSION: u32 = 1;
/// The most roots in the grid (its three sizes multiplied).
pub const MAX_ROOTS: usize = 4096;
/// The grid entry of a root that is not in the tree.
pub const NO_ROOT: u32 = u32::MAX;

/// A root's side in cells (0.5 m each): 512 m.
const ROOT_CELLS: i64 = 1024;
/// The header's words, before the root grid.
const HEADER_WORDS: usize = 12;
/// Candidate roots are those in a box this many roots a side, centred on the camera's root.
/// The grid can hold at most this many per axis, so it stays within [`MAX_ROOTS`].
const BOX_ROOTS: i64 = 16;
/// The largest buffer [`Tree64::build`] makes, whatever `cap_bytes` says: indices stay well
/// inside u32.
const MAX_CAP_BYTES: usize = 1 << 30;
/// The level whose children are cells (2 m nodes; their children are 0.5 m cells).
const CELL_LEVEL: u8 = 4;
/// The octree's finest depth (cells).
const CELL_DEPTH: u8 = 9;
/// Root keys beyond this have no tile (the tile keys stop at `MAX_TILE_KEY`), so they are not
/// candidates. It keeps the cube arithmetic far from i64's ends.
const ROOT_KEY_LIMIT: u64 = (MAX_TILE_KEY as u64) / 2 + 1;

/// A read-only 64-tree of the far field: a grid of roots, each a node of 4 × 4 × 4 children.
/// See [`Tree64::build`] and [`Tree64::to_words`].
#[derive(Clone, Debug, Default)]
pub struct Tree64 {
    /// The first root key on each axis (a root key is a cell position div 1024).
    origin: [i32; 3],
    /// The grid's size in roots.
    dims: [usize; 3],
    /// `dims` entries, x fastest: a node index, or [`NO_ROOT`].
    grid: Vec<u32>,
    /// `[mask_lo, mask_hi, base, block]` for each node. See `docs/design/tree64.md`.
    nodes: Vec<[u32; 4]>,
    /// Cell blocks, two u16 per word (low half first). Each level-4 node's run starts at a word.
    leaves: Vec<u32>,
}

/// What a build made, and what it could not fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildReport {
    /// Roots in the tree.
    pub roots: usize,
    /// Roots that had content but were not built, because the byte cap was reached.
    pub left_out: usize,
    /// Nodes in the tree.
    pub nodes: usize,
    /// The buffer's size in bytes (what [`Tree64::to_words`] makes).
    pub bytes: usize,
}

/// What an octree position holds, as the 64-tree reads it.
#[derive(Clone, Copy)]
enum Cover<'a> {
    /// No block here.
    Air,
    /// One block throughout (a pruned node, or a cell): nothing to descend into.
    Solid(u16),
    /// An octree node with children, at its depth.
    Node(&'a Tile, u32, u8),
}

/// What the octree node `id` at `depth` holds. A node with no children and a block is solid
/// throughout; a cell (depth 9) is its block, whatever its mask.
fn node_cover(tile: &Tile, id: u32, depth: u8) -> Cover<'_> {
    let (block, mask, _) = tile.node_at(id);
    if depth == CELL_DEPTH || mask == 0 {
        if block == 0 { Cover::Air } else { Cover::Solid(block) }
    } else {
        Cover::Node(tile, id, depth)
    }
}

/// The cover of child `i` (0..8) of a cover, in octree child order (bit 0 is x).
fn child_cover(parent: Cover<'_>, i: usize) -> Cover<'_> {
    match parent {
        Cover::Air => Cover::Air,
        Cover::Solid(b) => Cover::Solid(b),
        Cover::Node(tile, id, depth) => {
            let (_, mask, kids) = tile.node_at(id);
            if mask & (1u8 << i) == 0 {
                Cover::Air
            } else {
                node_cover(tile, kids[i], depth + 1)
            }
        }
    }
}

/// The 4 × 4 × 4 index of grandchild `k` (in octree order) under child `j`: the high bit of each
/// axis comes from `j`, the low bit from `k`.
fn grand_index(j: usize, k: usize) -> usize {
    let x = 2 * (j & 1) + (k & 1);
    let y = 2 * ((j >> 1) & 1) + ((k >> 1) & 1);
    let z = 2 * ((j >> 2) & 1) + ((k >> 2) & 1);
    x + 4 * y + 16 * z
}

/// The 64 children of a node, given as the octree node two depths down from it, in 4 × 4 × 4
/// order. A node at level `L` (octree depth `2L - 1`) has these.
fn grandchildren(cover: Cover<'_>) -> [Cover<'_>; 64] {
    let mut out = [Cover::Air; 64];
    for j in 0..8 {
        let child = child_cover(cover, j);
        for k in 0..8 {
            out[grand_index(j, k)] = child_cover(child, k);
        }
    }
    out
}

/// The tile key of tile `t` (0 or 1 per axis) in root `r`: the root's tiles are `2r + t`. `None`
/// past the keys a tile can have.
fn tile_key(r: [i64; 3], t: [i64; 3]) -> Option<TileKey> {
    let limit = i64::from(MAX_TILE_KEY);
    let mut key = [0i32; 3];
    for (k, (&r, &t)) in key.iter_mut().zip(r.iter().zip(t.iter())) {
        let v = r.checked_mul(2)?.checked_add(t)?;
        if v.abs() > limit {
            return None;
        }
        *k = v as i32;
    }
    Some(key)
}

/// The 64 children of root `r`: the depth-1 nodes of its eight tiles, each tile's 2 × 2 × 2 of
/// them placed at `2t + s` on each axis (the root's 4 × 4 × 4).
fn root_children<'a, F>(r: [i64; 3], tile: &F) -> [Cover<'a>; 64]
where
    F: Fn(TileKey) -> Option<&'a Tile>,
{
    let mut out = [Cover::Air; 64];
    for t in 0..8usize {
        let t3 = [(t & 1) as i64, ((t >> 1) & 1) as i64, ((t >> 2) & 1) as i64];
        let Some(key) = tile_key(r, t3) else { continue };
        let Some(found) = tile(key) else { continue };
        let root_cover = match found.root_id() {
            None => Cover::Air,
            Some(id) => node_cover(found, id, 0),
        };
        for s in 0..8usize {
            let x = 2 * t3[0] as usize + (s & 1);
            let y = 2 * t3[1] as usize + ((s >> 1) & 1);
            let z = 2 * t3[2] as usize + ((s >> 2) & 1);
            out[x + 4 * y + 16 * z] = child_cover(root_cover, s);
        }
    }
    out
}

/// The block a root or a 64-node stands for when its children are not alike: the commonest
/// block among the children that have one, a tie going to the lowest id. Air does not count.
fn commonest(kids: &[Cover<'_>; 64]) -> u16 {
    let mut count: BTreeMap<u16, usize> = BTreeMap::new();
    for kid in kids {
        let block = match *kid {
            Cover::Air => 0,
            Cover::Solid(b) => b,
            Cover::Node(tile, id, _) => tile.node_at(id).0,
        };
        if block != 0 {
            *count.entry(block).or_default() += 1;
        }
    }
    // BTreeMap walks the ids in order and only a larger count replaces the best, so a tie keeps
    // the lower id.
    let mut best = (0usize, 0u16);
    for (&block, &n) in &count {
        if n > best.0 {
            best = (n, block);
        }
    }
    best.1
}

/// The block all 64 children share, when every one is solid and they are alike.
fn uniform(kids: &[Cover<'_>; 64]) -> Option<u16> {
    let Cover::Solid(first) = kids[0] else { return None };
    kids.iter()
        .all(|k| matches!(k, Cover::Solid(b) if *b == first))
        .then_some(first)
}

/// Whether anything is in this cover: a solid block, or a node with a solid cell under it.
fn occupied(cover: Cover<'_>) -> bool {
    match cover {
        Cover::Air => false,
        Cover::Solid(_) => true,
        Cover::Node(..) => (0..8).any(|i| occupied(child_cover(cover, i))),
    }
}

/// The squared distance (cells) from `cell` to root `r`'s cube, each axis clipped to `reach + 1`
/// so the sum cannot overflow. `r` must be a valid root key (see [`ROOT_KEY_LIMIT`]).
fn root_distance2(cell: [i64; 3], r: [i64; 3], reach: i64) -> i64 {
    let mut sum = 0i64;
    for (&c, &k) in cell.iter().zip(r.iter()) {
        let lo = k * ROOT_CELLS;
        let hi = lo + ROOT_CELLS;
        let d = if c < lo {
            lo.saturating_sub(c)
        } else if c >= hi {
            c.saturating_sub(hi - 1)
        } else {
            0
        };
        let d = d.min(reach + 1);
        sum += d * d;
    }
    sum
}

/// The grid index of root `rel` (relative to the grid's origin) in a grid of `dims`.
fn grid_index(dims: [usize; 3], rel: [usize; 3]) -> usize {
    rel[0] + dims[0] * (rel[1] + dims[1] * rel[2])
}

impl Tree64 {
    /// Builds the tree for the roots within `reach_cells` of `camera_cell` (cells, 0.5 m), from
    /// the tiles `tile(key)` returns. Roots are taken nearest the camera first, only those with
    /// `y_roots.0 ..= y_roots.1` on y, and only while the buffer stays within `cap_bytes` (at most
    /// 1 GiB, whatever is asked). A root that would pass the cap stops the build; the roots left
    /// with content are counted in `left_out`. A cap below 48 bytes (the header alone) cannot be
    /// honoured: nothing is built, every root with content is counted in `left_out`, and the
    /// empty tree's [`Tree64::to_words`] is still 48 bytes.
    ///
    /// Candidates are the roots in a box of 16 × 16 × 16 around the camera's root, so the grid is
    /// at most 16 roots a side (8 km), however large `reach_cells` is. A tile's root is built
    /// whole before the cap is checked, so a very large tile costs its size once.
    pub fn build<'a>(
        camera_cell: [i64; 3],
        reach_cells: i64,
        y_roots: (i32, i32),
        tile: impl Fn(TileKey) -> Option<&'a Tile>,
        cap_bytes: usize,
    ) -> (Tree64, BuildReport) {
        let cap = cap_bytes.min(MAX_CAP_BYTES);
        let reach = reach_cells.clamp(0, 1 << 30);
        let camera_root = camera_cell.map(|c| c.div_euclid(ROOT_CELLS));
        let half = BOX_ROOTS / 2;
        let mut cands: Vec<(i64, [i64; 3])> = Vec::new();
        for dz in -half..half {
            for dy in -half..half {
                for dx in -half..half {
                    let r = [
                        camera_root[0].saturating_add(dx),
                        camera_root[1].saturating_add(dy),
                        camera_root[2].saturating_add(dz),
                    ];
                    if r.iter().any(|v| v.unsigned_abs() > ROOT_KEY_LIMIT) {
                        continue;
                    }
                    if r[1] < i64::from(y_roots.0) || r[1] > i64::from(y_roots.1) {
                        continue;
                    }
                    let d2 = root_distance2(camera_cell, r, reach);
                    if d2 <= reach * reach {
                        cands.push((d2, r));
                    }
                }
            }
        }
        cands.sort_unstable();

        let mut tree = Tree64::default();
        let mut accepted: Vec<([i64; 3], u32)> = Vec::new();
        // The grid's box so far: the first and last root key on each axis.
        let mut bbox: Option<([i64; 3], [i64; 3])> = None;
        let mut left_out = 0usize;
        // The header alone is 48 bytes, so a smaller cap starts the build already stopped.
        let mut stopped = cap < 4 * HEADER_WORDS;
        for &(_, r) in &cands {
            let kids = root_children(r, &tile);
            if !kids.iter().any(|&k| occupied(k)) {
                continue;
            }
            if stopped {
                left_out += 1;
                continue;
            }
            let before = (tree.nodes.len(), tree.leaves.len());
            let slot = tree.emit_root(kids);
            let new_box = match bbox {
                None => (r, r),
                Some((lo, hi)) => (
                    [0, 1, 2].map(|a| lo[a].min(r[a])),
                    [0, 1, 2].map(|a| hi[a].max(r[a])),
                ),
            };
            let dims = box_dims(new_box);
            let words = HEADER_WORDS + dims.iter().product::<usize>() + 4 * tree.nodes.len() + tree.leaves.len();
            if words.saturating_mul(4) > cap {
                tree.nodes.truncate(before.0);
                tree.leaves.truncate(before.1);
                left_out += 1;
                stopped = true;
                continue;
            }
            bbox = Some(new_box);
            accepted.push((r, slot));
        }

        if let Some((lo, hi)) = bbox {
            let dims = box_dims((lo, hi));
            tree.origin = lo.map(|v| v as i32);
            tree.dims = dims;
            tree.grid = vec![NO_ROOT; dims.iter().product::<usize>()];
            for (r, slot) in &accepted {
                let rel = [0, 1, 2].map(|a| (r[a] - lo[a]) as usize);
                tree.grid[grid_index(dims, rel)] = *slot;
            }
        }
        let report = BuildReport {
            roots: accepted.len(),
            left_out,
            nodes: tree.node_count(),
            bytes: tree.byte_size(),
        };
        (tree, report)
    }

    /// Writes one root (its 64 children are `kids`) and everything under it. Returns its node
    /// index.
    fn emit_root(&mut self, kids: [Cover<'_>; 64]) -> u32 {
        let slot = self.nodes.len();
        self.nodes.push([0; 4]);
        let block = commonest(&kids);
        self.emit_kids(0, kids, block, slot);
        slot as u32
    }

    /// Writes the node at `level` whose cover is `cover` (occupied) into `nodes[slot]`, and the
    /// nodes under it.
    fn emit(&mut self, level: u8, cover: Cover<'_>, slot: usize) {
        match cover {
            Cover::Air => self.nodes[slot] = [0; 4],
            Cover::Solid(b) => self.nodes[slot] = [0, 0, 0, u32::from(b)],
            Cover::Node(tile, id, _) => {
                let (block, _, _) = tile.node_at(id);
                let kids = grandchildren(cover);
                self.emit_kids(level, kids, block, slot);
            }
        }
    }

    /// Writes a node from its 64 children. Uniform solid children make it solid (mask 0). A
    /// level-4 node stores its solid cells in `leaves`. Any other node reserves one run in
    /// `nodes` for its occupied children, so they sit side by side, then writes each child.
    fn emit_kids(&mut self, level: u8, kids: [Cover<'_>; 64], block: u16, slot: usize) {
        if let Some(b) = uniform(&kids) {
            self.nodes[slot] = [0, 0, 0, u32::from(b)];
            return;
        }
        if !kids.iter().any(|&k| occupied(k)) {
            // Never asked for by the callers (they check first); an air entry keeps the tree
            // well formed if one is.
            self.nodes[slot] = [0; 4];
            return;
        }
        if level == CELL_LEVEL {
            let base = self.leaves.len();
            let mut mask = 0u64;
            let mut count = 0usize;
            for (i, kid) in kids.iter().enumerate() {
                if let Cover::Solid(b) = *kid {
                    mask |= 1 << i;
                    if count & 1 == 0 {
                        self.leaves.push(u32::from(b));
                    } else if let Some(word) = self.leaves.last_mut() {
                        *word |= u32::from(b) << 16;
                    }
                    count += 1;
                }
            }
            self.nodes[slot] = [mask as u32, (mask >> 32) as u32, base as u32, u32::from(block)];
            return;
        }
        let present: Vec<usize> = (0..64).filter(|&i| occupied(kids[i])).collect();
        let base = self.nodes.len();
        self.nodes.resize(base + present.len(), [0; 4]);
        let mask = present.iter().fold(0u64, |m, &i| m | (1 << i));
        self.nodes[slot] = [mask as u32, (mask >> 32) as u32, base as u32, u32::from(block)];
        for (k, &i) in present.iter().enumerate() {
            self.emit(level + 1, kids[i], base + k);
        }
    }

    /// The block of the cell that holds `cell` (cells, 0.5 m), as the smallest node holding it
    /// has it: a solid node's block, or a cell's. 0 for air, a missing root, or a cell outside
    /// the grid. The shader reads the same nodes.
    pub fn lookup(&self, cell: [i64; 3]) -> u16 {
        let key = cell.map(|c| c.div_euclid(ROOT_CELLS));
        let rel = [0, 1, 2].map(|a| key[a] - i64::from(self.origin[a]));
        if (0..3).any(|a| rel[a] < 0 || rel[a] >= self.dims[a] as i64) {
            return 0;
        }
        let Some(&root) = self.grid.get(grid_index(self.dims, rel.map(|v| v as usize))) else {
            return 0;
        };
        if root == NO_ROOT {
            return 0;
        }
        // The cell's place inside its root, in cells (0 .. 1024 on each axis).
        let local = [0, 1, 2].map(|a| (cell[a] - key[a] * ROOT_CELLS) as usize);
        let mut n = root as usize;
        let mut side = ROOT_CELLS as usize;
        for level in 0..=CELL_LEVEL {
            let Some(&[lo, hi, base, block]) = self.nodes.get(n) else {
                return 0;
            };
            let mask = u64::from(lo) | (u64::from(hi) << 32);
            if mask == 0 {
                return block as u16;
            }
            let child_side = side / 4;
            let at = [0, 1, 2].map(|a| (local[a] / child_side) % 4);
            let bit = at[0] + 4 * at[1] + 16 * at[2];
            if mask & (1u64 << bit) == 0 {
                return 0;
            }
            let below = (mask & ((1u64 << bit) - 1)).count_ones() as usize;
            if level == CELL_LEVEL {
                // A level-4 node's base is a word in `leaves`; its j-th cell is half-word 2*base+j.
                let half = 2 * u64::from(base) + below as u64;
                let Some(&word) = self.leaves.get((half / 2) as usize) else {
                    return 0;
                };
                return ((word >> (16 * (half % 2) as u32)) & 0xFFFF) as u16;
            }
            let Some(next) = (base as usize).checked_add(below) else {
                return 0;
            };
            n = next;
            side = child_side;
        }
        0
    }

    /// The buffer (docs/design/tree64.md, "The buffer"): header, root grid, nodes, leaves.
    pub fn to_words(&self) -> Vec<u32> {
        let nodes_at = HEADER_WORDS + self.grid.len();
        let leaves_at = nodes_at + 4 * self.nodes.len();
        let total = leaves_at + self.leaves.len();
        let mut w = Vec::with_capacity(total);
        w.extend([
            MAGIC,
            VERSION,
            self.dims[0] as u32,
            self.dims[1] as u32,
            self.dims[2] as u32,
            self.origin[0] as u32,
            self.origin[1] as u32,
            self.origin[2] as u32,
            nodes_at as u32,
            leaves_at as u32,
            total as u32,
            self.nodes.len() as u32,
        ]);
        w.extend_from_slice(&self.grid);
        for node in &self.nodes {
            w.extend_from_slice(node);
        }
        w.extend_from_slice(&self.leaves);
        w
    }

    /// The buffer's size in bytes: what [`Tree64::to_words`] makes, without making it.
    pub fn byte_size(&self) -> usize {
        4 * (HEADER_WORDS + self.grid.len() + 4 * self.nodes.len() + self.leaves.len())
    }

    /// Nodes in the tree (roots included, solid ones too).
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

/// A root's side in metres.
const ROOT_M: f64 = 512.0;
/// The most frames a walk keeps: the root and the levels 1 to 4, one each. A level-4 node's
/// children are cells, so it never pushes.
const MAX_FRAMES: usize = 6;

/// The first solid thing a ray meets, as [`Tree64::cast`] reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Distance along the ray, in metres (`cast` normalises the direction first).
    pub t: f64,
    /// The block: a cell's, or a node's representative when the ray stopped at a node.
    pub block: u16,
    /// The face the ray entered through: 0 x, 1 y, 2 z.
    pub axis: u8,
    /// The face's outward normal along `axis`: -1 when the ray came in through the low face,
    /// +1 through the high one.
    pub sign: i8,
    /// The node level that gave the block (0 root .. 4), or 5 for a 0.5 m cell.
    pub level: u8,
    /// DDA steps taken up to and including this hit.
    pub steps: u32,
}

/// A ray, in metres. `d` has unit length, so a `t` is a distance.
#[derive(Clone, Copy)]
struct Ray {
    o: [f64; 3],
    d: [f64; 3],
}

/// A cube: its lowest corner and side, in metres.
#[derive(Clone, Copy)]
struct Cube {
    lo: [f64; 3],
    side: f64,
}

/// The ray's walk through the cubes of one lattice (a node's 4 × 4 × 4 children, or the grid of
/// roots): the cube it is in, and when it crosses into the next. An axis the ray does not move
/// along never steps and its crossing time is infinite, so a zero component never divides.
#[derive(Clone, Copy, Default)]
struct Dda {
    /// The lattice's lowest corner and cube side (metres).
    lo: [f64; 3],
    cs: f64,
    /// Cubes per axis. The walk is outside the lattice once `at` leaves 0..n.
    n: [i32; 3],
    /// The cube the ray is in, and its step on each axis (-1, 0 or +1).
    at: [i32; 3],
    step: [i32; 3],
    /// Per axis: the t at which the ray crosses the cube's next boundary there, and the t
    /// between two such crossings.
    tmax: [f64; 3],
    tdelta: [f64; 3],
    /// The t at which the ray entered the current cube, and the face it came through: (axis,
    /// sign of the face normal).
    t_in: f64,
    face: (u8, i8),
}

impl Dda {
    /// The walk for the cube the ray is in at `t` (metres).
    fn new(ray: &Ray, lo: [f64; 3], cs: f64, n: [i32; 3], t: f64) -> Dda {
        // Cells are half-open, [c, c + 1). A ray moving down an axis from exactly a boundary is
        // in the cube below it, so that axis rounds up and takes one less.
        let at = [0, 1, 2].map(|a| {
            let u = (ray.o[a] + ray.d[a] * t - lo[a]) / cs;
            let c = if ray.d[a] < 0.0 { u.ceil() - 1.0 } else { u.floor() };
            (c as i32).clamp(0, n[a] - 1)
        });
        let step = ray.d.map(|d| {
            if d > 0.0 {
                1
            } else if d < 0.0 {
                -1
            } else {
                0
            }
        });
        // The boundary the ray moves towards, on each axis.
        let edge = [0, 1, 2].map(|a| lo[a] + f64::from(at[a] + step[a].max(0)) * cs);
        let tmax = [0, 1, 2].map(|a| {
            if step[a] == 0 { f64::INFINITY } else { (edge[a] - ray.o[a]) / ray.d[a] }
        });
        let tdelta = [0, 1, 2].map(|a| {
            if step[a] == 0 { f64::INFINITY } else { cs / ray.d[a].abs() }
        });
        // The face the ray came in through: the axis whose entry plane is the latest. That plane
        // is one `tdelta` before the boundary the ray is moving towards.
        let near = [0, 1, 2].map(|a| {
            if step[a] == 0 { f64::NEG_INFINITY } else { tmax[a] - tdelta[a] }
        });
        let axis = (1..3).fold(0, |best, a| if near[a] > near[best] { a } else { best });
        Dda {
            lo,
            cs,
            n,
            at,
            step,
            tmax,
            tdelta,
            t_in: t,
            face: (axis as u8, -(step[axis] as i8)),
        }
    }

    /// The t at which the ray leaves the current cube.
    fn exit(&self) -> f64 {
        self.tmax[0].min(self.tmax[1]).min(self.tmax[2])
    }

    /// Steps into the next cube along the ray. False when that cube is outside the lattice.
    fn advance(&mut self) -> bool {
        let a = (1..3).fold(0, |best, k| if self.tmax[k] < self.tmax[best] { k } else { best });
        // Only reached with every crossing infinite, which a non-zero direction does not give.
        // Refusing keeps the walk finite whatever the input.
        if self.step[a] == 0 {
            return false;
        }
        self.t_in = self.tmax[a];
        self.at[a] += self.step[a];
        self.face = (a as u8, -(self.step[a] as i8));
        self.tmax[a] += self.tdelta[a];
        (0..self.n[a]).contains(&self.at[a])
    }
}

/// The t range over which the ray is inside the box `[lo, hi)` (metres). `t0` can be negative
/// (the origin is inside), so callers clip it. None when the ray misses the box.
fn slab(ray: &Ray, lo: [f64; 3], hi: [f64; 3]) -> Option<(f64, f64)> {
    let mut t0 = f64::NEG_INFINITY;
    let mut t1 = f64::INFINITY;
    for a in 0..3 {
        let d = ray.d[a];
        if d == 0.0 {
            // Half-open, like the cells: a ray on the high face is outside.
            if ray.o[a] < lo[a] || ray.o[a] >= hi[a] {
                return None;
            }
            continue;
        }
        let ta = (lo[a] - ray.o[a]) / d;
        let tb = (hi[a] - ray.o[a]) / d;
        t0 = t0.max(ta.min(tb));
        t1 = t1.min(ta.max(tb));
    }
    (t0 <= t1).then_some((t0, t1))
}

/// One node a walk is inside: its level, its children's mask and base (see the format), the walk
/// through its children, and where the ray leaves it.
#[derive(Clone, Copy, Default)]
struct Frame {
    level: u8,
    mask: u64,
    base: u32,
    dda: Dda,
    t_out: f64,
}

/// What one `cast` looks for, and the steps it has spent.
struct Query {
    ray: Ray,
    footprint: f64,
    max_steps: u32,
    steps: u32,
}

impl Query {
    /// Counts one DDA step. False once the budget is spent.
    fn spend(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        self.steps <= self.max_steps
    }
}

/// How a walk through one root ended.
enum Walk {
    Hit(Hit),
    /// The ray passes the root with no hit.
    Miss,
    /// The step budget ran out.
    Spent,
}

impl Tree64 {
    /// The first solid thing along the ray from `origin` in direction `dir`, up to `max_t`
    /// metres, or None.
    ///
    /// Metres: a cell is 0.5 m, a root 512 m. `dir` need not be unit length: it is normalised,
    /// so `t` is a distance. The shader runs the same walk in f32 with camera-relative
    /// coordinates; this is f64, so the tests can hold it to the cells.
    ///
    /// A node is taken whole, without going down, when its side is at most `t * footprint` (its
    /// side in metres; `footprint` is metres per metre of distance, the pixel angle times the
    /// size of a pixel). 0 always goes down to the cells. `max_steps` bounds the DDA steps over
    /// all levels: past it the answer is None.
    pub fn cast(
        &self,
        origin: [f64; 3],
        dir: [f64; 3],
        max_t: f64,
        footprint: f64,
        max_steps: u32,
    ) -> Option<Hit> {
        if self.grid.is_empty()
            || max_t.is_nan()
            || max_t < 0.0
            || !origin.iter().chain(dir.iter()).all(|v| v.is_finite())
        {
            return None;
        }
        let len = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
        if len == 0.0 || !len.is_finite() {
            return None;
        }
        let ray = Ray {
            o: origin,
            d: dir.map(|v| v / len),
        };
        let footprint = if footprint.is_finite() && footprint > 0.0 { footprint } else { 0.0 };

        // The grid's box, and the part of the ray inside it, from the origin on.
        let lo = self.origin.map(|o| f64::from(o) * ROOT_M);
        let hi = [0, 1, 2].map(|a| lo[a] + self.dims[a] as f64 * ROOT_M);
        let (g0, g1) = slab(&ray, lo, hi)?;
        let t_start = g0.max(0.0);
        let t_end = g1.min(max_t);
        if t_start > t_end {
            return None;
        }

        let mut grid = Dda::new(&ray, lo, ROOT_M, self.dims.map(|d| d as i32), t_start);
        let mut q = Query {
            ray,
            footprint,
            max_steps,
            steps: 0,
        };
        loop {
            let rel = grid.at.map(|v| v as usize);
            let root = self.grid.get(grid_index(self.dims, rel)).copied().unwrap_or(NO_ROOT);
            if root != NO_ROOT {
                let cube = Cube {
                    lo: [0, 1, 2].map(|a| lo[a] + f64::from(grid.at[a]) * ROOT_M),
                    side: ROOT_M,
                };
                match self.walk(&mut q, root, cube, (grid.t_in, grid.exit().min(t_end))) {
                    Walk::Hit(hit) => return Some(hit),
                    Walk::Spent => return None,
                    Walk::Miss => {}
                }
            }
            if grid.exit() > t_end || !q.spend() || !grid.advance() {
                return None;
            }
        }
    }

    /// The frame for `node`, a node at `level` whose cube is `cube`, for the ray's t in
    /// `(t_lo, t_hi)`: the part of that range inside the cube, and the walk through its children
    /// from where the ray enters. None when the ray misses the cube.
    fn frame(
        &self,
        ray: &Ray,
        node: u32,
        level: u8,
        cube: Cube,
        (t_lo, t_hi): (f64, f64),
    ) -> Option<Frame> {
        let [mask_lo, mask_hi, base, _] = *self.nodes.get(node as usize)?;
        let hi = cube.lo.map(|v| v + cube.side);
        let (t0, t1) = slab(ray, cube.lo, hi)?;
        let t_in = t_lo.max(t0);
        let t_out = t_hi.min(t1);
        if t_in > t_out {
            return None;
        }
        Some(Frame {
            level,
            mask: u64::from(mask_lo) | (u64::from(mask_hi) << 32),
            base,
            dda: Dda::new(ray, cube.lo, cube.side / 4.0, [4; 3], t_in),
            t_out,
        })
    }

    /// Walks the root `root` (cube `cube`) for the ray's t in `(t_lo, t_hi)`. Iterative: `stack`
    /// holds the frames from the root down, one per level, so the walk never recurses.
    fn walk(&self, q: &mut Query, root: u32, cube: Cube, (t_lo, t_hi): (f64, f64)) -> Walk {
        // A root with no children and a block is solid throughout: the ray is in it from t_lo.
        // Its face is the one the cube was entered through, as a node's would be.
        let Some(&[mask_lo, mask_hi, _, root_block]) = self.nodes.get(root as usize) else {
            return Walk::Miss;
        };
        if mask_lo == 0 && mask_hi == 0 {
            if root_block == 0 {
                return Walk::Miss;
            }
            let (axis, sign) = Dda::new(&q.ray, cube.lo, cube.side, [1; 3], t_lo).face;
            return Walk::Hit(Hit {
                t: t_lo,
                block: root_block as u16,
                axis,
                sign,
                level: 0,
                steps: q.steps,
            });
        }
        let mut stack = [Frame::default(); MAX_FRAMES];
        let Some(first) = self.frame(&q.ray, root, 0, cube, (t_lo, t_hi)) else {
            return Walk::Miss;
        };
        stack[0] = first;
        let mut depth = 1;
        // Whether the top frame's walk must step on before its current child is looked at.
        let mut advance = false;
        loop {
            if advance {
                let top = &mut stack[depth - 1];
                if top.dda.exit() > top.t_out || !top.dda.advance() {
                    // The ray leaves this node, so the parent's current child is done.
                    depth -= 1;
                    if depth == 0 {
                        return Walk::Miss;
                    }
                    continue;
                }
                advance = false;
            }

            let f = stack[depth - 1];
            let dda = f.dda;
            let t = dda.t_in;
            if t > f.t_out {
                advance = true;
                continue;
            }
            if !q.spend() {
                return Walk::Spent;
            }
            let at = dda.at;
            let bit = (at[0] + 4 * at[1] + 16 * at[2]) as u32;
            if f.mask & (1u64 << bit) == 0 {
                advance = true;
                continue;
            }
            // The child's index in the array: the children that exist sit side by side, in order.
            let below = (f.mask & ((1u64 << bit) - 1)).count_ones();
            let (axis, sign) = dda.face;

            if f.level == CELL_LEVEL {
                // A level-4 node's base is a word in `leaves`; its cells are half-words.
                let half = 2 * u64::from(f.base) + u64::from(below);
                let Some(&word) = self.leaves.get((half / 2) as usize) else {
                    advance = true;
                    continue;
                };
                let block = ((word >> (16 * (half % 2) as u32)) & 0xFFFF) as u16;
                return Walk::Hit(Hit {
                    t,
                    block,
                    axis,
                    sign,
                    level: CELL_LEVEL + 1,
                    steps: q.steps,
                });
            }

            let Some(node) = f.base.checked_add(below) else {
                advance = true;
                continue;
            };
            let Some(&[mask_lo, mask_hi, _, node_block]) = self.nodes.get(node as usize) else {
                advance = true;
                continue;
            };
            let child_mask = u64::from(mask_lo) | (u64::from(mask_hi) << 32);
            let block = node_block as u16;
            if child_mask == 0 {
                // Solid throughout (a pruned node): a hit anywhere in it is its block.
                if node_block != 0 {
                    return Walk::Hit(Hit {
                        t,
                        block,
                        axis,
                        sign,
                        level: f.level + 1,
                        steps: q.steps,
                    });
                }
                advance = true;
                continue;
            }
            // The child's side is this walk's cube side: the child is one level down. A node with
            // block 0 is sparse (fewer than 4 of its 8 children solid), so it has no block to stand
            // for it: the walk goes down to its solid parts.
            let child_side = dda.cs;
            if node_block != 0 && q.footprint > 0.0 && child_side <= t * q.footprint {
                return Walk::Hit(Hit {
                    t,
                    block,
                    axis,
                    sign,
                    level: f.level + 1,
                    steps: q.steps,
                });
            }
            let child = Cube {
                lo: [0, 1, 2].map(|a| dda.lo[a] + f64::from(at[a]) * dda.cs),
                side: child_side,
            };
            match self.frame(&q.ray, node, f.level + 1, child, (t, f.t_out)) {
                Some(next) if depth < MAX_FRAMES => {
                    stack[depth] = next;
                    depth += 1;
                }
                _ => advance = true,
            }
        }
    }
}

/// A root's side in metres, in f32 (the shader's arithmetic).
const ROOT_F: f32 = 512.0;
/// The loop bound of [`Tree64::cast_view`], whatever `max_steps` says. Each pass examines one
/// child (or one root), so the steps counted never exceed it.
const MARCH_ITERATIONS: usize = 512;
/// The smallest |d| component. A zero component becomes this (with its sign), so every crossing
/// time stays finite: the shader cannot hold an infinity.
const MIN_DIR: f32 = 1e-12;

/// The shader's view of the march: where the camera is, what to skip, and how far to go. Built
/// by [`MarchView::at`] from a world position, or filled in field by field as the shader's
/// uniform block is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarchView {
    /// The root key (a 512 m cube) that holds the camera.
    pub cam_root: [i32; 3],
    /// The camera inside that root, in metres, 0 to 512.
    pub cam_in_root: [f32; 3],
    /// Hits nearer than this (metres) are skipped: where the near field hands over.
    pub t_min: f32,
    /// The farthest hit, in metres.
    pub max_t: f32,
    /// Metres per metre of distance (pixel angle times pixel size); 0 always descends to cells.
    pub footprint: f32,
    /// DDA steps over all levels. Past it the answer is None.
    pub max_steps: u32,
    /// True: chunks inside the server's sphere are air to the march.
    pub exclude: bool,
    /// The view's centre chunk (an absolute chunk key; chunks are 8 m).
    pub cam_chunk: [i32; 3],
    /// `r * r`, where `r` is the view radius in chunks.
    pub radius2: i64,
}

impl MarchView {
    /// The view from a camera at `origin` (world metres). The position is split into the root that
    /// holds it and the place inside that root, so the f32 walk never works with large numbers.
    /// No chunk is excluded.
    pub fn at(origin: [f64; 3], t_min: f32, max_t: f32, footprint: f32, max_steps: u32) -> MarchView {
        let root = origin.map(|v| (v / ROOT_M).floor());
        MarchView {
            cam_root: root.map(|r| r as i32),
            cam_in_root: [0, 1, 2].map(|a| (origin[a] - root[a] * ROOT_M) as f32),
            t_min,
            max_t,
            footprint,
            max_steps,
            exclude: false,
            cam_chunk: origin.map(|v| (v / 8.0).floor() as i32),
            radius2: 0,
        }
    }
}

/// One node a view walk is inside. A virtual frame (`virt` set) is solid throughout: all 64
/// children exist, each the block `virt`. Otherwise `mask` and `base` are the node's own.
#[derive(Clone, Copy, Default)]
struct ViewFrame {
    level: u8,
    mask: u64,
    base: u32,
    virt: Option<u16>,
    /// The cube's lowest corner, root-local metres, and its side.
    lo: [f32; 3],
    side: f32,
    /// The cell the walk is in, and the face it was entered through (axis, sign of the normal).
    at: [i32; 3],
    face: (u8, i8),
}

/// What a child of the walk's frame turns out to be.
enum Seen {
    Air,
    Hit(Hit),
    Push(ViewFrame),
}

/// The view walk's state: the frames from the root down, the grid cell, the ray's t, and the steps.
struct ViewWalk {
    stack: [ViewFrame; MAX_FRAMES],
    depth: usize,
    t: f32,
    gat: [i32; 3],
    gface: (u8, i8),
    steps: u32,
}

/// The ray's constants for one view, and the frame of the root it is in now.
struct Marcher<'a> {
    tree: &'a Tree64,
    /// The unit direction (see [`unit_dir`]).
    d: [f32; 3],
    /// The camera relative to the current root's corner, in root-local metres.
    o: [f32; 3],
    /// The camera relative to the grid's first root's corner, in metres.
    go: [f32; 3],
    /// The grid's size in roots.
    gn: [i32; 3],
    /// The current root's key.
    root: [i64; 3],
    t_min: f32,
    footprint: f32,
    exclude: bool,
    cam_chunk: [i64; 3],
    radius2: i64,
}

impl Marcher<'_> {
    /// The crossings of a lattice of cubes (side `cs`, lowest corner `lo`) seen from `o`, for the
    /// cube `at`: the t at which the ray leaves it on each axis, the t between two such crossings,
    /// and the step on each axis. The direction has no zero component, so every step is +1 or -1.
    fn lattice(&self, o: [f32; 3], lo: [f32; 3], cs: f32, at: [i32; 3]) -> ([f32; 3], [f32; 3], [i32; 3]) {
        let step = self.d.map(|d| if d > 0.0 { 1 } else { -1 });
        let tmax = [0, 1, 2].map(|a| {
            let edge = lo[a] + (at[a] + i32::from(step[a] > 0)) as f32 * cs;
            (edge - o[a]) / self.d[a]
        });
        (tmax, self.d.map(|d| cs / d.abs()), step)
    }

    /// The cell of a lattice (`n` cells a side) that holds the ray at `t`. On an axis the ray moves
    /// down through exactly a boundary, it is in the cell below, as in [`Dda::new`].
    fn index(&self, o: [f32; 3], lo: [f32; 3], cs: f32, t: f32, n: [i32; 3]) -> [i32; 3] {
        [0, 1, 2].map(|a| {
            let u = (o[a] + self.d[a] * t - lo[a]) / cs;
            let c = if self.d[a] < 0.0 { u.ceil() - 1.0 } else { u.floor() };
            (c as i32).clamp(0, n[a] - 1)
        })
    }

    /// The face the ray came into the cell `at` through: the axis whose entry plane is the latest.
    /// Used where a ray starts inside the grid (the camera's own cell).
    fn entry_face(&self, o: [f32; 3], lo: [f32; 3], cs: f32, at: [i32; 3]) -> (u8, i8) {
        let (tmax, tdelta, step) = self.lattice(o, lo, cs, at);
        let near = [0, 1, 2].map(|a| tmax[a] - tdelta[a]);
        let axis = (1..3).fold(0, |best, a| if near[a] > near[best] { a } else { best });
        (axis as u8, -(step[axis] as i8))
    }

    /// Whether the cube (`lo`, `side`, in the current root) touches the sphere: some chunk it covers
    /// is within `radius2` of the camera's chunk. Cells are 0.5 m and chunks 16 cells, so a box's
    /// chunks are found from its first and last cell.
    fn touches(&self, lo: [f32; 3], side: f32) -> bool {
        if !self.exclude {
            return false;
        }
        let span = (side * 2.0).round() as i64;
        let gap2 = [0, 1, 2].map(|a| {
            let first = self.root[a]
                .saturating_mul(1024)
                .saturating_add((lo[a] * 2.0).round() as i64);
            let k_lo = first.div_euclid(16);
            let k_hi = first.saturating_add(span - 1).div_euclid(16);
            let c = self.cam_chunk[a];
            let gap = if c < k_lo {
                k_lo - c
            } else if c > k_hi {
                c - k_hi
            } else {
                0
            };
            gap.saturating_mul(gap)
        });
        gap2.iter().fold(0i64, |acc, &g| acc.saturating_add(g)) <= self.radius2
    }

    /// The frame `f`, with the cell the ray is in at `t` (the frame's own lattice of cells) and the
    /// face that cell was entered through. On a normal entry that is the parent's face. Where the ray
    /// starts inside (the camera's own cells) it is the latest entry plane, as [`Dda::new`] gives.
    fn start(&self, f: ViewFrame, t: f32) -> ViewFrame {
        let cs = f.side / 4.0;
        let at = self.index(self.o, f.lo, cs, t, [4; 3]);
        ViewFrame {
            at,
            face: self.entry_face(self.o, f.lo, cs, at),
            ..f
        }
    }

    fn hit(&self, level: u8, block: u16, face: (u8, i8), t: f32) -> Hit {
        Hit {
            t: f64::from(t),
            block,
            axis: face.0,
            sign: face.1,
            level,
            steps: 0,
        }
    }

    /// What a node at `c.level` (its mask, base and cube in `c`, its representative `block`) is to
    /// the ray at `t`. A chunk the sphere holds is air. A solid node is a hit at its entry, unless
    /// the sphere or `t_min` cuts it: then its cells are walked as a virtual frame. A node the
    /// footprint takes whole is a hit. Anything else is walked.
    fn enter(&self, c: ViewFrame, block: u16, t: f32) -> Seen {
        if c.mask == 0 && block == 0 {
            return Seen::Air;
        }
        let touch = self.touches(c.lo, c.side);
        // A level-3 node is one chunk, so touching the sphere means inside it.
        if c.level == 3 && touch {
            return Seen::Air;
        }
        if c.mask == 0 {
            if touch || t < self.t_min {
                let f = ViewFrame {
                    mask: u64::MAX,
                    base: 0,
                    virt: Some(block),
                    ..c
                };
                return Seen::Push(self.start(f, t));
            }
            return Seen::Hit(self.hit(c.level, block, c.face, t));
        }
        // A sparse node (block 0) is never taken whole by the footprint: the walk goes down.
        if c.level > 0
            && self.footprint > 0.0
            && block != 0
            && !touch
            && t >= self.t_min
            && c.side <= t * self.footprint
        {
            return Seen::Hit(self.hit(c.level, block, c.face, t));
        }
        Seen::Push(self.start(c, t))
    }

    /// What the child at the frame's current cell is, for the ray at `t`.
    fn examine(&self, f: &ViewFrame, t: f32) -> Seen {
        let at = f.at;
        let bit = (at[0] + 4 * at[1] + 16 * at[2]) as u32;
        if f.mask & (1u64 << bit) == 0 {
            return Seen::Air;
        }
        let below = (f.mask & ((1u64 << bit) - 1)).count_ones();
        if f.level == CELL_LEVEL {
            let block = match f.virt {
                Some(block) => block,
                None => {
                    // The `below`-th cell is the u16 at half-word `2 * base + below`, low half first.
                    let half = 2 * u64::from(f.base) + u64::from(below);
                    let Some(&word) = self.tree.leaves.get((half / 2) as usize) else {
                        return Seen::Air;
                    };
                    ((word >> (16 * (half % 2) as u32)) & 0xFFFF) as u16
                }
            };
            if block == 0 || t < self.t_min {
                return Seen::Air;
            }
            return Seen::Hit(self.hit(CELL_LEVEL + 1, block, f.face, t));
        }
        let cs = f.side / 4.0;
        let child = ViewFrame {
            level: f.level + 1,
            lo: [0, 1, 2].map(|a| f.lo[a] + at[a] as f32 * cs),
            side: cs,
            face: f.face,
            ..ViewFrame::default()
        };
        match f.virt {
            Some(block) => self.enter(child, block, t),
            None => {
                let Some(node) = f.base.checked_add(below) else {
                    return Seen::Air;
                };
                let Some(&[mask_lo, mask_hi, base, block]) = self.tree.nodes.get(node as usize)
                else {
                    return Seen::Air;
                };
                let mask = u64::from(mask_lo) | (u64::from(mask_hi) << 32);
                self.enter(
                    ViewFrame {
                        mask,
                        base,
                        ..child
                    },
                    block as u16,
                    t,
                )
            }
        }
    }

    /// Steps the walk to its next cell: the top frame's next cell, or, past the frame's edge, the
    /// parent's (the frame is popped). At the grid, the next root. False when the ray leaves the
    /// grid. Carries the entry face and the t of the crossing.
    fn advance(&self, w: &mut ViewWalk) -> bool {
        loop {
            if w.depth == 0 {
                let (tmax, _, step) = self.lattice(self.go, [0.0; 3], ROOT_F, w.gat);
                let a = first_min(tmax);
                let next = w.gat[a] + step[a];
                if !(0..self.gn[a]).contains(&next) {
                    return false;
                }
                w.t = w.t.max(tmax[a]);
                w.gat[a] = next;
                w.gface = (a as u8, -(step[a] as i8));
                return true;
            }
            let top = w.stack[w.depth - 1];
            let (tmax, _, step) = self.lattice(self.o, top.lo, top.side / 4.0, top.at);
            let a = first_min(tmax);
            let next = top.at[a] + step[a];
            if (0..4).contains(&next) {
                w.t = w.t.max(tmax[a]);
                let top = &mut w.stack[w.depth - 1];
                top.at[a] = next;
                top.face = (a as u8, -(step[a] as i8));
                return true;
            }
            // The ray leaves this node, so its parent's current cell is done too.
            w.depth -= 1;
        }
    }
}

/// The index of the least of three values (the lowest axis on a tie).
fn first_min(v: [f32; 3]) -> usize {
    (1..3).fold(0, |best, a| if v[a] < v[best] { a } else { best })
}

/// The t range over which a ray is inside the box `[lo, hi)`, in f32. None when it misses.
fn slab32(o: [f32; 3], d: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> Option<(f32, f32)> {
    let ta = [0, 1, 2].map(|a| (lo[a] - o[a]) / d[a]);
    let tb = [0, 1, 2].map(|a| (hi[a] - o[a]) / d[a]);
    let t0 = [0, 1, 2].map(|a| ta[a].min(tb[a])).into_iter().fold(-f32::MAX, f32::max);
    let t1 = [0, 1, 2].map(|a| ta[a].max(tb[a])).into_iter().fold(f32::MAX, f32::min);
    (t0 <= t1).then_some((t0, t1))
}

/// The unit direction the view walks along. The vector is scaled first, so a very large or very
/// small one cannot overflow; then each zero component becomes [`MIN_DIR`] with its sign. None when
/// `dir` is zero or not finite.
fn unit_dir(dir: [f32; 3]) -> Option<[f32; 3]> {
    if !dir.iter().all(|v| v.is_finite()) {
        return None;
    }
    let m = dir.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
    if m == 0.0 {
        return None;
    }
    let s = dir.map(|v| v / m);
    let len = s.iter().map(|v| v * v).sum::<f32>().sqrt();
    Some(s.map(|v| {
        let u = v / len;
        if u.abs() < MIN_DIR { MIN_DIR.copysign(u) } else { u }
    }))
}

impl Tree64 {
    /// The first solid thing along `dir` from the camera in `v`, or None. This is [`Tree64::cast`]
    /// written the way the shader runs it (docs/design/tree64.md, "The shader-shaped march"): f32,
    /// root-local, a fixed stack of [`MAX_FRAMES`] frames, no infinities. `dir` need not be unit;
    /// `Hit::t` is the distance in metres from the camera.
    ///
    /// The loop runs at most [`MARCH_ITERATIONS`] times whatever `v.max_steps` says; a ray that needs
    /// more is None.
    pub fn cast_view(&self, v: &MarchView, dir: [f32; 3]) -> Option<Hit> {
        if self.grid.is_empty() || !v.max_t.is_finite() || v.max_t < 0.0 {
            return None;
        }
        let d = unit_dir(dir)?;
        let origin = self.origin.map(i64::from);
        let cam_root = v.cam_root.map(i64::from);
        // The grid's cells are roots: the camera's offset from the grid's first root, plus its place.
        let go = [0, 1, 2].map(|a| (cam_root[a] - origin[a]) as f32 * ROOT_F + v.cam_in_root[a]);
        let gn = self.dims.map(|n| n as i32);
        let mut m = Marcher {
            tree: self,
            d,
            o: [0.0; 3],
            go,
            gn,
            root: [0; 3],
            t_min: if v.t_min.is_finite() && v.t_min > 0.0 { v.t_min } else { 0.0 },
            footprint: if v.footprint.is_finite() && v.footprint > 0.0 { v.footprint } else { 0.0 },
            exclude: v.exclude,
            cam_chunk: v.cam_chunk.map(i64::from),
            radius2: v.radius2,
        };
        let lo = [0.0f32; 3];
        let hi = gn.map(|n| n as f32 * ROOT_F);
        let (g0, g1) = slab32(go, d, lo, hi)?;
        let t_start = g0.max(0.0);
        if t_start > g1.min(v.max_t) {
            return None;
        }
        let gat = m.index(go, lo, ROOT_F, t_start, gn);
        let mut w = ViewWalk {
            stack: [ViewFrame::default(); MAX_FRAMES],
            depth: 0,
            t: t_start,
            gat,
            gface: m.entry_face(go, lo, ROOT_F, gat),
            steps: 0,
        };
        for _ in 0..MARCH_ITERATIONS {
            if w.t > v.max_t {
                return None;
            }
            w.steps = w.steps.saturating_add(1);
            if w.steps > v.max_steps {
                return None;
            }
            let seen = if w.depth == 0 {
                // A grid cell: its root, if the tree has one. The root's frame is in its own lattice.
                let idx = grid_index(self.dims, w.gat.map(|c| c as usize));
                let root = self.grid.get(idx).copied().unwrap_or(NO_ROOT);
                match self.nodes.get(root as usize) {
                    Some(&[mask_lo, mask_hi, base, block]) => {
                        m.root = [0, 1, 2].map(|a| origin[a] + i64::from(w.gat[a]));
                        m.o = [0, 1, 2].map(|a| (cam_root[a] - m.root[a]) as f32 * ROOT_F + v.cam_in_root[a]);
                        let root_frame = ViewFrame {
                            level: 0,
                            mask: u64::from(mask_lo) | (u64::from(mask_hi) << 32),
                            base,
                            side: ROOT_F,
                            face: w.gface,
                            ..ViewFrame::default()
                        };
                        m.enter(root_frame, block as u16, w.t)
                    }
                    None => Seen::Air,
                }
            } else {
                m.examine(&w.stack[w.depth - 1], w.t)
            };
            match seen {
                Seen::Hit(mut h) => {
                    h.steps = w.steps;
                    return Some(h);
                }
                Seen::Push(f) => {
                    if w.depth == MAX_FRAMES {
                        return None;
                    }
                    w.stack[w.depth] = f;
                    w.depth += 1;
                }
                Seen::Air => {
                    if !m.advance(&mut w) {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// [`Tree64::cast`] for a camera at `origin` (world metres), through [`Tree64::cast_view`] in
    /// f32, with no chunk excluded. For callers that hold f64 positions.
    pub fn cast_world(
        &self,
        origin: [f64; 3],
        dir: [f64; 3],
        max_t: f64,
        footprint: f64,
        max_steps: u32,
    ) -> Option<Hit> {
        if !origin.iter().all(|v| v.is_finite()) {
            return None;
        }
        let m = dir.iter().fold(0.0f64, |acc, v| acc.max(v.abs()));
        if !m.is_finite() || m == 0.0 {
            return None;
        }
        let view = MarchView::at(origin, 0.0, max_t as f32, footprint as f32, max_steps);
        self.cast_view(&view, dir.map(|v| (v / m) as f32))
    }
}

/// The sizes of a root box (inclusive corners): its extent on each axis.
fn box_dims((lo, hi): ([i64; 3], [i64; 3])) -> [usize; 3] {
    [0, 1, 2].map(|a| (hi[a] - lo[a] + 1) as usize)
}

/// Checks a buffer made by [`Tree64::to_words`] (or read from elsewhere): the header, the grid,
/// and every node's run, followed from the roots. Each node must be reached from exactly one
/// root (or one parent at the level above it), and every node must be reached. A level-4 node's
/// cells must lie inside `leaves`; any other node's children inside `nodes`.
pub fn validate_words(w: &[u32]) -> Result<(), String> {
    if w.len() < HEADER_WORDS {
        return Err("shorter than the header".into());
    }
    if w[0] != MAGIC {
        return Err(format!("magic {:#x}, not {MAGIC:#x}", w[0]));
    }
    if w[1] != VERSION {
        return Err(format!("version {}, not {VERSION}", w[1]));
    }
    let dims = [w[2], w[3], w[4]].map(|v| v as usize);
    let grid_len = dims
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .filter(|&g| g <= MAX_ROOTS)
        .ok_or("the root grid is past MAX_ROOTS")?;
    // The origin is a root key (i32 as u32), so it must lie in the keys a tile can have.
    for &o in &w[5..8] {
        if i64::from(o as i32).abs() > ROOT_KEY_LIMIT as i64 {
            return Err(format!("grid origin {} is past the tile keys", o as i32));
        }
    }
    let nodes_at = w[8] as usize;
    let leaves_at = w[9] as usize;
    let total = w[10] as usize;
    let node_count = w[11] as usize;
    if nodes_at != HEADER_WORDS + grid_len {
        return Err(format!("nodes_at {nodes_at}, but the grid ends at {}", HEADER_WORDS + grid_len));
    }
    if node_count.checked_mul(4).and_then(|n| n.checked_add(nodes_at)) != Some(leaves_at) {
        return Err("leaves_at does not follow the nodes".into());
    }
    if total != w.len() {
        return Err(format!("total {total} words, but the buffer has {}", w.len()));
    }
    if leaves_at > total {
        return Err(format!("leaves_at {leaves_at} is past the buffer's {total} words"));
    }
    let nodes = &w[nodes_at..leaves_at];
    let leaves = &w[leaves_at..total];
    for &g in &w[HEADER_WORDS..nodes_at] {
        if g != NO_ROOT && g as usize >= node_count {
            return Err(format!("root index {g} is past {node_count} nodes"));
        }
    }

    // Follow the tree from the roots. `level[n]` is node n's level once it is reached.
    let mut level = vec![u8::MAX; node_count];
    let mut stack: Vec<(usize, u8)> = w[HEADER_WORDS..nodes_at]
        .iter()
        .filter(|&&g| g != NO_ROOT)
        .map(|&g| (g as usize, 0u8))
        .collect();
    while let Some((n, lv)) = stack.pop() {
        if level[n] != u8::MAX {
            return Err(format!("node {n} is reached twice"));
        }
        level[n] = lv;
        let [lo, hi, base, _] = [0, 1, 2, 3].map(|k| nodes[4 * n + k]);
        let mask = u64::from(lo) | (u64::from(hi) << 32);
        let count = mask.count_ones() as usize;
        if count == 0 {
            continue;
        }
        if lv == CELL_LEVEL {
            let end = 2 * u64::from(base) + count as u64;
            if end > 2 * leaves.len() as u64 {
                return Err(format!("node {n}'s cells run past the leaves"));
            }
        } else {
            let first = base as usize;
            if first.checked_add(count).is_none_or(|end| end > node_count) {
                return Err(format!("node {n}'s children run past the {node_count} nodes"));
            }
            stack.extend((0..count).map(|k| (first + k, lv + 1)));
        }
    }
    if let Some(n) = level.iter().position(|&l| l == u8::MAX) {
        return Err(format!("node {n} is not under any root"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::octree::{Classes, TileKey, tile_of};
    use crate::world::{Bounds, Cell, Chunk, ChunkKey, World};

    const STONE: u16 = 3;
    const GRASS: u16 = 1;

    /// A hill on a stone floor (tile 0), a stone cube (tile 0), a one-block pillar, and a box in
    /// tile [1,0,0] and one in tile [2,0,0] (root [1,0,0]).
    fn world() -> World {
        world_at(0)
    }

    /// The same world, moved `ox` blocks along x (a whole number of roots, so the tiles keep their
    /// shape and the keys move by `ox / 1024`).
    fn world_at(ox: i32) -> World {
        let mut w = World::new(
            Bounds {
                lo: [-2048 + ox, -64, -2048],
                hi: [4096 + ox, 192, 2048],
            },
            6,
        );
        for x in 0..256 {
            for z in 0..256 {
                let (dx, dz) = (x - 128, z - 128);
                let d2 = dx * dx + dz * dz;
                let hill = if d2 < 6400 { (6400 - d2) / 100 } else { 0 };
                let h = 4 + hill;
                for y in 0..h {
                    w.set([x + ox, y, z], if y == h - 1 { GRASS } else { STONE });
                }
            }
        }
        for x in 512..576 {
            for z in 512..576 {
                for y in 0..64 {
                    w.set([x + ox, y, z], STONE);
                }
            }
        }
        for y in 0..16 {
            w.set([300 + ox, y, 300], STONE);
        }
        for x in 1100..1160 {
            for z in 100..160 {
                for y in 0..64 {
                    w.set([x + ox, y, z], STONE);
                }
            }
        }
        for x in 2100..2160 {
            for z in 100..160 {
                for y in 0..64 {
                    w.set([x + ox, y, z], STONE);
                }
            }
        }
        w
    }

    fn tile(w: &World, key: TileKey) -> Tile {
        Tile::build(key, |k| w.chunk(k), 0..=5, &Classes::all_solid())
    }

    fn next(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    /// The octree's value for a cell: the cell's block coordinates through `Tile::lookup`.
    fn octree_value(tiles: &[Tile], c: [i64; 3]) -> u16 {
        let block: Cell = c.map(|v| (v * 2) as i32);
        let key = tile_of(block);
        tiles
            .iter()
            .find(|t| t.key() == key)
            .map_or(0, |t| t.lookup(block))
    }

    fn sample(seed: u64, n: usize, lo: [i64; 3], span: [u64; 3]) -> Vec<[i64; 3]> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                let r = next(&mut s);
                [0, 1, 2].map(|a| lo[a] + ((r >> (8 * a)) % span[a]) as i64)
            })
            .collect()
    }

    #[test]
    fn lookup_matches_the_octree() {
        let w = world();
        let t0 = tile(&w, [0, 0, 0]);
        let tiles = [t0];
        let (tree, report) = Tree64::build([256, 32, 256], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 1);
        assert_eq!(report.left_out, 0);
        validate_words(&tree.to_words()).expect("valid");
        let mut solid = 0;
        for c in sample(0x1234_5678_9ABC_DEF1, 20_000, [0, 0, 0], [160, 40, 160]) {
            let want = octree_value(&tiles, c);
            assert_eq!(tree.lookup(c), want, "cell {c:?}");
            solid += usize::from(want != 0);
        }
        assert!(solid > 1000, "the sample should hit ground: {solid}");
        assert_eq!(tree.lookup([270, 10, 270]), STONE, "inside the cube");
        assert_eq!(tree.lookup([150, 300, 150]), 0, "above the hill");
    }

    #[test]
    fn a_flat_floor_prunes() {
        // A stone cube 256 blocks a side at the tile's corner: 8 × 8 × 8 chunks of stone.
        let slab = Chunk::decode(&[0x80, 0x80, 0x02, 3], 0).unwrap();
        let inside = |k: ChunkKey| k.0.iter().all(|&v| (0..8).contains(&v));
        let t = Tile::build([0, 0, 0], |k| if inside(k) { Some(&slab) } else { None }, 0..=7, &Classes::all_solid());
        let (tree, _) = Tree64::build([64, 64, 64], 4096, (-4, 4), |k| (k == [0, 0, 0]).then_some(&t), 1 << 20);
        assert!(tree.node_count() < 64, "node_count {}", tree.node_count());
        validate_words(&tree.to_words()).expect("valid");
        assert_eq!(tree.lookup([10, 100, 10]), STONE);
        assert_eq!(tree.lookup([10, 300, 10]), 0);
        assert_eq!(tree.lookup([300, 100, 300]), 0);
    }

    #[test]
    fn a_cut_tile_gives_the_cut_block() {
        let w = world();
        let full = tile(&w, [0, 0, 0]);
        let cut = Tile::decode([0, 0, 0], &full.encode(5), 6).expect("decodes");
        let tiles = [cut];
        let (tree, report) = Tree64::build([256, 32, 256], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 1);
        validate_words(&tree.to_words()).expect("valid");
        for c in sample(0x0F0F_1234_5566_7788, 20_000, [0, 0, 0], [512, 64, 512]) {
            assert_eq!(tree.lookup(c), octree_value(&tiles, c), "cell {c:?}");
        }
    }

    #[test]
    fn two_tiles_in_a_root_and_two_roots() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let (tree, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 2, "root [0,0,0] holds tiles 0 and 1; root [1,0,0] holds tile 2");
        assert_eq!(report.left_out, 0);
        validate_words(&tree.to_words()).expect("valid");
        for c in sample(0xABCD_EF01_2345_6789, 20_000, [0, 0, 0], [1200, 64, 1024]) {
            assert_eq!(tree.lookup(c), octree_value(&tiles, c), "cell {c:?}");
        }
        assert_eq!(tree.lookup([555, 10, 60]), STONE, "tile 1, root 0");
        assert_eq!(tree.lookup([1060, 10, 60]), STONE, "tile 2, root 1");
    }

    #[test]
    fn the_cap_leaves_roots_out_and_is_never_passed() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let find = |k: TileKey| tiles.iter().find(|t| t.key() == k);
        let (_, full) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, 1 << 24);
        assert_eq!(full.roots, 2);

        let cap = full.bytes - 4;
        let (tree, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, cap);
        assert_eq!(report.roots, 1, "the nearer root fits, the other does not");
        assert_eq!(report.left_out, 1);
        assert!(report.bytes <= cap, "{} > {cap}", report.bytes);
        assert!(tree.to_words().len() * 4 <= cap);
        validate_words(&tree.to_words()).expect("valid");
        assert_eq!(tree.lookup([555, 10, 60]), STONE, "the root that fits is there");
        assert_eq!(tree.lookup([1060, 10, 60]), 0, "the root that was left out is not");

        let (empty, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, 48);
        assert_eq!(report.roots, 0);
        assert_eq!(report.left_out, 2);
        assert_eq!(empty.to_words().len() * 4, 48, "the header alone");
    }

    #[test]
    fn the_buffer_header_and_layout() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let (tree, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        let words = tree.to_words();
        assert_eq!(words[0], 0x3634_5452);
        assert_eq!(words[1], 1);
        assert_eq!(&words[2..5], &[2, 1, 1], "grid: roots [0,0,0] and [1,0,0]");
        assert_eq!(&words[5..8], &[0, 0, 0], "origin");
        assert_eq!(words[8], 12 + 2, "nodes after the grid");
        assert_eq!(words[9] as usize, 14 + 4 * tree.node_count(), "leaves after the nodes");
        assert_eq!(words[10] as usize, words.len(), "total words");
        assert_eq!(words[11] as usize, tree.node_count());
        assert_eq!(tree.byte_size(), words.len() * 4);
        assert_eq!(report.nodes, tree.node_count());
        assert_eq!(report.bytes, words.len() * 4);
        assert!(words[12..14].iter().all(|&g| g != NO_ROOT), "both grid cells hold a root");
        validate_words(&words).expect("valid");
    }

    #[test]
    fn a_corrupt_base_fails_validation() {
        let w = world();
        let t0 = tile(&w, [0, 0, 0]);
        let tiles = [t0];
        let (tree, _) = Tree64::build([256, 32, 256], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        let words = tree.to_words();
        validate_words(&words).expect("the built tree is valid");
        let nodes_at = words[8] as usize;
        let mut checked = 0;
        for n in 0..tree.node_count() {
            let at = nodes_at + 4 * n;
            if words[at] == 0 && words[at + 1] == 0 {
                continue;
            }
            let mut bad = words.clone();
            bad[at + 2] = 0xFFFF_FFF0;
            assert!(validate_words(&bad).is_err(), "node {n}: a base past the arrays passed");
            checked += 1;
        }
        assert!(checked > 0);
        let mut bad = words.clone();
        bad[10] += 1;
        assert!(validate_words(&bad).is_err(), "a wrong total passed");
        let mut bad = words.clone();
        bad[HEADER_WORDS] = tree.node_count() as u32 + 7;
        assert!(validate_words(&bad).is_err(), "a root index past the nodes passed");
    }

    #[test]
    fn builds_are_deterministic() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let find = |k: TileKey| tiles.iter().find(|t| t.key() == k);
        let (a, ra) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, 1 << 24);
        let (b, rb) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, 1 << 24);
        assert_eq!(a.to_words(), b.to_words());
        assert_eq!(ra, rb);
    }

    #[test]
    fn nothing_to_build_is_a_header() {
        let (tree, report) = Tree64::build([0, 0, 0], 4096, (-4, 4), |_| None, 1 << 20);
        assert_eq!(report, BuildReport { roots: 0, left_out: 0, nodes: 0, bytes: 48 });
        assert_eq!(tree.lookup([1, 2, 3]), 0);
        validate_words(&tree.to_words()).expect("valid");
    }

    #[test]
    fn y_roots_limit_the_grid() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0])];
        let (tree, report) = Tree64::build([256, 32, 256], 4096, (1, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 0, "the only root is at y 0");
        assert_eq!(tree.lookup([256, 10, 256]), 0);
    }

    impl Tree64 {
        /// The reference `cast` is checked against: step along the ray in 0.05 m (a tenth of a
        /// cell) and look each cell up. Returns the first non-air block and the t of its sample.
        fn brute_cast(&self, origin: [f64; 3], dir: [f64; 3], max_t: f64) -> Option<(u16, f64)> {
            let n = (max_t / 0.05) as u64;
            for k in 0..=n {
                let t = k as f64 * 0.05;
                let cell = [0, 1, 2].map(|a| ((origin[a] + dir[a] * t) * 2.0).floor() as i64);
                let block = self.lookup(cell);
                if block != 0 {
                    return Some((block, t));
                }
            }
            None
        }
    }

    /// The t at which the ray leaves the cell `cell` (cells, 0.5 m), from inside it.
    fn cell_exit(origin: [f64; 3], dir: [f64; 3], cell: [i64; 3]) -> f64 {
        let mut exit = f64::INFINITY;
        for a in 0..3 {
            if dir[a] == 0.0 {
                continue;
            }
            let edge = if dir[a] > 0.0 { (cell[a] + 1) as f64 * 0.5 } else { cell[a] as f64 * 0.5 };
            exit = exit.min((edge - origin[a]) / dir[a]);
        }
        exit
    }

    /// A number in [0, 1) from the generator.
    fn unit(s: &mut u64) -> f64 {
        (next(s) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// The fixture's tree: root [0,0,0] (tiles 0 and 1) and root [1,0,0] (tile 2).
    fn fixture() -> Tree64 {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let (tree, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 2);
        tree
    }

    /// Random rays over the fixture's features, down or along: (origin, unit direction).
    fn random_rays(seed: u64, n: usize) -> Vec<([f64; 3], [f64; 3])> {
        let mut s = seed;
        let mut out = Vec::new();
        while out.len() < n {
            // Over the hill and the cube (x and z -10 .. 160 m), 2 to 60 m up.
            let origin = [
                -10.0 + 170.0 * unit(&mut s),
                2.0 + 58.0 * unit(&mut s),
                -10.0 + 170.0 * unit(&mut s),
            ];
            let dir = [
                2.0 * unit(&mut s) - 1.0,
                1.3 * unit(&mut s) - 1.0,
                2.0 * unit(&mut s) - 1.0,
            ];
            let len = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
            if len >= 0.1 {
                out.push((origin, dir.map(|v| v / len)));
            }
        }
        out
    }

    #[test]
    fn cast_agrees_with_marching_the_cells() {
        let tree = fixture();
        let (mut both, mut only_cast, mut corner_clips) = (0usize, 0usize, 0usize);
        for (origin, dir) in random_rays(0x2545_F491_4F6C_DD1D, 3000) {
            let max_t = 120.0;
            let got = tree.cast(origin, dir, max_t, 0.0, u32::MAX);
            let want = tree.brute_cast(origin, dir, max_t);
            if let Some(h) = got {
                assert!(h.t >= 0.0 && h.t <= max_t, "{h:?}");
                // The cell just past the reported entry holds the reported block.
                let p = [0, 1, 2].map(|a| origin[a] + dir[a] * (h.t + 1e-6));
                let cell = p.map(|v| (v * 2.0).floor() as i64);
                assert_eq!(tree.lookup(cell), h.block, "hit {h:?} from {origin:?} along {dir:?}");
            }
            match (got, want) {
                (Some(h), Some((b, bt))) => {
                    assert!(h.t <= bt + 0.06, "cast {h:?} is after marching's {bt} from {origin:?} along {dir:?}");
                    if h.block == b {
                        both += 1;
                    } else if (bt - h.t).abs() >= 0.06 {
                        // Marching samples every 0.05 m, so it can step over a cell the ray only
                        // clips at a corner. Then the cell is shorter than one sample.
                        let cell = [0, 1, 2].map(|a| ((origin[a] + dir[a] * (h.t + 1e-6)) * 2.0).floor() as i64);
                        let exit = cell_exit(origin, dir, cell);
                        assert!(exit - h.t < 0.05, "cast {h:?}, marching {b} at {bt}, the cell lasts {}", exit - h.t);
                        corner_clips += 1;
                    }
                }
                // Marching in 0.05 m steps can step over a cell's corner; the cell check above
                // still holds for cast.
                (Some(_), None) => only_cast += 1,
                (None, Some((b, bt))) => panic!("cast missed block {b} at {bt} from {origin:?} along {dir:?}"),
                (None, None) => {}
            }
        }
        eprintln!("cast vs marching: {both} agree, {corner_clips} corner clips, {only_cast} only cast");
        assert!(both > 200, "too few agreeing hits: {both}");
        assert!(only_cast < 30, "too many corner-only hits: {only_cast}");
    }

    #[test]
    fn cast_matches_the_cells_on_every_footprint_step() {
        // A footprint of 0.002 m per m only takes nodes of 2 m or more once the ray is 1 km away,
        // so within 120 m it must give exactly the same answers, with the same steps.
        let tree = fixture();
        for (origin, dir) in random_rays(0x9E37_79B9_7F4A_7C15, 1000) {
            let exact = tree.cast(origin, dir, 120.0, 0.0, u32::MAX);
            let fine = tree.cast(origin, dir, 120.0, 0.002, u32::MAX);
            assert_eq!(fine, exact, "from {origin:?} along {dir:?}");
        }
    }

    #[test]
    fn a_ray_that_misses_everything_is_none() {
        let tree = fixture();
        // Straight up from the middle of the fixture: nothing is above 17 m.
        assert_eq!(tree.cast([100.0, 40.0, 100.0], [0.0, 1.0, 0.0], 200.0, 0.0, u32::MAX), None);
        // Down through open air in root [0,0,0], clear of the hill, the cube, the pillar and the boxes.
        assert_eq!(tree.cast([300.0, 40.0, 32.0], [0.0, -1.0, 0.0], 200.0, 0.0, u32::MAX), None);
        // Along z, past the grid's edge at z = 0.
        assert_eq!(tree.cast([-5000.0, 40.0, -5000.0], [1.0, 0.0, 0.0], 1e4, 0.0, u32::MAX), None);
    }

    #[test]
    fn axis_and_sign_name_the_face_the_ray_came_in_through() {
        let tree = fixture();
        // Along +x into the box at x 275..290 m, through its low-x face.
        let h = tree.cast([200.0, 8.0, 32.0], [1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("hits the box");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, -1), "{h:?}");
        assert!((h.t - 75.0).abs() < 1e-9, "t {}", h.t);
        // Along -x, through its high-x face at 290 m.
        let h = tree.cast([400.0, 8.0, 32.0], [-1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("hits the box");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, 1), "{h:?}");
        assert!((h.t - 110.0).abs() < 1e-9, "t {}", h.t);
        // Down onto the top of the box at 16 m.
        let h = tree.cast([282.0, 40.0, 32.0], [0.0, -1.0, 0.0], 200.0, 0.0, u32::MAX).expect("hits the box");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 1, 1), "{h:?}");
        assert!((h.t - 24.0).abs() < 1e-9, "t {}", h.t);
    }

    #[test]
    fn a_far_ray_takes_the_coarse_node_and_never_more_steps() {
        let tree = fixture();
        // Along +x at 10 m height, through the hill's side from 100 m out.
        let origin = [-100.0, 10.0, 32.0];
        let dir = [1.0, 0.0, 0.0];
        let exact = tree.cast(origin, dir, 200.0, 0.0, u32::MAX).expect("hits the hill");
        let coarse = tree.cast(origin, dir, 200.0, 1.0, u32::MAX).expect("hits the hill");
        assert!(coarse.level <= exact.level, "{coarse:?} vs {exact:?}");
        assert!(coarse.steps < exact.steps, "{coarse:?} vs {exact:?}");
        assert!(coarse.t <= exact.t + 1e-9, "{coarse:?} vs {exact:?}");
        assert_ne!(coarse.block, 0);
        // A nearer hit, where the box is at 2 m nodes, stops at the same place.
        let near = tree.cast([300.0, 8.0, 32.0], [-1.0, 0.0, 0.0], 200.0, 1.0, u32::MAX).expect("hits the box");
        let far = tree.cast([300.0, 8.0, 32.0], [-1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("hits the box");
        assert_eq!(near.block, far.block);
        assert!((near.t - far.t).abs() < 1e-9);
        assert!(near.steps <= far.steps);
        // Over many rays the coarse walk never takes more steps.
        for (origin, dir) in random_rays(0x0BAD_5EED_1234_5678, 1000) {
            let e = tree.cast(origin, dir, 120.0, 0.0, u32::MAX);
            let c = tree.cast(origin, dir, 120.0, 1.0, u32::MAX);
            match (e, c) {
                (Some(e), Some(c)) => {
                    assert!(c.steps <= e.steps, "{c:?} vs {e:?}");
                    assert!(c.t <= e.t + 1e-9, "{c:?} vs {e:?}");
                }
                (None, None) => {}
                (None, Some(c)) => assert!(c.t <= 120.0, "{c:?}"),
                (Some(e), None) => panic!("coarse walk missed {e:?} from {origin:?} along {dir:?}"),
            }
        }
    }

    #[test]
    fn max_steps_bounds_the_walk() {
        let tree = fixture();
        let origin = [200.0, 8.0, 32.0];
        let dir = [1.0, 0.0, 0.0];
        let full = tree.cast(origin, dir, 200.0, 0.0, u32::MAX).expect("hits the box");
        assert!(full.steps > 3, "{full:?}");
        assert_eq!(tree.cast(origin, dir, 200.0, 0.0, 3), None);
        assert_eq!(tree.cast(origin, dir, 200.0, 0.0, full.steps - 1), None);
        assert_eq!(tree.cast(origin, dir, 200.0, 0.0, full.steps), Some(full));
    }

    #[test]
    fn a_ray_starting_inside_a_solid_node_hits_at_zero() {
        let tree = fixture();
        // Inside the stone cube at 128..144 m (x, z), 0..16 m high.
        let h = tree.cast([136.0, 8.0, 136.0], [0.0, 0.0, 1.0], 50.0, 0.0, u32::MAX).expect("inside the cube");
        assert_eq!(h.t, 0.0, "{h:?}");
        assert_eq!(h.block, STONE);
    }

    #[test]
    fn axis_aligned_rays_work() {
        let tree = fixture();
        // Straight down onto the stone cube's top at 16 m, from 50 m up.
        let h = tree.cast([136.1, 50.0, 136.1], [0.0, -1.0, 0.0], 200.0, 0.0, u32::MAX).expect("the cube");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 1, 1), "{h:?}");
        assert!((h.t - 34.0).abs() < 1e-9, "t {}", h.t);
        // Along +x at z 136.1 m and 8 m height: the cube's low-x face at 128 m.
        let h = tree.cast([100.0, 8.0, 136.1], [1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("the cube");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, -1), "{h:?}");
        assert!((h.t - 28.0).abs() < 1e-9, "t {}", h.t);
    }

    #[test]
    fn a_ray_crosses_into_the_next_root() {
        let tree = fixture();
        // From 400 m, along +x: through root [0,0,0] (to 512 m), then root [1,0,0], to the box at
        // 525 m.
        let h = tree.cast([400.0, 8.0, 32.0], [1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("the box in root 1");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, -1), "{h:?}");
        assert!((h.t - 125.0).abs() < 1e-9, "t {}", h.t);
        assert_eq!(tree.lookup([1051, 16, 65]), STONE, "the cell it meets");
    }

    #[test]
    fn an_empty_world_has_nothing_to_walk() {
        let empty = World::new(Bounds { lo: [0, 0, 0], hi: [256, 64, 256] }, 6);
        let t = tile(&empty, [0, 0, 0]);
        let (tree, report) = Tree64::build([64, 64, 64], 4096, (-4, 4), |k| (k == [0, 0, 0]).then_some(&t), 1 << 20);
        assert_eq!(report.roots, 0);
        assert_eq!(tree.cast([10.0, 50.0, 10.0], [0.0, -1.0, 0.0], 100.0, 0.0, u32::MAX), None);
        assert_eq!(Tree64::default().cast([0.0, 1.0, 0.0], [0.0, -1.0, 0.0], 100.0, 0.0, 10), None);
    }

    /// Checks a hit. Its block is never 0. With `exact` (footprint 0, so a hit is the cell or
    /// solid node the ray enters), the cell just inside the entry holds the hit's block. A footprint
    /// hit reports a node's representative block, which need not be the cell at its entry point.
    /// `dir` need not be unit.
    fn check_hit(tree: &Tree64, origin: [f64; 3], dir: [f64; 3], h: &Hit, exact: bool) {
        assert_ne!(h.block, 0, "{h:?} from {origin:?} along {dir:?}");
        if !exact {
            return;
        }
        let len = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
        let p = [0, 1, 2].map(|a| origin[a] + dir[a] / len * (h.t + 1e-6));
        let cell = p.map(|v| (v * 2.0).floor() as i64);
        assert_eq!(tree.lookup(cell), h.block, "hit {h:?} from {origin:?} along {dir:?}");
    }

    /// The solid cells of the fixture's tiles: the origin cell of each node the octree reports as
    /// solid at its finest depth (0.5 m cells).
    fn fixture_solid_cells() -> Vec<[i64; 3]> {
        let w = world();
        let mut out = Vec::new();
        for key in [[0, 0, 0], [1, 0, 0], [2, 0, 0]] {
            tile(&w, key).visit(9, |origin, _size, block| {
                if block != 0 {
                    out.push(origin.map(|v| i64::from(v).div_euclid(2)));
                }
            });
        }
        out
    }

    /// Rays that start in the air 20 to 200 m from a solid cell and aim at its centre: (origin,
    /// direction towards the centre, not normalised, distance). With `axis_aligned`, each direction
    /// component is zero with a chance of a third, so some rays run along an axis. The origin then
    /// shares that coordinate with the centre exactly, so the zero is exact.
    fn aimed_rays(
        tree: &Tree64,
        cells: &[[i64; 3]],
        seed: u64,
        n: usize,
        axis_aligned: bool,
    ) -> Vec<([f64; 3], [f64; 3], f64)> {
        let mut s = seed;
        let mut out = Vec::new();
        while out.len() < n {
            let c = cells[(next(&mut s) % cells.len() as u64) as usize];
            let target = c.map(|v| (v as f64 + 0.5) * 0.5);
            let mut u = [0, 1, 2].map(|_| 2.0 * unit(&mut s) - 1.0);
            if axis_aligned {
                for v in &mut u {
                    if unit(&mut s) < 1.0 / 3.0 {
                        *v = 0.0;
                    }
                }
            }
            let len = u.iter().map(|v| v * v).sum::<f64>().sqrt();
            if len < 0.1 {
                continue;
            }
            let dist = 20.0 + 180.0 * unit(&mut s);
            let origin = [0, 1, 2].map(|a| target[a] - dist * u[a] / len);
            if tree.lookup(origin.map(|v| (v * 2.0).floor() as i64)) != 0 {
                continue;
            }
            let dir = [0, 1, 2].map(|a| target[a] - origin[a]);
            out.push((origin, dir, dist));
        }
        out
    }

    /// Aims rays at `cells` and casts them with `footprint`: every hit must pass [`check_hit`],
    /// and at least 90% must hit. Returns the hits.
    fn aimed_hits(tree: &Tree64, cells: &[[i64; 3]], seed: u64, footprint: f64, axis_aligned: bool) -> usize {
        let rays = aimed_rays(tree, cells, seed, 2000, axis_aligned);
        let mut hits = 0;
        for &(origin, dir, dist) in &rays {
            if let Some(h) = tree.cast(origin, dir, dist + 1.0, footprint, u32::MAX) {
                check_hit(tree, origin, dir, &h, footprint == 0.0);
                hits += 1;
            }
        }
        assert!(hits * 10 >= rays.len() * 9, "{hits} of {} aimed rays hit at footprint {footprint}", rays.len());
        hits
    }

    #[test]
    fn cast_on_cut_tiles_agrees_with_lookup() {
        // Tiles cut at a shallow depth hold solid nodes where the full tile has cells; the cast must
        // still stop where the lookup says the block is.
        let w = world();
        let full = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        for depth in [1u8, 2, 4, 6] {
            let tiles: Vec<Tile> = full
                .iter()
                .map(|t| Tile::decode(t.key(), &t.encode(depth), 6).expect("decodes"))
                .collect();
            let (tree, _) = Tree64::build([1000, 32, 500], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
            validate_words(&tree.to_words()).expect("valid");
            // A cut at depth 1 can leave nothing: a 128 m node of the fixture is sparse (under 4 of
            // its 8 children solid), so its block is 0. Then both sides are air, which must agree.
            for c in sample(0x7711_0000 + u64::from(depth), 5_000, [0, 0, 0], [1200, 64, 1024]) {
                assert_eq!(tree.lookup(c), octree_value(&tiles, c), "depth {depth}, cell {c:?}");
            }
            let mut hits = 0;
            for (origin, dir) in random_rays(0x51AB_0000 + u64::from(depth), 500) {
                if let Some(h) = tree.cast(origin, dir, 120.0, 0.0, u32::MAX) {
                    check_hit(&tree, origin, dir, &h, true);
                    hits += 1;
                }
            }
            if depth == 6 {
                assert!(hits > 20, "depth {depth}: {hits} hits");
            }
        }
    }

    #[test]
    fn rays_aimed_at_solid_cells_hit_them() {
        let tree = fixture();
        let cells = fixture_solid_cells();
        assert!(cells.len() > 1000, "{}", cells.len());
        aimed_hits(&tree, &cells, 0x7A11_ED00_0000_0001, 0.0, false);
    }

    #[test]
    fn zero_and_negative_directions_hit_what_they_aim_at() {
        let tree = fixture();
        let cells = fixture_solid_cells();
        let rays = aimed_rays(&tree, &cells, 0x0A0B_0C0D_0E0F_1011, 2000, true);
        assert!(rays.iter().any(|r| r.1.contains(&0.0)), "no zero component");
        assert!(rays.iter().any(|r| r.1.iter().any(|&v| v < 0.0)), "no negative component");
        aimed_hits(&tree, &cells, 0x0A0B_0C0D_0E0F_1011, 0.0, true);
    }

    #[test]
    fn a_sparse_node_is_never_a_block_zero_hit() {
        // A 2 × 2 block column, 16 blocks high. Each 0.5 m cell in it is solid, but the nodes of 1 m
        // and 2 m around it have fewer than 4 of 8 children solid, so their block is 0 while their
        // mask is not. A ray that stops at one of them by footprint must not report that 0.
        // (The fixture's one-block pillar is no help here: no cell holds 4 of its 8 blocks, so it
        // is air at every level.)
        let mut column = World::new(Bounds { lo: [256, 0, 256], hi: [512, 64, 512] }, 6);
        for x in 300..302 {
            for z in 300..302 {
                for y in 0..16 {
                    column.set([x, y, z], STONE);
                }
            }
        }
        let t = tile(&column, [0, 0, 0]);
        let tiles = [t];
        let (tree, report) = Tree64::build([150, 4, 150], 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 20);
        assert_eq!(report.roots, 1);
        validate_words(&tree.to_words()).expect("valid");
        assert_eq!(tree.lookup([150, 4, 150]), STONE, "inside the column");
        assert_eq!(tree.lookup([151, 4, 150]), 0, "beside it is air");
        let cells: Vec<[i64; 3]> = (0..8).map(|y| [150, y, 150]).collect();
        let fx = fixture();
        let fx_cells = fixture_solid_cells();
        for footprint in [0.05, 0.5] {
            aimed_hits(&tree, &cells, 0x5A7A_0001, footprint, false);
            aimed_hits(&fx, &fx_cells, 0x5A7A_0002, footprint, false);
            for (origin, dir) in random_rays(0x5A7A_0003, 2000) {
                if let Some(h) = fx.cast(origin, dir, 120.0, footprint, u32::MAX) {
                    check_hit(&fx, origin, dir, &h, false);
                }
            }
        }
    }

    #[test]
    fn a_solid_root_is_a_hit_at_its_entry() {
        // One root, no children, a block: the whole 512 m cube is stone. Built by hand, with the
        // module's own fields, since the builder never leaves a root like this for the tests.
        let tree = Tree64 {
            origin: [0, 0, 0],
            dims: [1, 1, 1],
            grid: vec![0],
            nodes: vec![[0, 0, 0, u32::from(STONE)]],
            leaves: Vec::new(),
        };
        validate_words(&tree.to_words()).expect("valid");
        // Down through the top at 512 m, from 600 m: t = 88.
        let h = tree.cast([100.0, 600.0, 100.0], [0.0, -1.0, 0.0], 200.0, 0.0, u32::MAX).expect("the root");
        assert_eq!((h.block, h.axis, h.sign, h.level), (STONE, 1, 1, 0), "{h:?}");
        assert!((h.t - 88.0).abs() < 1e-9, "t {}", h.t);
        // The entry at 512 m is into cell 1023 (511.9 m), the last cell of the root.
        assert_eq!(tree.lookup([200, 1023, 200]), STONE, "the cell the ray enters");
        // Along +x through the low-x face at 0 m: t = 100.
        let h = tree.cast([-100.0, 100.0, 100.0], [1.0, 0.0, 0.0], 200.0, 0.0, u32::MAX).expect("the root");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, -1), "{h:?}");
        assert!((h.t - 100.0).abs() < 1e-9, "t {}", h.t);
        // From inside: a hit at zero, through the face the cube was left by the ray's start.
        let h = tree.cast([10.0, 10.0, 10.0], [0.0, 0.0, 1.0], 50.0, 0.0, u32::MAX).expect("inside");
        assert_eq!((h.t, h.block, h.level), (0.0, STONE, 0), "{h:?}");
        // Past max_t, the entry at 88 m is out of reach.
        assert_eq!(tree.cast([100.0, 600.0, 100.0], [0.0, -1.0, 0.0], 80.0, 0.0, u32::MAX), None);
    }

    /// Two roots, each with one child, and the children are different nodes: a valid buffer.
    fn two_root_words() -> Vec<u32> {
        vec![
            MAGIC, VERSION, 2, 1, 1, 0, 0, 0, 14, 30, 30, 4, //
            0, 1, // the grid: roots at nodes 0 and 1
            1, 0, 2, 3, // node 0: child 0 at node 2
            1, 0, 3, 3, // node 1: child 0 at node 3
            0, 0, 0, 3, // node 2: solid throughout
            0, 0, 0, 3, // node 3: solid throughout
        ]
    }

    #[test]
    fn a_child_under_two_parents_fails_validation() {
        let words = two_root_words();
        validate_words(&words).expect("two children are fine");
        // Now both roots point at node 2, so node 2 is reached twice.
        let mut shared = words.clone();
        // Node 1's base (word 14 + 4 + 2) becomes 2, node 0's child.
        shared[20] = 2;
        let err = validate_words(&shared).expect_err("a shared child passed");
        assert!(err.contains("reached twice"), "{err}");
    }

    #[test]
    fn a_grid_origin_past_the_tile_keys_fails_validation() {
        let mut words = two_root_words();
        validate_words(&words).expect("valid");
        words[5] = (-(ROOT_KEY_LIMIT as i64)) as i32 as u32;
        validate_words(&words).expect("the lowest key allowed");
        words[5] = (-(ROOT_KEY_LIMIT as i64) - 1) as i32 as u32;
        assert!(validate_words(&words).is_err(), "a key below the limit passed");
        words[6] = (ROOT_KEY_LIMIT as i64 + 1) as i32 as u32;
        assert!(validate_words(&words).is_err(), "a key above the limit passed");
    }

    #[test]
    fn a_cap_below_the_header_builds_nothing() {
        let w = world();
        let tiles = [tile(&w, [0, 0, 0]), tile(&w, [1, 0, 0]), tile(&w, [2, 0, 0])];
        let find = |k: TileKey| tiles.iter().find(|t| t.key() == k);
        for cap in [0usize, 10, 47] {
            let (tree, report) = Tree64::build([1000, 32, 500], 4096, (-4, 4), find, cap);
            assert_eq!(report, BuildReport { roots: 0, left_out: 2, nodes: 0, bytes: 48 }, "cap {cap}");
            assert_eq!(tree.to_words().len() * 4, 48, "the empty tree is the header");
            assert_eq!(tree.lookup([555, 10, 60]), 0, "cap {cap}");
        }
    }

    /// The view of a camera at `origin` (metres), with no exclusion and no footprint.
    fn view(origin: [f64; 3], max_t: f32) -> MarchView {
        MarchView::at(origin, 0.0, max_t, 0.0, u32::MAX)
    }

    fn f32_dir(dir: [f64; 3]) -> [f32; 3] {
        dir.map(|v| v as f32)
    }

    /// Whether two casts give the same answer: the same block, face and t (within 0.02 m), or none.
    fn same_hit(a: Option<Hit>, b: Option<Hit>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                x.block == y.block && x.axis == y.axis && x.sign == y.sign && (x.t - y.t).abs() <= 0.02
            }
            _ => false,
        }
    }

    /// The squared distance between two chunk keys.
    fn chunk_dist2(a: [i64; 3], b: [i64; 3]) -> i64 {
        [0, 1, 2].iter().map(|&i| (a[i] - b[i]).pow(2)).sum()
    }

    /// Whether the cell 1 mm past a hit's entry holds the hit's block. (1 mm is far above the f32
    /// error at these distances, and inside the cell the ray enters.) `dir` need not be unit.
    fn cell_past_entry_holds(tree: &Tree64, origin: [f64; 3], dir: [f64; 3], h: &Hit) -> bool {
        let len = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
        let p = [0, 1, 2].map(|a| origin[a] + dir[a] / len * (h.t + 1e-3));
        tree.lookup(p.map(|v| (v * 2.0).floor() as i64)) == h.block
    }

    /// How a cast compares with marching the cells: the same block, a corner clip (the cell lasts
    /// under one 0.05 m sample, so marching can step over it), or a hit only the cast found.
    #[derive(Debug, PartialEq)]
    enum March {
        Agree,
        CornerClip,
        OnlyCast,
    }

    /// Checks a cast against [`Tree64::brute_cast`] along the unit direction `dir`: it must not come
    /// after marching's first solid sample, and a different block is allowed only at a corner clip.
    fn against_march(origin: [f64; 3], dir: [f64; 3], got: Option<Hit>, want: Option<(u16, f64)>) -> March {
        match (got, want) {
            (Some(h), Some((b, bt))) => {
                assert!(h.t <= bt + 0.06, "cast {h:?} is after marching's {bt} from {origin:?} along {dir:?}");
                if h.block == b {
                    return March::Agree;
                }
                let cell = [0, 1, 2].map(|a| ((origin[a] + dir[a] * (h.t + 1e-6)) * 2.0).floor() as i64);
                let exit = cell_exit(origin, dir, cell);
                assert!(exit - h.t < 0.05, "cast {h:?}, marching {b} at {bt}, the cell lasts {}", exit - h.t);
                March::CornerClip
            }
            (Some(_), None) => March::OnlyCast,
            (None, Some((b, bt))) => panic!("cast missed block {b} at {bt} from {origin:?} along {dir:?}"),
            (None, None) => March::Agree,
        }
    }

    /// [`Tree64::brute_cast`] with the cells of chunks the sphere holds (`cam_chunk`, squared radius
    /// `r2`, in chunks) taken as air: the reference for `exclude`.
    fn brute_excluded(
        tree: &Tree64,
        origin: [f64; 3],
        dir: [f64; 3],
        max_t: f64,
        cam_chunk: [i64; 3],
        r2: i64,
    ) -> Option<(u16, f64)> {
        let n = (max_t / 0.05) as u64;
        for k in 0..=n {
            let t = k as f64 * 0.05;
            let cell = [0, 1, 2].map(|a| ((origin[a] + dir[a] * t) * 2.0).floor() as i64);
            let chunk = cell.map(|c| c.div_euclid(16));
            if chunk_dist2(chunk, cam_chunk) <= r2 {
                continue;
            }
            let block = tree.lookup(cell);
            if block != 0 {
                return Some((block, t));
            }
        }
        None
    }

    /// A stone floor: chunks 0 to 7 in x and z, 0 to 3 in y (64 m × 32 m × 64 m), in tile [0,0,0].
    /// Its 32 m nodes are solid throughout.
    fn floor_fixture() -> Tree64 {
        let slab = Chunk::decode(&[0x80, 0x80, 0x02, 3], 0).unwrap();
        let inside = |k: ChunkKey| k.0.iter().zip([8, 4, 8]).all(|(&v, n)| (0..n).contains(&v));
        let t = Tile::build([0, 0, 0], |k| if inside(k) { Some(&slab) } else { None }, 0..=7, &Classes::all_solid());
        Tree64::build([64, 64, 64], 4096, (-4, 4), |k| (k == [0, 0, 0]).then_some(&t), 1 << 20).0
    }

    /// The fixture's move along x for [`far_fixture`]: 49 152 blocks, 24 roots (12 288 m).
    const FAR_BLOCKS: i32 = 49_152;

    /// The fixture moved [`FAR_BLOCKS`] along x and built as far tiles 48 to 50 (roots 24 and 25).
    /// Returns the tree and the move in metres.
    fn far_fixture() -> (Tree64, f64) {
        let w = world_at(FAR_BLOCKS);
        let tiles = [tile(&w, [48, 0, 0]), tile(&w, [49, 0, 0]), tile(&w, [50, 0, 0])];
        let camera = [1000 + i64::from(FAR_BLOCKS / 2), 32, 500];
        let (tree, report) = Tree64::build(camera, 4096, (-4, 4), |k| tiles.iter().find(|t| t.key() == k), 1 << 24);
        assert_eq!(report.roots, 2, "roots 24 and 25");
        validate_words(&tree.to_words()).expect("valid");
        (tree, f64::from(FAR_BLOCKS) * 0.25)
    }

    #[test]
    fn march_view_splits_the_origin_into_root_and_place() {
        let v = MarchView::at([-1.0, 600.0, 1000.5], 0.0, 10.0, 0.0, 5);
        assert_eq!(v.cam_root, [-1, 1, 1]);
        assert_eq!(v.cam_in_root, [511.0, 88.0, 488.5]);
        assert!(!v.exclude);
        assert_eq!(v.max_steps, 5);
    }

    #[test]
    fn cast_view_agrees_with_cast() {
        let tree = fixture();
        let cells = fixture_solid_cells();
        let mut rays: Vec<([f64; 3], [f64; 3], f64)> = random_rays(0x2545_F491_4F6C_DD1D, 3000)
            .into_iter()
            .map(|(o, d)| (o, d, 120.0))
            .collect();
        rays.extend(
            aimed_rays(&tree, &cells, 0x7A11_ED00_0000_0001, 2000, false)
                .into_iter()
                .map(|(o, d, dist)| (o, d, dist + 1.0)),
        );
        let (mut same, mut differ, mut hits) = (0usize, 0usize, 0usize);
        let mut first = String::new();
        for &(origin, dir, max_t) in &rays {
            let got = tree.cast_view(&view(origin, max_t as f32), f32_dir(dir));
            let want = tree.cast(origin, dir, max_t, 0.0, u32::MAX);
            if let Some(h) = got {
                assert_ne!(h.block, 0, "{h:?}");
                assert!(h.steps <= 512, "{h:?}");
                hits += 1;
            }
            if same_hit(got, want) {
                same += 1;
            } else {
                differ += 1;
                if first.is_empty() {
                    first = format!("from {origin:?} along {dir:?}: view {got:?}, cast {want:?}");
                }
            }
        }
        eprintln!("cast_view vs cast: {same} the same, {differ} differ, of {} rays ({hits} view hits)", rays.len());
        assert!(differ * 200 < rays.len(), "{differ} of {} rays differ; first {first}", rays.len());
        assert!(hits > 1000, "{hits}");
    }

    #[test]
    fn cast_view_far_from_the_world_origin_agrees_with_marching() {
        let (tree, shift) = far_fixture();
        let (mut agree, mut clip, mut only) = (0usize, 0usize, 0usize);
        for (origin, dir) in random_rays(0x6A09_E667_F3BC_C908, 1500) {
            let origin = [origin[0] + shift, origin[1], origin[2]];
            let got = tree.cast_world(origin, dir, 120.0, 0.0, u32::MAX);
            let want = tree.brute_cast(origin, dir, 120.0);
            match against_march(origin, dir, got, want) {
                March::Agree => agree += 1,
                March::CornerClip => clip += 1,
                March::OnlyCast => only += 1,
            }
            if let Some(h) = got {
                assert!(h.steps <= 512, "{h:?}");
                assert!(cell_past_entry_holds(&tree, origin, dir, &h), "{h:?} from {origin:?} along {dir:?}");
            }
        }
        eprintln!("far (12 km) cast_world vs brute: {agree} agree, {clip} corner clips, {only} only cast");
        assert!(agree > 200, "{agree}");
        assert!(only < 30, "{only}");
    }

    #[test]
    fn cast_view_handles_zero_components() {
        // A solid root, straight down and along +x: exact faces and t.
        let tree = Tree64 {
            origin: [0, 0, 0],
            dims: [1, 1, 1],
            grid: vec![0],
            nodes: vec![[0, 0, 0, u32::from(STONE)]],
            leaves: Vec::new(),
        };
        let h = tree.cast_view(&view([100.0, 600.0, 100.0], 200.0), [0.0, -1.0, 0.0]).expect("the root");
        assert_eq!((h.block, h.axis, h.sign, h.level), (STONE, 1, 1, 0), "{h:?}");
        assert!((h.t - 88.0).abs() < 1e-4, "t {}", h.t);
        let h = tree.cast_view(&view([-100.0, 100.0, 100.0], 200.0), [1.0, 0.0, 0.0]).expect("the root");
        assert_eq!((h.block, h.axis, h.sign), (STONE, 0, -1), "{h:?}");
        assert!((h.t - 100.0).abs() < 1e-4, "t {}", h.t);
        assert_eq!(tree.cast_view(&view([100.0, 600.0, 100.0], 80.0), [0.0, -1.0, 0.0]), None);

        // The fixture, along the axes (some components exactly zero): the same answers as cast.
        let tree = fixture();
        let cells = fixture_solid_cells();
        let rays = aimed_rays(&tree, &cells, 0x0A0B_0C0D_0E0F_1011, 2000, true);
        assert!(rays.iter().any(|r| r.1.contains(&0.0)), "no zero component");
        let mut differ = 0usize;
        for (origin, dir, dist) in rays {
            let got = tree.cast_view(&view(origin, dist as f32 + 1.0), f32_dir(dir));
            let want = tree.cast(origin, dir, dist + 1.0, 0.0, u32::MAX);
            if !same_hit(got, want) {
                differ += 1;
            }
            if let Some(h) = got {
                assert!(cell_past_entry_holds(&tree, origin, dir, &h), "{h:?} from {origin:?} along {dir:?}");
            }
        }
        eprintln!("axis-aligned cast_view vs cast: {differ} differ of 2000");
        assert!(differ * 200 < 2000, "{differ}");
    }

    #[test]
    fn t_min_skips_the_near_hits() {
        let tree = fixture();
        let mut kept = 0usize;
        for (origin, dir) in random_rays(0x3C6E_F372_FE94_F82B, 1500) {
            let d = f32_dir(dir);
            let all = tree.cast_view(&view(origin, 120.0), d);
            for t_min in [5.0f32, 30.0] {
                let got = tree.cast_view(&MarchView { t_min, ..view(origin, 120.0) }, d);
                if let Some(h) = got {
                    assert!(h.t >= f64::from(t_min) - 1e-4, "{h:?} is nearer than t_min {t_min}");
                    assert_ne!(h.block, 0, "{h:?}");
                    assert!(cell_past_entry_holds(&tree, origin, dir, &h), "{h:?} from {origin:?} along {dir:?}");
                }
                // A hit already past t_min is the same hit with t_min.
                if let Some(a) = all.filter(|a| a.t >= f64::from(t_min) + 0.02) {
                    kept += 1;
                    let g = got.unwrap_or_else(|| panic!("{a:?} lost at t_min {t_min} from {origin:?} along {dir:?}"));
                    assert_eq!(g.block, a.block, "from {origin:?} along {dir:?}, t_min {t_min}");
                    assert!((g.t - a.t).abs() < 0.02, "{g:?} vs {a:?} from {origin:?} along {dir:?}");
                }
            }
        }
        eprintln!("t_min: {kept} hits past t_min kept as they were");
        assert!(kept > 100, "{kept}");
    }

    #[test]
    fn excluded_chunks_are_air_to_the_march() {
        let tree = floor_fixture();
        let cam_chunk = [2i32, 6, 2];
        let r2 = 9i64;
        // Solid cells across the slab, every 7th column and every 5th layer.
        let cells: Vec<[i64; 3]> = (0i64..128)
            .step_by(7)
            .flat_map(|x| (0i64..64).step_by(5).flat_map(move |y| (0i64..128).step_by(7).map(move |z| [x, y, z])))
            .collect();
        let rays = aimed_rays(&tree, &cells, 0x51A9_0000_0000_0001, 2000, false);
        assert_eq!(rays.len(), 2000);
        let (mut agree, mut clip, mut only, mut changed) = (0usize, 0usize, 0usize, 0usize);
        for (origin, dir, dist) in rays {
            let len = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
            let unit = dir.map(|v| v / len);
            let max_t = dist + 1.0;
            let sphere = MarchView {
                exclude: true,
                cam_chunk,
                radius2: r2,
                ..view(origin, max_t as f32)
            };
            let got = tree.cast_view(&sphere, f32_dir(dir));
            let plain = tree.cast_view(&view(origin, max_t as f32), f32_dir(dir));
            if got != plain {
                changed += 1;
            }
            if let Some(h) = got {
                assert_ne!(h.block, 0, "{h:?}");
                // The cell it enters lies outside the sphere.
                let p = [0, 1, 2].map(|a| origin[a] + unit[a] * (h.t + 1e-3));
                let chunk = p.map(|v| ((v * 2.0).floor() as i64).div_euclid(16));
                assert!(chunk_dist2(chunk, cam_chunk.map(i64::from)) > r2, "{h:?} enters an excluded chunk");
            }
            let want = brute_excluded(&tree, origin, unit, max_t, cam_chunk.map(i64::from), r2);
            match against_march(origin, unit, got, want) {
                March::Agree => agree += 1,
                March::CornerClip => clip += 1,
                March::OnlyCast => only += 1,
            }
        }
        eprintln!("excluded vs brute: {agree} agree, {clip} corner clips, {only} only cast; the sphere changed {changed} of 2000 rays");
        assert!(changed > 200, "the sphere changed only {changed} rays: the test does not reach it");
        assert!(only < 30, "{only}");
    }

    #[test]
    fn footprint_hits_are_never_air() {
        let tree = fixture();
        let mut hits = 0usize;
        for footprint in [0.002f32, 0.05, 0.5] {
            for (origin, dir) in random_rays(0xBB67_AE85_84CA_A73B, 1000) {
                let v = MarchView::at(origin, 0.0, 120.0, footprint, u32::MAX);
                if let Some(h) = tree.cast_view(&v, f32_dir(dir)) {
                    assert_ne!(h.block, 0, "{h:?} at footprint {footprint} from {origin:?} along {dir:?}");
                    assert!(h.steps <= 512, "{h:?}");
                    hits += 1;
                }
            }
        }
        eprintln!("footprint: {hits} hits over three footprints");
        assert!(hits > 200, "{hits}");
    }

    #[test]
    fn view_max_steps_bounds_the_walk() {
        let tree = fixture();
        let mut deep = 0usize;
        for (origin, dir) in random_rays(0x1F83_D9AB_FB41_BD6B, 1000) {
            let d = f32_dir(dir);
            assert_eq!(tree.cast_view(&MarchView::at(origin, 0.0, 120.0, 0.0, 0), d), None);
            let Some(h) = tree.cast_view(&view(origin, 120.0), d) else {
                continue;
            };
            if h.steps >= 2 {
                deep += 1;
                let short = MarchView::at(origin, 0.0, 120.0, 0.0, h.steps - 1);
                assert_eq!(tree.cast_view(&short, d), None, "{h:?} needs {} steps", h.steps);
            }
            let exact = MarchView::at(origin, 0.0, 120.0, 0.0, h.steps);
            assert_eq!(tree.cast_view(&exact, d), Some(h));
        }
        eprintln!("max_steps: {deep} hits need two or more steps");
        assert!(deep > 50, "{deep}");
    }

    #[test]
    fn the_loop_bound_holds_on_pathological_rays() {
        let tree = fixture();
        let mut s = 0x2F4B_9C1D_8E7A_3B05u64;
        let mut hits = 0usize;
        for _ in 0..3000 {
            // Over the fixture (x and z -50 to 250 m, y -10 to 80 m), so the walk meets its solid cells.
            let origin = [
                -50.0 + 300.0 * unit(&mut s),
                -10.0 + 90.0 * unit(&mut s),
                -50.0 + 300.0 * unit(&mut s),
            ];
            // Each component is 10^-12 to 1 in size, with a random sign: some are nearly zero.
            let dir = [0, 1, 2].map(|_| {
                let mag = 10f64.powf(-12.0 + 12.0 * unit(&mut s));
                if next(&mut s) & 1 == 0 { mag } else { -mag }
            });
            let max_t = (1.0 + 5000.0 * unit(&mut s)) as f32;
            let v = MarchView::at(origin, 0.0, max_t, 0.0, u32::MAX);
            if let Some(h) = tree.cast_view(&v, f32_dir(dir)) {
                assert!(h.steps <= 512, "{h:?} from {origin:?} along {dir:?}");
                assert_ne!(h.block, 0, "{h:?}");
                assert!(h.t >= 0.0 && h.t <= f64::from(max_t), "{h:?} past max_t {max_t}");
                hits += 1;
            }
        }
        // Zero, NaN and infinite directions are None, not a panic.
        let v = view([100.0, 600.0, 100.0], 200.0);
        assert_eq!(tree.cast_view(&v, [0.0, 0.0, 0.0]), None);
        assert_eq!(tree.cast_view(&v, [f32::NAN, 0.0, 0.0]), None);
        assert_eq!(tree.cast_view(&v, [f32::INFINITY, 0.0, -1.0]), None);
        eprintln!("pathological rays: {hits} hits of 3000");
        assert!(hits > 20, "{hits}");
    }
}
