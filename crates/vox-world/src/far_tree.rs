//! The far field's 64-tree in the main world, for the ray-march pass to read
//! (`docs/design/far-march-pass.md`, "Main world"; the tree is `vox_core::tree64`).
//!
//! [`far_tree`] builds the tree from the far tiles the client holds, for the roots near the
//! camera, and keeps the colours of the server's blocks beside it. It runs only while the march
//! is on, the world is ready and a camera carries [`FarMarch`]; otherwise it clears what it built,
//! once. On native the build runs on a task (the tiles it reads are cloned first, so the task owns
//! them); on wasm, which has no threads, it runs on the frame and borrows them.
//!
//! Why a throttle: a rebuild walks every root in reach, so it runs at most once a second, and
//! only when the far tiles, the camera's root or the palette changed, or the camera has moved
//! far from the cell the last build used.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::render::{RenderApp, extract_resource::ExtractResource};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use vox_core::{
    BLOCK_M,
    octree::{Tile, TileKey},
    tree64::{BuildReport, Tree64},
};

use crate::WorldCamera;
use crate::blocks::{Blocks, block_colours_from};
use crate::client::WorldClient;
use crate::detail::Detail;
use crate::far_march::FarMarch;

/// A half-metre cell, in metres (the tree's unit: `docs/design/tree64.md`).
const CELL_M: f64 = 0.5;
/// A root (a 512 m cube), in metres.
const ROOT_M: f64 = 512.0;
/// A root's side in half-metre cells.
const ROOT_CELLS: f64 = ROOT_M / CELL_M;
/// A chunk's side in metres: `vox_core::CHUNK` blocks of `BLOCK_M`.
const CHUNK_M: f32 = vox_core::CHUNK as f32 * BLOCK_M;
/// Camera cells are clamped to this, so the arithmetic stays far from i64's ends. Far beyond any
/// real position.
const CELL_LIMIT: f64 = (1u64 << 40) as f64;
/// Shortest time between two rebuilds, seconds.
const REBUILD_EVERY: f64 = 1.0;
/// How far (metres) the camera may move from the cell the last build used before the tree is
/// built again. Roots near the reach's edge are padded for this (see [`build_reach`]).
const REBUILD_MOVE_M: f64 = 128.0;
/// Native builds run on a task; wasm has no threads, so it builds on the frame.
const BUILD_ON_TASK: bool = !cfg!(target_arch = "wasm32");

/// The tree and the colours, as the render world reads them. Rebuilt by [`far_tree`];
/// `generation` goes up with each change, so a reader can tell a new tree from the last one.
/// Extracted to the render world (a clone of the `Arc`s, not a copy of the data).
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct FarTreeData {
    /// the tree's buffer ([`Tree64::to_words`])
    pub words: Arc<Vec<u32>>,
    /// `[2 * id + face]` for each server block id (face 0 top, 1 side): linear rgb, alpha the
    /// glow (0-1). Index 0 is air (zero). Ids past the table read as grey.
    pub colours: Arc<Vec<[f32; 4]>>,
    pub generation: u64,
    /// roots in the tree
    pub roots: usize,
    /// roots with content that did not fit the cap
    pub left_out: usize,
    /// milliseconds the last build took (the tree and its words), for the frame log
    pub build_ms: f32,
}

/// The colour table's key: this app's palette size, the server's block count, and the world (its
/// id map differs from world to world).
type ColourKey = (usize, usize, String, u32);

/// What a tree is built for: the far version, the camera's root and the palette size.
type BuildKey = (u64, [i32; 3], usize);

/// What a build is for, kept until its tree is published.
#[derive(Clone)]
struct Job {
    key: BuildKey,
    /// the camera's cell the build used
    cell: [i64; 3],
    colours: Arc<Vec<[f32; 4]>>,
    /// tiles held when the build started (for the log)
    held: usize,
    /// the world the build read; a result for another world is not shown
    world: String,
}

/// A tree as built: its words, its report and how long the build took.
struct Built {
    words: Vec<u32>,
    report: BuildReport,
    build_ms: f32,
}

/// What the last build was for, and when it ran (seconds, real time).
#[derive(Resource, Default)]
pub struct FarTreeState {
    /// the key of the tree in `FarTreeData`
    built_for: Option<BuildKey>,
    /// the camera's cell that tree was built from
    build_cell: Option<[i64; 3]>,
    last_build_secs: f64,
    /// the colour table, kept while its key holds
    colours: Option<(ColourKey, Arc<Vec<[f32; 4]>>)>,
    /// the build on its task, if one is running (at most one)
    pending: Option<(Job, Task<Built>)>,
}

