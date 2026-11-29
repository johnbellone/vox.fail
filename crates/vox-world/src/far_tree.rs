//! The far field's 64-tree in the main world, for the ray-march pass to read
//! (`docs/design/far-march-pass.md`, "Main world"; the tree is `vox_core::tree64`).
//!
//! [`far_tree`] builds the tree from the far tiles the client holds, for the roots near the
//! camera, and keeps the colours of the server's blocks beside it. It runs only while the march
//! is on and the world is ready; otherwise it clears what it built, once.
//!
//! Why a throttle: a rebuild walks every root in reach, so it runs at most once a second, and
//! only when the far tiles, the camera's root or the palette changed.

use std::sync::Arc;

use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::render::{RenderApp, extract_resource::ExtractResource};
use vox_core::{BLOCK_M, tree64::Tree64};

use crate::blocks::{Blocks, block_colours};
use crate::client::WorldClient;
use crate::detail::Detail;

/// A half-metre cell, in metres (the tree's unit: `docs/design/tree64.md`).
const CELL_M: f64 = 0.5;
/// A root (a 512 m cube), in metres.
const ROOT_M: f64 = 512.0;
/// A root's side in half-metre cells.
const ROOT_CELLS: f64 = ROOT_M / CELL_M;
/// Camera cells are clamped to this, so the arithmetic stays far from i64's ends. Far beyond any
/// real position.
const CELL_LIMIT: f64 = (1u64 << 40) as f64;
/// Shortest time between two rebuilds, seconds.
const REBUILD_EVERY: f64 = 1.0;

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
type ColourKey = (usize, usize, String);

/// What the last build was for, and when it ran (seconds, real time).
#[derive(Resource, Default)]
pub struct FarTreeState {
    /// the far version, the camera's root and the palette size of the tree in `FarTreeData`
    built_for: Option<(u64, [i32; 3], usize)>,
    last_build_secs: f64,
    /// the colour table, kept while its key holds
    colours: Option<(ColourKey, Arc<Vec<[f32; 4]>>)>,
}

/// Whether the tree must be built again. Nothing built yet: yes. Otherwise a change in the far
/// version, the camera's root or the palette counts, but only once a second has passed since the
/// last build, so a camera crossing a root line is not rebuilt each frame.
fn rebuild_needed(prev: Option<(u64, [i32; 3], usize)>, now: (u64, [i32; 3], usize), last_secs: f64, now_secs: f64) -> bool {
    match prev {
        None => true,
        Some(p) if p == now => false,
        Some(_) => now_secs - last_secs >= REBUILD_EVERY,
    }
}

/// The root keys on y that hold blocks `lo..hi` (blocks, `hi` exclusive), as an inclusive range.
fn y_roots(lo: i32, hi: i32) -> (i32, i32) {
    let root = |blocks: f64| (blocks * f64::from(BLOCK_M) / ROOT_M).floor() as i32;
    (root(f64::from(lo)), root(f64::from(hi) - 1.0))
}

/// Keeps [`FarTreeData`] in step with the far field: a tree of the roots within the march's reach
/// of the player, and the colours of the server's blocks. Clears it when the march is off or the
/// world is not ready.
pub fn far_tree(
    detail: Option<Res<Detail>>,
    w: Res<WorldClient>,
    blocks: Res<Blocks>,
    mut data: ResMut<FarTreeData>,
    mut state: ResMut<FarTreeState>,
    time: Res<Time<Real>>,
) {
    let d = Detail::of(detail.as_deref());
    let pal = match blocks.palette.as_ref() {
        Some(pal) if w.ready && d.far && d.march => pal,
        _ => {
            if !data.words.is_empty() || !data.colours.is_empty() {
                *data = FarTreeData { generation: data.generation + 1, ..Default::default() };
            }
            state.built_for = None;
            return;
        }
    };

    // the player's feet, in half-metre cells (a cell is 0.5 m: two blocks of BLOCK_M)
    let cell = w.body.pos.map(|v| (f64::from(v) * f64::from(BLOCK_M) / CELL_M).floor().clamp(-CELL_LIMIT, CELL_LIMIT) as i64);
    let root = cell.map(|c| c.div_euclid(ROOT_CELLS as i64) as i32);
    let key = (w.far.version(), root, pal.defs.len());
    let now = time.elapsed_secs_f64();
    if !rebuild_needed(state.built_for, key, state.last_build_secs, now) {
        return;
    }

    let reach = (f64::from(d.march_m) / CELL_M).clamp(0.0, f64::from(1u32 << 30)) as i64;
    let b = w.view.confirmed.bounds;
    let cap = d.tree_mb as usize * 1024 * 1024;
    let started = Instant::now();
    let (tree, report) = Tree64::build(cell, reach, y_roots(b.lo[1], b.hi[1]), |k| w.far.get(k), cap);
    let words = tree.to_words();
    let build_ms = started.elapsed().as_secs_f32() * 1000.0;

    // the colours are the local palette's, moved to the server's ids; built only when the key
    // changes, since reading the tile files is the slow part
    let names = usize::from(*w.block_ids().end());
    let colour_key: ColourKey = (pal.defs.len(), names, w.world.clone());
    let cached = match &state.colours {
        Some((k, c)) if *k == colour_key => Some(c.clone()),
        _ => None,
    };
    let colours = cached.unwrap_or_else(|| {
        let local = block_colours(pal, &crate::files::base().join("assets/blocks/tiles"));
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

    data.words = Arc::new(words);
    data.colours = colours;
    data.roots = report.roots;
    data.left_out = report.left_out;
    data.build_ms = build_ms;
    data.generation += 1;
    crate::note!("[far] tree: {} roots ({} left out), {} words, {} tiles held", report.roots, report.left_out, data.words.len(), w.far.tiles().count());
    state.built_for = Some(key);
    state.last_build_secs = now;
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

    #[test]
    fn rebuild_when_the_far_field_changes_after_a_second() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (6, [0, 0, 0], 40), 10.0, 11.0));
        assert!(!rebuild_needed(prev, (6, [0, 0, 0], 40), 10.0, 10.5), "throttled");
    }

    #[test]
    fn rebuild_when_the_camera_changes_root_after_a_second() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (5, [1, 0, 0], 40), 10.0, 11.0));
        assert!(!rebuild_needed(prev, (5, [0, 0, 1], 40), 10.0, 10.9), "throttled");
    }

    #[test]
    fn rebuild_when_the_palette_changes() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(rebuild_needed(prev, (5, [0, 0, 0], 41), 10.0, 12.0));
    }

    #[test]
    fn no_rebuild_when_nothing_changed() {
        let prev = Some((5, [0, 0, 0], 40));
        assert!(!rebuild_needed(prev, (5, [0, 0, 0], 40), 10.0, 60.0));
    }

    #[test]
    fn the_first_build_is_not_throttled() {
        assert!(rebuild_needed(None, (0, [0, 0, 0], 0), 100.0, 100.0));
    }

    #[test]
    fn y_roots_cover_the_blocks() {
        // 512 m is 2048 blocks: root 0 holds blocks 0..2048
        assert_eq!(y_roots(0, 2048), (0, 0));
        assert_eq!(y_roots(0, 2049), (0, 1));
        assert_eq!(y_roots(-1, 1), (-1, 0));
        assert_eq!(y_roots(-2048, 0), (-1, -1));
    }
}
