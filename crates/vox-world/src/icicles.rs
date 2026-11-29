//! Icicles under the edges of snowy roofs (`docs/design/block-state.md`, section 4). Every client
//! derives them from the same rule (`vox_core::icicle`) and the air at the camera, so nothing is
//! sent. A chunk's icicles are built again when the chunk is remeshed, or when the air's snow or
//! temperature moves to another bucket; two chunks a frame, nearest first.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use vox_core::icicle;
use vox_core::world::{Cell, ChunkKey};

use crate::blocks::Blocks;
use crate::client::WorldClient;

/// Most chunks' icicles built in a frame.
const BUILDS_PER_FRAME: usize = 2;
/// The snow bucket: thousandths of cover in steps of this. 250 (the rule's threshold) is a bucket edge.
const SNOW_STEP: u16 = 25;
/// Above a roof's block, how many blocks must be open to the sky (the mesher's own 24).
const SKY_BLOCKS: i32 = 24;

/// What a cell is to an icicle. Only air (block 0) is where one hangs; a solid block is what it
/// hangs from, or what a side is. Glass, water and flames are `Clear`: seen through, so neither a
/// roof (the mesher's sky test skips them too) nor air (no icicle grows in the water).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Air,
    Solid,
    Clear,
}

/// The icicles in a chunk at `origin` (`n` cells a side): each air cell with solid above it, an
/// open top above that solid, and a free side, with its length (`icicle::length`; none where it
/// is 0). `kind` says what a cell is and may be asked about the cells round the chunk. Outside the
/// icicle bands there are none, so nothing is scanned.
pub fn candidates(origin: Cell, n: i32, kind: impl Fn(Cell) -> Kind, snow: u16, temp_dc: i16) -> Vec<(Cell, u8)> {
    let mut out = Vec::new();
    if !icicle::forms(snow, temp_dc) {
        return out;
    }
    let solid = |c: Cell| kind(c) == Kind::Solid;
    for y in 0..n {
        for z in 0..n {
            for x in 0..n {
                let c = [origin[0] + x, origin[1] + y, origin[2] + z];
                if kind(c) != Kind::Air || !solid([c[0], c[1] + 1, c[2]]) {
                    continue;
                }
                let exposed = !(2..=SKY_BLOCKS + 1).any(|k| solid([c[0], c[1] + k, c[2]]));
                let side = |dx: i32, dz: i32| solid([c[0] + dx, c[1], c[2] + dz]);
                if !icicle::is_edge(true, true, side, exposed) {
                    continue;
                }
                let len = icicle::length(c, snow, temp_dc);
                if len > 0 {
                    out.push((c, len));
                }
            }
        }
    }
    out
}

/// The width of each drawn block of an icicle, in blocks, from the top down. Each block is one
/// tier, narrowing, so the icicle reads as a point. The last one is a tip. Under a block wide
/// throughout, so neighbouring cells' icicles do not join into a sheet.
const WIDTHS: [f32; 4] = [0.40, 0.26, 0.16, 0.08];
/// The thin lip the icicle hangs from, in blocks tall: the only piece as wide as the first tier.
const LIP: f32 = 0.15;
/// How far an icicle may sit from the middle of its cell, in blocks, so they are not on a grid.
const JITTER: f32 = 0.15;

/// The salt of the sideways offset. `icicle::length` hashes a cell from salt 0; this one gives the
/// offset its own hash, so a long icicle is not always the one that sits furthest over.
const OFFSET_SALT: u64 = 0x6a09_e667_f3bc_c908;

/// The sideways offset of the icicle in `cell` (x, z), each within `JITTER` blocks of the middle.
/// Taken from the cell's own hash, so the same cell always gets the same icicle.
pub fn offset(cell: Cell) -> (f32, f32) {
    let h = icicle::cell_hash(cell, OFFSET_SALT);
    let unit = |bits: u64| ((bits & 0xffff) as f32 / 65535.0) * 2.0 - 1.0;
    (unit(h) * JITTER, unit(h >> 16) * JITTER)
}

/// How many blocks an icicle `len` quarter-metre steps long is drawn: half of `len`, rounded up,
/// so at most `WIDTHS.len()` (4 blocks, 1 m). 0 for no icicle.
pub fn drawn(len: u8) -> usize {
    usize::from(len).div_ceil(2).min(WIDTHS.len())
}