/// Whether the tree must be built again. Nothing built yet: yes. Otherwise a change in the far
/// version, the camera's root or the palette counts, or the camera has moved more than
/// [`REBUILD_MOVE_M`] from the cell the last build used. Either way only once a second has passed
/// since the last build, so a camera crossing a root line is not rebuilt each frame.
fn rebuild_needed(prev: Option<BuildKey>, now: BuildKey, moved: bool, last_secs: f64, now_secs: f64) -> bool {
    match prev {
        None => true,
        Some(p) if p == now && !moved => false,
        Some(_) => now_secs - last_secs >= REBUILD_EVERY,
    }
}

/// Whether the camera's cell is more than [`REBUILD_MOVE_M`] from the cell a build used. Equal to
/// the limit is not more. The difference is taken in f64, so no cell pair can overflow.
fn moved_past(built: [i64; 3], now: [i64; 3]) -> bool {
    let limit = REBUILD_MOVE_M / CELL_M;
    let d2: f64 = built
        .iter()
        .zip(now.iter())
        .map(|(&a, &b)| {
            let d = (b - a) as f64;
            d * d
        })
        .sum();
    d2 > limit * limit
}

/// Whether a tree is built at all: the detail asks for the far field's march, and a camera carries
/// [`FarMarch`]. With no camera marching there is nothing to draw the tree with.
fn wanted(detail_far_march: bool, camera_marches: bool) -> bool {
    detail_far_march && camera_marches
}

/// Whether a finished build is for a world other than the one held now. Its tree would show the
/// old world's blocks, so it is dropped. (A portal trip changes the world while a build runs.)
fn is_stale(job_world: &str, now_world: &str) -> bool {
    job_world != now_world
}

/// The reach of a build in cells, for the march's `march_m` metres, measured from the cell the
/// build used. The camera may move [`REBUILD_MOVE_M`] from that cell before a rebuild is forced
/// (see [`moved_past`]), so the reach is padded by that move, and by a root's side so the roots
/// at its edge are whole.
fn build_reach(march_m: f32) -> i64 {
    let march = (f64::from(march_m) / CELL_M).clamp(0.0, f64::from(1u32 << 30)) as i64;
    let move_cells = (REBUILD_MOVE_M / CELL_M).ceil() as i64;
    march + move_cells + ROOT_CELLS as i64
}

/// The root keys on y that hold blocks `lo..hi` (blocks, `hi` exclusive), as an inclusive range.
fn y_roots(lo: i32, hi: i32) -> (i32, i32) {
    let root = |blocks: f64| (blocks * f64::from(BLOCK_M) / ROOT_M).floor() as i32;
    (root(f64::from(lo)), root(f64::from(hi) - 1.0))
}

/// Whether tile `key` is in a root the build may read: the root's cube (its 2 × 2 × 2 tiles share
/// it) is within `reach` cells of `cell` on each axis, and its y root is in `y`. A box is a
/// superset of the round reach [`Tree64::build`] uses, so every tile that build reads is cloned,
/// and a few more are cloned with them.
fn in_reach(key: TileKey, cell: [i64; 3], reach: i64, y: (i32, i32)) -> bool {
    let side = ROOT_CELLS as i64;
    // a tile is half a root: root r holds tiles 2r and 2r + 1 on each axis
    let root = key.map(|k| i64::from(k).div_euclid(2));
    if root[1] < i64::from(y.0) || root[1] > i64::from(y.1) {
        return false;
    }
    root.iter().zip(cell.iter()).all(|(&r, &c)| {
        let lo = r * side;
        let hi = lo + side;
        let d = if c < lo {
            lo - c
        } else if c >= hi {
            c - (hi - 1)
        } else {
            0
        };
        d <= reach
    })
}

/// The tile as the far field shows it at `far_depth`: a finer tile is cut by an encode and a
/// decode at that depth, so the tree sees no finer than that. A tile no finer than `far_depth`
/// is returned as it is, borrowed or not, without a copy. `None` when the cut does not decode
/// (an encoding always should).
fn cut_tile<'a>(key: TileKey, tile: Cow<'a, Tile>, far_depth: u8, kinds: u16) -> Option<Cow<'a, Tile>> {
    if far_depth >= tile.depth_limit() {
        return Some(tile);
    }
    Tile::decode(key, &tile.encode(far_depth), kinds).ok().map(Cow::Owned)
}

