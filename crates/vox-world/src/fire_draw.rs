//! Fire on the world's blocks. A chunk with burning cells gets one flame mesh over them: the same
//! crossed quads the fire block is drawn with (`blocks::flame_quads`). A burning cell is a solid
//! block (leaves, logs, planks), so its flame stands on top of it, in the air above, where the
//! whole flame shows; drawn in the cell itself, most of it would be inside the block. The mesh is
//! rebuilt when the chunk's flames change and is kept apart from the chunk's solid mesh, so a fire
//! never remeshes the blocks (`docs/design/block-state.md`, section 5). Burning plants are not
//! drawn here: the client does not yet know which plant a ground cell roots (block-state.md, spike A).

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use vox_core::state::{ChunkStates, Kind};
use vox_core::world::{Cell, ChunkKey};

use crate::blocks::{Blocks, MeshData, flame_quads};
use crate::client::WorldClient;

/// Most chunks' flame meshes rebuilt in a frame; the rest wait for the next.
const REBUILDS_PER_FRAME: usize = 4;

/// The cell of a state index in chunk `key`. `ChunkStates` keys its cells as the chunk's blocks
/// are laid out: y, then z, then x, each 0 to 31 (`vox_core::world::index`).
pub fn cell_of(key: ChunkKey, idx: u16) -> Cell {
    let n = vox_core::CHUNK;
    let i = i32::from(idx);
    let o = key.origin();
    [o[0] + i % n, o[1] + i / (n * n), o[2] + (i / n) % n]
}

/// The burning cells of chunk `key`, in the chunk's own order (so the same fire gives the same list).
pub fn burning_cells(key: ChunkKey, states: &ChunkStates) -> Vec<Cell> {
    states.iter().filter(|&(_, kind, value)| kind == Kind::Burning && value > 0).map(|(idx, _, _)| cell_of(key, idx)).collect()
}

/// The cells the flames of some burning cells are drawn in: the air above each one, unless the
/// cell above is solid (the flame would be inside a block, out of sight). `solid` is the
/// confirmed world's.
pub fn flame_cells(cells: &[Cell], solid: impl Fn(Cell) -> bool) -> Vec<Cell> {
    cells.iter().map(|c| [c[0], c[1] + 1, c[2]]).filter(|above| !solid(*above)).collect()
}

/// The flame mesh over some flame cells (from [`flame_cells`]), at `size` world units a block (the
/// palette's), in world positions (as the chunk meshes are).
pub fn flame_mesh(cells: &[Cell], size: f32) -> MeshData {
    let mut out = MeshData::default();
    for c in cells {
        flame_quads(&mut out, IVec3::from(*c), size);
    }
    out
}

/// Bumped when the fire on screen may have changed: a burning cell changed, a chunk with fire came,
/// or an edit landed (a block set above a flame hides it). `draw_fire` scans the states only after a
/// bump, or a new world, so a world with no change costs nothing per frame.
#[derive(Resource, Default)]
pub struct FireDirty(pub u64);