/// The width of each drawn block of an icicle `len` steps long, top first (see `WIDTHS`).
pub fn tiers(len: u8) -> Vec<f32> {
    WIDTHS[..drawn(len)].to_vec()
}

/// The boxes of an icicle hanging from the top of `cell` (its roof is the block above), each as
/// (min, max) corners in world units of `size` a block: the lip first, then the blocks top down.
/// Each box is centred on the cell's offset (`offset`), so it stays inside its cell.
pub fn boxes(cell: Cell, len: u8, size: f32) -> Vec<([f32; 3], [f32; 3])> {
    if drawn(len) == 0 {
        return Vec::new();
    }
    let roof = (cell[1] + 1) as f32;
    let (ox, oz) = offset(cell);
    let (cx, cz) = (cell[0] as f32 + 0.5 + ox, cell[2] as f32 + 0.5 + oz);
    let block = |w: f32, bottom: f32, top: f32| {
        ([(cx - w / 2.0) * size, bottom * size, (cz - w / 2.0) * size], [(cx + w / 2.0) * size, top * size, (cz + w / 2.0) * size])
    };
    let mut out = vec![block(WIDTHS[0], roof - LIP, roof)];
    let mut top = roof - LIP;
    for w in tiers(len) {
        out.push(block(w, top - 1.0, top));
        top -= 1.0;
    }
    out
}