/// Builds the tree of the roots within `reach` cells of `cell`, from the tiles given (each cut to
/// `far_depth` first). The tiles are owned when the build runs on a task, borrowed when it runs on
/// the frame.
fn build_tree<'a>(tiles: Vec<(TileKey, Cow<'a, Tile>)>, cell: [i64; 3], reach: i64, y: (i32, i32), cap: usize, far_depth: u8, kinds: u16) -> Built {
    let started = Instant::now();
    let held: HashMap<TileKey, Cow<'a, Tile>> = tiles
        .into_iter()
        .filter_map(|(key, tile)| cut_tile(key, tile, far_depth, kinds).map(|t| (key, t)))
        .collect();
    let (tree, report) = Tree64::build(cell, reach, y, |k| held.get(&k).map(|t| &**t), cap);
    let words = tree.to_words();
    Built { words, report, build_ms: started.elapsed().as_secs_f32() * 1000.0 }
}

/// Puts a built tree in [`FarTreeData`] and records what it was built for.
fn publish(data: &mut FarTreeData, state: &mut FarTreeState, job: Job, built: Built) {
    data.words = Arc::new(built.words);
    data.colours = job.colours;
    data.roots = built.report.roots;
    data.left_out = built.report.left_out;
    data.build_ms = built.build_ms;
    data.generation += 1;
    crate::note!("[far] tree: {} roots ({} left out), {} words, {} tiles held", data.roots, data.left_out, data.words.len(), job.held);
    state.built_for = Some(job.key);
    state.build_cell = Some(job.cell);
}