impl FireDirty {
    /// Says the fire may have changed (see [`FireDirty`]).
    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// The flame meshes on screen, by chunk: each one's entity and the flame cells it shows.
#[derive(Resource, Default)]
pub struct FireDraw {
    /// the world these are for: a new world drops them all
    world: Option<String>,
    chunks: HashMap<ChunkKey, (Entity, Vec<Cell>)>,
    /// the [`FireDirty`] count the last full scan saw (none: scan)
    seen: Option<u64>,
}

/// Every frame: a flame mesh for each chunk whose burning cells changed, a few a frame, and none
/// for a chunk that has no fire left.
pub fn draw_fire(
    mut fire: ResMut<FireDraw>,
    dirty: Res<FireDirty>,
    w: Res<WorldClient>,
    blocks: Option<Res<Blocks>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
) {
    let here = (w.active() && w.ready).then(|| w.world.clone());
    if fire.world != here {
        for (_, (e, _)) in fire.chunks.drain() {
            commands.entity(e).try_despawn();
        }
        fire.world = here;
        fire.seen = None;
    }
    let Some(blocks) = blocks else { return };
    let Some(pal) = blocks.palette.as_ref() else { return };
    if fire.world.is_none() {
        return;
    }
    let confirmed = &w.view.confirmed;
    // a chunk that is no longer held (its states went with it) loses its flames now, every frame
    fire.chunks.retain(|k, (e, _)| {
        let keep = confirmed.states(*k).is_some();
        if !keep {
            commands.entity(*e).try_despawn();
        }
        keep
    });
    if fire.seen == Some(dirty.0) {
        return;
    }
    let mut live = HashSet::new();
    let mut rebuilt = 0;
    // a chunk left for the next frame (the budget was spent) keeps the scan due
    let mut deferred = false;
    for k in confirmed.state_chunks() {
        let burning = confirmed.states(k).map(|s| burning_cells(k, s)).unwrap_or_default();
        // the flames are compared, not the burning cells, so a block set above a flame (which
        // hides it) rebuilds the mesh too; a chunk whose flames are all covered has none
        let cells = flame_cells(&burning, |c| confirmed.solid(c));
        if cells.is_empty() {
            continue;
        }
        live.insert(k);
        if fire.chunks.get(&k).is_some_and(|(_, shown)| *shown == cells) {
            continue;
        }
        if rebuilt == REBUILDS_PER_FRAME {
            deferred = true;
            continue;
        }
        rebuilt += 1;
        let mesh = flame_mesh(&cells, pal.size);
        let bounds = mesh.bounds();
        let mut e = commands.spawn((
            Mesh3d(meshes.add(mesh.into_gpu_mesh())),
            MeshMaterial3d(blocks.flame.clone()),
            crate::NoBevel,
            Name::new(format!("fire {:?}", k.0)),
        ));
        // (its data lives only on the GPU, so its bounds are given, as the chunk's are)
        if let Some(b) = bounds {
            e.insert(b);
        }
        let e = e.id();
        if let Some((old, _)) = fire.chunks.insert(k, (e, cells)) {
            commands.entity(old).try_despawn();
        }
    }
    // chunks that no longer hold fire (burnt out, or streamed away)
    fire.chunks.retain(|k, (e, _)| {
        let keep = live.contains(k);
        if !keep {
            commands.entity(*e).try_despawn();
        }
        keep
    });
    if !deferred {
        fire.seen = Some(dirty.0);
    }
}

pub struct FirePlugin;

impl Plugin for FirePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FireDraw>().init_resource::<FireDirty>().add_systems(Update, draw_fire);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_index_is_its_cell_in_the_chunk() {
        // chunk (1, 0, 0) starts at x = 32; index = (y * 32 + z) * 32 + x
        let key = ChunkKey([1, 0, 0]);
        let idx = ((2 * 32 + 5) * 32 + 3) as u16;
        assert_eq!(cell_of(key, idx), [35, 2, 5]);
        assert_eq!(cell_of(key, 0), [32, 0, 0]);
    }

    #[test]
    fn only_burning_cells_are_listed_in_order() {
        let key = ChunkKey([0, 0, 0]);
        let mut s = ChunkStates::new();
        s.set(40, Kind::Burning, 500).unwrap();
        s.set(7, Kind::Burning, 300).unwrap();
        s.set(9, Kind::Char, 200).unwrap();
        s.set(11, Kind::Burning, 0).unwrap();
        assert_eq!(burning_cells(key, &s), vec![cell_of(key, 7), cell_of(key, 40)]);
        assert!(burning_cells(key, &ChunkStates::new()).is_empty());
    }

    #[test]
    fn each_burning_cell_is_four_flame_quads() {
        let m = flame_mesh(&[[0, 0, 0], [3, 1, 2]], 0.25);
        assert_eq!(m.faces(), 8);
        assert!(m.pos.iter().all(|p| p.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn a_flame_stands_on_its_block_unless_a_block_covers_it() {
        // a burning block with air above: its flame is in the cell above, so it shows whole
        let cells = flame_cells(&[[4, 9, 4], [5, 9, 4]], |c| c == [5, 10, 4]);
        assert_eq!(cells, vec![[4, 10, 4]]);
        // the flame's quads start at the top of the block (its cell's top, y + 1)
        let m = flame_mesh(&cells, 0.25);
        let lowest = m.pos.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        assert_eq!(lowest, 10.0 * 0.25);
    }
}