/// Adds one box's six faces (four corners each, two triangles) to the lists.
fn push_box(pos: &mut Vec<[f32; 3]>, nrm: &mut Vec<[f32; 3]>, idx: &mut Vec<u32>, (lo, hi): ([f32; 3], [f32; 3])) {
    for axis in 0..3 {
        let (a1, a2) = ((axis + 1) % 3, (axis + 2) % 3);
        for high in [false, true] {
            let mut normal = [0.0f32; 3];
            normal[axis] = if high { 1.0 } else { -1.0 };
            let plane = if high { hi[axis] } else { lo[axis] };
            let base = pos.len() as u32;
            for (u, v) in [(lo[a1], lo[a2]), (hi[a1], lo[a2]), (hi[a1], hi[a2]), (lo[a1], hi[a2])] {
                let mut p = [0.0f32; 3];
                p[axis] = plane;
                p[a1] = u;
                p[a2] = v;
                pos.push(p);
                nrm.push(normal);
            }
            idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

/// One mesh of a chunk's icicles, in world units of `size` a block.
fn icicle_mesh(list: &[(Cell, u8)], size: f32) -> Mesh {
    let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
    for &(c, len) in list {
        for b in boxes(c, len, size) {
            push_box(&mut pos, &mut nrm, &mut idx, b);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nrm)
        .with_inserted_indices(Indices::U32(idx))
}

/// One chunk's icicles: the chunk mesh they were built for, the air's buckets, and their entity
/// (none when the chunk has no icicle).
struct Built {
    mesh: Entity,
    air: (u16, i16),
    icicles: Option<Entity>,
}

/// The icicles on screen, by chunk, and the icy material they share.
#[derive(Resource, Default)]
pub struct Icicles {
    /// the world these are for: a new world drops them all
    world: Option<String>,
    built: HashMap<ChunkKey, Built>,
    material: Option<Handle<StandardMaterial>>,
}

/// Every frame: rebuild the icicles of the chunks whose mesh is new (remeshed) or whose air is in
/// another bucket, nearest first, a couple a frame.
#[allow(clippy::too_many_arguments)]
pub fn draw_icicles(
    mut ic: ResMut<Icicles>,
    w: Res<WorldClient>,
    blocks: Option<Res<Blocks>>,
    cams: Query<&Transform, With<crate::WorldCamera>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
    mut grid: Local<Vec<u16>>,
) {
    let here = (w.active() && w.ready).then(|| w.world.clone());
    if ic.world != here {
        for (_, b) in ic.built.drain() {
            if let Some(e) = b.icicles {
                commands.entity(e).try_despawn();
            }
        }
        ic.world = here;
    }
    let Some(blocks) = blocks else { return };
    let Some(pal) = blocks.palette.as_ref() else { return };
    let (Some(air), Ok(cam)) = (w.air(), cams.single()) else { return };
    if ic.world.is_none() {
        return;
    }
    let snow = (air.snow * 1000.0).round().clamp(0.0, 1000.0) as u16;
    let temp_dc = (air.temperature * 10.0).round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
    // outside the icicle bands no chunk has any, so they all share one bucket: a chunk is not
    // rebuilt again as the snow or the air's temperature drifts there
    let bucket = if icicle::forms(snow, temp_dc) { (snow / SNOW_STEP, temp_dc.div_euclid(10)) } else { (0, 0) };

    let meshed: Vec<(ChunkKey, Entity)> = w.chunk_meshes().collect();
    let live: HashSet<ChunkKey> = meshed.iter().map(|(k, _)| *k).collect();
    // chunks no longer meshed (streamed away, or emptied): their icicles go
    ic.built.retain(|k, b| {
        let keep = live.contains(k);
        if !keep && let Some(e) = b.icicles {
            commands.entity(e).try_despawn();
        }
        keep
    });

    let s = pal.size;
    let cam_chunk = ChunkKey::of([(cam.translation.x / s).floor() as i32, (cam.translation.y / s).floor() as i32, (cam.translation.z / s).floor() as i32]);
    let dist2 = |k: &ChunkKey| (0..3).map(|i| i64::from(k.0[i] - cam_chunk.0[i]).pow(2)).sum::<i64>();
    let mut todo: Vec<(ChunkKey, Entity)> = meshed.into_iter().filter(|(k, me)| ic.built.get(k).is_none_or(|b| b.mesh != *me || b.air != bucket)).collect();
    todo.sort_by_key(|(k, _)| dist2(k));

    let n = vox_core::CHUNK;
    let side = (n + 2) as usize;
    for (k, mesh) in todo.into_iter().take(BUILDS_PER_FRAME) {
        if let Some(old) = ic.built.remove(&k).and_then(|b| b.icicles) {
            commands.entity(old).try_despawn();
        }
        let o = k.origin();
        // the chunk and a block all round it, read once; the cells above the chunk are read
        // from the world, as they are beyond the copy
        w.view.copy_region([o[0] - 1, o[1] - 1, o[2] - 1], n + 2, &mut grid);
        let kind = |c: Cell| {
            let l = [c[0] - o[0] + 1, c[1] - o[1] + 1, c[2] - o[2] + 1];
            let id = if l.iter().all(|v| (0..side as i32).contains(v)) {
                grid[(l[1] as usize * side + l[2] as usize) * side + l[0] as usize]
            } else {
                w.view.get(c)
            };
            let local = w.local_id(id);
            // as the mesher reads it: glass, water and flames are not solid
            if local == 0 {
                Kind::Air
            } else if pal.def(local).is_some_and(|d| d.glass || d.liquid || d.flame) {
                Kind::Clear
            } else {
                Kind::Solid
            }
        };
        let list = candidates(o, n, kind, snow, temp_dc);
        let icicles = (!list.is_empty()).then(|| {
            let icy = ic
                .material
                .get_or_insert_with(|| mats.add(StandardMaterial { base_color: Color::srgb(0.82, 0.92, 1.0), alpha_mode: AlphaMode::Opaque, perceptual_roughness: 0.15, cull_mode: None, ..default() }))
                .clone();
            commands
                .spawn((Mesh3d(meshes.add(icicle_mesh(&list, s))), MeshMaterial3d(icy), crate::NoBevel, Name::new(format!("icicles {:?}", k.0))))
                .id()
        });
        ic.built.insert(k, Built { mesh, air: bucket, icicles });
    }
}

pub struct IciclesPlugin;

impl Plugin for IciclesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Icicles>().add_systems(Update, draw_icicles);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A roof: a solid slab of `x` and `z` in 0..4 at y = 5, air round it.
    fn roof(c: Cell) -> bool {
        (0..4).contains(&c[0]) && c[1] == 5 && (0..4).contains(&c[2])
    }

    /// Cells that are solid or air, as a `candidates` kind.
    fn solid_or_air(solid: impl Fn(Cell) -> bool) -> impl Fn(Cell) -> Kind {
        move |c| if solid(c) { Kind::Solid } else { Kind::Air }
    }

    #[test]
    fn drawn_length_is_half_rounded_up_and_at_most_four_blocks() {
        assert_eq!(drawn(0), 0, "no icicle, no blocks");
        let want = [(1, 1), (2, 1), (3, 2), (4, 2), (5, 3), (6, 3), (7, 4), (8, 4)];
        for (len, blocks) in want {
            assert_eq!(drawn(len), blocks, "length {len}");
        }
    }

    #[test]
    fn tiers_taper_to_a_tip() {
        assert!(tiers(0).is_empty(), "no icicle, no tiers");
        assert_eq!(tiers(1), vec![0.40]);
        assert_eq!(tiers(8), vec![0.40, 0.26, 0.16, 0.08]);
        for len in 1..=8u8 {
            let t = tiers(len);
            assert_eq!(t.len(), drawn(len), "length {len}: one tier a block");
            assert!(t.windows(2).all(|p| p[0] > p[1]), "length {len}: each tier narrower");
            assert!(t.iter().all(|w| *w <= 0.40), "length {len}: no tier wider than the first");
        }
    }

    #[test]
    fn boxes_hang_from_the_roof_down_the_length() {
        // the roof's bottom is the top of cell y = 5 + 1 = 6 blocks up: the lip is 0.15 under it
        let b = boxes([0, 5, 0], 5, 1.0);
        assert_eq!(b.len(), 1 + 3, "a lip and three blocks");
        assert_eq!(b[0].1[1], 6.0, "lip top at the roof");
        assert!((b[0].0[1] - 5.85).abs() < 1e-5, "lip is 0.15 tall");
        assert!((b.last().unwrap().0[1] - 2.85).abs() < 1e-5, "three blocks down from the lip's bottom at 5.85");
        assert!(boxes([0, 5, 0], 0, 1.0).is_empty(), "no icicle, no boxes");
    }

    #[test]
    fn boxes_stay_in_their_cell_and_are_not_on_a_grid() {
        let mut centres = std::collections::HashSet::new();
        for x in 0..6 {
            for z in 0..6 {
                let cell = [x, 5, z];
                let (ox, oz) = offset(cell);
                assert!(ox.abs() <= JITTER && oz.abs() <= JITTER, "offset within {JITTER} of the middle");
                centres.insert(((ox * 1000.0) as i32, (oz * 1000.0) as i32));
                for len in 1..=8u8 {
                    for (lo, hi) in boxes(cell, len, 1.0) {
                        assert!(lo[0] >= x as f32 && hi[0] <= x as f32 + 1.0, "x inside the cell");
                        assert!(lo[2] >= z as f32 && hi[2] <= z as f32 + 1.0, "z inside the cell");
                    }
                }
            }
        }
        assert!(centres.len() > 30, "cells get different offsets");
    }

    #[test]
    fn an_icicle_hangs_under_an_exposed_roof_edge_by_the_rule() {
        let snow = 800;
        let temp = -40;
        let list = candidates([0, 0, 0], 12, solid_or_air(|c| roof(c) || c[1] < 0), snow, temp);
        // every icicle is under the roof, at its bottom edge (y = 4), with the rule's length
        assert!(list.iter().all(|(c, _)| c[1] == 4 && (0..4).contains(&c[0]) && (0..4).contains(&c[2])));
        assert!(list.iter().all(|&(c, len)| len == icicle::length(c, snow, temp)));
        assert!(!list.is_empty(), "a 4 by 4 roof has edges with icicles");
    }

    #[test]
    fn no_icicles_without_snow_or_in_a_sealed_cavity() {
        assert!(candidates([0, 0, 0], 12, solid_or_air(|c| roof(c) || c[1] < 0), 0, -40).is_empty(), "no snow, no icicles");
        // a cell with solid on all four sides and above: a sealed cavity gets none
        let sealed = |c: Cell| (0..3).contains(&c[0]) && (0..3).contains(&c[2]) && (0..=5).contains(&c[1]) && c != [1, 4, 1];
        assert!(candidates([0, 0, 0], 12, solid_or_air(sealed), 800, -40).is_empty());
    }

    #[test]
    fn glass_and_water_hold_no_icicle() {
        // the air cell under the roof is water: it is not air, so no icicle hangs in it
        let kind = |c: Cell| if roof(c) || c[1] < 0 { Kind::Solid } else if c == [1, 4, 1] { Kind::Clear } else { Kind::Air };
        let list = candidates([0, 0, 0], 12, kind, 800, -40);
        assert!(list.iter().all(|(c, _)| *c != [1, 4, 1]), "an icicle in water: {list:?}");
        assert!(!list.is_empty(), "the rest of the roof's edge still has icicles");
    }
}