/// Keeps [`FarTreeData`] in step with the far field: a tree of the roots within the march's reach
/// of the player, and the colours of the server's blocks. Clears it when the march is off, no
/// camera marches, or the world is not ready.
pub fn far_tree(
    detail: Option<Res<Detail>>,
    w: Res<WorldClient>,
    blocks: Res<Blocks>,
    marched: Query<(), (With<WorldCamera>, With<FarMarch>)>,
    mut data: ResMut<FarTreeData>,
    mut state: ResMut<FarTreeState>,
    time: Res<Time<Real>>,
) {
    let d = Detail::of(detail.as_deref());
    let pal = match blocks.palette.as_ref() {
        Some(pal) if w.ready && wanted(d.far && d.march, !marched.is_empty()) => pal,
        _ => {
            // a build still running is for a tree nobody wants now: drop it
            state.pending = None;
            if !data.words.is_empty() || !data.colours.is_empty() {
                *data = FarTreeData { generation: data.generation + 1, ..Default::default() };
            }
            state.built_for = None;
            state.build_cell = None;
            return;
        }
    };

    // the player's feet, in half-metre cells (a cell is 0.5 m: two blocks of BLOCK_M)
    let cell = w.body.pos.map(|v| (f64::from(v) * f64::from(BLOCK_M) / CELL_M).floor().clamp(-CELL_LIMIT, CELL_LIMIT) as i64);
    let root = cell.map(|c| c.div_euclid(ROOT_CELLS as i64) as i32);
    let key = (w.far.version(), root, pal.defs.len());
    let now = time.elapsed_secs_f64();

    // a build in flight is published once it is done; nothing else starts until then
    if let Some((job, mut task)) = state.pending.take() {
        match block_on(poll_once(&mut task)) {
            // built for a world we have left: not shown, and the tree is built again below
            Some(_) if is_stale(&job.world, &w.world) => state.built_for = None,
            Some(built) => publish(&mut data, &mut state, job, built),
            None => {
                state.pending = Some((job, task));
                return;
            }
        }
    }

    let moved = state.build_cell.is_some_and(|c| moved_past(c, cell));
    if !rebuild_needed(state.built_for, key, moved, state.last_build_secs, now) {
        return;
    }

    // the march's reach (`march_reach_m`), with the view radius the client asks for standing in
    // for the detail's `view_m`
    let view_m = f32::from(w.view_now().radius) * CHUNK_M;
    let reach = build_reach(crate::far_march::march_reach_m(d.march_m, view_m, d.lod_rings, w.granted_rings()));
    let b = w.view.confirmed.bounds;
    let y = y_roots(b.lo[1], b.hi[1]);
    let cap = d.tree_mb as usize * 1024 * 1024;
    // the merged palette's length, holes included: ids in a pack's range are past the base's
    let kinds = w.block_span();
    let names = usize::from(kinds);

    // the colours are the local palette's, moved to the server's ids; built only when the key
    // changes, since reading the tile files is the slow part
    let colour_key: ColourKey = (pal.defs.len(), names, w.world.clone(), blocks.generation);
    let cached = match &state.colours {
        Some((k, c)) if *k == colour_key => Some(c.clone()),
        _ => None,
    };
    let colours = cached.unwrap_or_else(|| {
        let local = block_colours_from(pal, &blocks.sources);
        let mut table = vec![[0.0f32; 4]; 2 * (names + 1)];
        for s in 1..=names {
            let l = usize::from(w.local_id(s as u16));
            for face in 0..2 {
                table[2 * s + face] = local.get(2 * l + face).copied().unwrap_or([0.0; 4]);
            }
        }
        Arc::new(table)
    });
    state.colours = Some((colour_key, colours.clone()));

    let job = Job { key, cell, colours, held: w.far.tiles().count(), world: w.world.clone() };
    state.last_build_secs = now;
    let far_depth = d.far_depth;

    // only the tiles in reach are read. A task needs its own copies; on wasm the build runs now,
    // so it borrows the tiles and copies nothing.
    if BUILD_ON_TASK {
        let owned: Vec<(TileKey, Cow<'static, Tile>)> = w
            .far
            .tiles()
            .filter(|(k, _, _)| in_reach(*k, cell, reach, y))
            .map(|(k, t, _)| (k, Cow::Owned(t.clone())))
            .collect();
        let task = AsyncComputeTaskPool::get().spawn(async move { build_tree(owned, cell, reach, y, cap, far_depth, kinds) });
        state.pending = Some((job, task));
    } else {
        let borrowed: Vec<(TileKey, Cow<Tile>)> = w
            .far
            .tiles()
            .filter(|(k, _, _)| in_reach(*k, cell, reach, y))
            .map(|(k, t, _)| (k, Cow::Borrowed(t)))
            .collect();
        let built = build_tree(borrowed, cell, reach, y, cap, far_depth, kinds);
        publish(&mut data, &mut state, job, built);
    }
}

/// Adds [`FarTreeData`] and [`FarTreeState`] and the [`far_tree`] system, after the world's
/// receive so it sees this frame's tiles.
pub struct FarTreePlugin;

impl Plugin for FarTreePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FarTreeData>()
            .init_resource::<FarTreeState>()
            .add_systems(Update, far_tree.after(crate::client::receive));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::octree::{Classes, MAX_DEPTH};

    #[test]
    fn rebuild_when_the_far_field_changes_after_a_second() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (6, [0, 0, 0], 40), false, 10.0, 11.0));
        assert!(!rebuild_needed(prev, (6, [0, 0, 0], 40), false, 10.0, 10.5), "throttled");
    }

    #[test]
    fn rebuild_when_the_camera_changes_root_after_a_second() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (5, [1, 0, 0], 40), false, 10.0, 11.0));
        assert!(!rebuild_needed(prev, (5, [0, 0, 1], 40), false, 10.0, 10.9), "throttled");
    }

    #[test]
    fn rebuild_when_the_palette_changes() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (5, [0, 0, 0], 41), false, 10.0, 12.0));
    }

    #[test]
    fn no_rebuild_when_nothing_changed() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(!rebuild_needed(prev, (5, [0, 0, 0], 40), false, 10.0, 60.0));
    }

    #[test]
    fn the_first_build_is_not_throttled() {
        assert!(rebuild_needed(None, (0, [0, 0, 0], 0), false, 100.0, 100.0));
    }

    #[test]
    fn rebuild_when_the_camera_moved_far_from_the_build_cell_after_a_second() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (5, [0, 0, 0], 40), true, 10.0, 11.0), "moved");
        assert!(!rebuild_needed(prev, (5, [0, 0, 0], 40), true, 10.0, 10.5), "throttled");
    }

    #[test]
    fn the_build_cell_move_is_more_than_128_metres() {
        // 128 m is 256 half-metre cells
        assert!(!moved_past([0, 0, 0], [256, 0, 0]), "equal to the limit is not more");
        assert!(moved_past([0, 0, 0], [257, 0, 0]));
        assert!(!moved_past([0, 0, 0], [180, 180, 0]), "diagonal 254.6 cells");
        assert!(moved_past([0, 0, 0], [200, 200, 0]), "diagonal 282.8 cells");
        assert!(moved_past([0, 0, -300], [0, 0, 0]), "either way, and on any axis");
        assert!(moved_past([-(1 << 40), 0, 0], [1 << 40, 0, 0]), "clamped cells do not overflow");
    }

    #[test]
    fn the_tree_is_wanted_only_while_a_camera_marches() {
        assert!(wanted(true, true));
        assert!(!wanted(true, false), "no camera carries FarMarch");
        assert!(!wanted(false, true), "the detail has the march off");
        assert!(!wanted(false, false));
    }

    #[test]
    fn the_reach_is_padded_by_the_move_and_a_root() {
        // a 128 m move is 256 half-metre cells, a root 512 m is 1024 cells: 1280 in all
        assert_eq!(build_reach(0.0), 256 + 1024);
        assert_eq!(build_reach(512.0), 1024 + 256 + 1024, "512 m of march is 1024 cells");
        assert_eq!(build_reach(-5.0), 256 + 1024, "a negative reach is none");
    }

    #[test]
    fn a_build_for_another_world_is_stale() {
        assert!(is_stale("void", "yard"));
        assert!(!is_stale("void", "void"));
    }

    #[test]
    fn y_roots_cover_the_blocks() {
        // 512 m is 2048 blocks: root 0 holds blocks 0..2048
        assert_eq!(y_roots(0, 2048), (0, 0));
        assert_eq!(y_roots(0, 2049), (0, 1));
        assert_eq!(y_roots(-1, 1), (-1, 0));
        assert_eq!(y_roots(-2048, 0), (-1, -1));
    }

    #[test]
    fn a_tile_is_in_reach_when_its_root_is() {
        // tile [0, 0, 0] is root 0: cells 0..1024 on each axis
        assert!(in_reach([0, 0, 0], [5, 5, 5], 0, (0, 0)));
        // tile [1, 0, 0] is also root 0 (its sibling tile)
        assert!(in_reach([1, 0, 0], [5, 5, 5], 0, (0, 0)));
        // root 1 starts at cell 1024: 1024 cells from cell 0, so reach 1024 is enough
        assert!(in_reach([2, 0, 0], [0, 0, 0], 1024, (0, 0)));
        assert!(!in_reach([2, 0, 0], [0, 0, 0], 1023, (0, 0)));
        // far away on x, or on y outside the range
        assert!(!in_reach([0, 0, 0], [5000, 0, 0], 1000, (0, 0)));
        // tile [0, 2, 0] is root 1 on y, outside (0, 0)
        assert!(!in_reach([0, 2, 0], [5, 5, 5], 1 << 20, (0, 0)));
    }

    #[test]
    fn a_tile_cut_to_depth_six_has_depth_six() {
        let mut t = Tile::new([0, 0, 0]);
        t.set_leaf([3, 4, 5], [1; 8], &Classes::all_solid());
        assert_eq!(t.depth_limit(), MAX_DEPTH);
        let cut = cut_tile([0, 0, 0], Cow::Borrowed(&t), 6, 1).expect("the cut decodes");
        assert_eq!(cut.depth_limit(), 6);
        assert_eq!(cut.key(), [0, 0, 0]);
        assert!(cut.node_count() < t.node_count(), "the cut holds fewer nodes");
        let full = cut_tile([0, 0, 0], Cow::Borrowed(&t), 9, 1).expect("depth 9 keeps the tile");
        assert_eq!(full.depth_limit(), 9);
    }

    #[test]
    fn a_cut_no_finer_than_the_tile_is_a_no_op() {
        let mut t = Tile::new([0, 0, 0]);
        t.set_leaf([3, 4, 5], [1; 8], &Classes::all_solid());
        // a borrowed tile at its own depth comes back borrowed: nothing was copied
        let same = cut_tile([0, 0, 0], Cow::Borrowed(&t), t.depth_limit(), 1).expect("kept");
        assert!(matches!(same, Cow::Borrowed(_)));
        assert_eq!(same.node_count(), t.node_count());
        // a tile cut to depth 6 is untouched by a cut at 6 or at 9
        let cut = cut_tile([0, 0, 0], Cow::Borrowed(&t), 6, 1).expect("the cut decodes").into_owned();
        for far in [6u8, 9] {
            let kept = cut_tile([0, 0, 0], Cow::Owned(cut.clone()), far, 1).expect("kept");
            assert_eq!(kept.depth_limit(), 6, "far depth {far}");
            assert_eq!(kept.node_count(), cut.node_count(), "far depth {far}");
        }
    }

    #[test]
    fn a_build_of_one_tile_has_its_root() {
        let mut t = Tile::new([0, 0, 0]);
        t.set_leaf([3, 4, 5], [1; 8], &Classes::all_solid());
        let built = build_tree(vec![([0, 0, 0], Cow::Owned(t))], [3, 4, 5], 0, (0, 0), 1 << 20, 9, 1);
        assert_eq!(built.report.roots, 1);
        assert_eq!(built.report.left_out, 0);
        assert!(built.words.len() > 12, "more than the header");
    }
}
