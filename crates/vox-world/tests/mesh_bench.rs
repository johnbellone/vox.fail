//! Timing harness for a binary greedy mesher (bead vox-5b3.13), against the greedy mesher the
//! client runs. Results and the decision rule: docs/design/binary-greedy-mesher-2026-12.md.
//!
//! Run the timings with `cargo test --release -p vox-world --test mesh_bench -- --ignored --nocapture`
//! (`MESH_BENCH_LEVELS=yard` runs only the listed levels). The correctness test runs in the normal
//! test run. Native only: it reads levels and tiles from disk and times with `Instant`.
//!
//! Each chunk is meshed alone (its neighbours are air), so every mesher sees the same faces. Three
//! meshers are timed on the same chunks:
//! - `mesh_world`, the function the bead names. It passes `merge = false`, so it does no greedy
//!   merging at all.
//! - the client's path: `mesh_cells_with_tables` with `merge = true` and the tables built once, as
//!   `spawn_chunk` does. This is the greedy mesher to beat.
//! - `binary`, a prototype binary greedy mesher for opaque full cubes only (below). It has no AO,
//!   no materials beyond the block id, and no normals or UVs; the comparison is therefore generous
//!   to it.

use std::collections::{HashMap, HashSet};
use std::hint::black_box;
use std::time::Instant;

use bevy::math::IVec3;
use vox_core::level::everywhere;
use vox_core::{CHUNK, Cell, Chunk, ChunkKey, World, terrain};
use vox_world::blocks::{self, MeshTables, Palette};
use vox_world::files;
use vox_world::materials::MaterialIndex;

mod binary {
    //! Each row of a face plane is one `u64`, one bit per block across it, so a bitwise operation
    //! finds the open faces of a whole row. A chunk is 32 blocks across, so a row uses 32 of the 64
    //! bits. Greedy merging then runs on those rows: a run of equal blocks across a row, grown
    //! down the plane while the rows below hold the same run with the same block id.

    pub const N: usize = 32;
    pub type Ids = [u16; N * N * N];

    /// 20 bytes, the same size as the client's packed solid vertex: position, material slot and a
    /// face word.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Vert {
        pub pos: [f32; 3],
        pub slot: u32,
        pub face: u32,
    }

    #[derive(Default, Debug)]
    pub struct Mesh {
        pub verts: Vec<Vert>,
        pub idx: Vec<u32>,
    }

    impl Mesh {
        pub fn quads(&self) -> usize {
            self.idx.len() / 6
        }
    }

    /// Index of the block at (x, y, z) in an [`Ids`].
    #[inline]
    pub fn at(x: usize, y: usize, z: usize) -> usize {
        (y * N + z) * N + x
    }

    /// The point at slice `s` along `axis`, with plane coordinates `t` and `u`: axis 0 is x (t = y,
    /// u = z), axis 1 is y (t = z, u = x), axis 2 is z (t = y, u = x).
    pub fn place<T: Copy>(axis: usize, s: T, t: T, u: T) -> [T; 3] {
        match axis {
            0 => [s, t, u],
            1 => [u, s, t],
            _ => [u, t, s],
        }
    }

    /// Mesh the chunk. `cube[id]` says whether block `id` is an opaque full cube (index 0, air, is
    /// false). Blocks that are not cubes count as air here: the prototype does not draw them.
    pub fn mesh(ids: &Ids, cube: &[bool]) -> Mesh {
        // lines[axis][t][u]: bit s is set when the block at slice s of that line is a cube
        let mut lines = [[[0u64; N]; N]; 3];
        for y in 0..N {
            for z in 0..N {
                for x in 0..N {
                    if cube[usize::from(ids[at(x, y, z)])] {
                        lines[0][y][z] |= 1 << x;
                        lines[1][z][x] |= 1 << y;
                        lines[2][y][x] |= 1 << z;
                    }
                }
            }
        }
        // planes[2 * axis + dir][s][t]: bit u is set when the block at (s, t, u) has an open face
        // (air beyond it) in direction dir (0 is +, 1 is -). A line's open faces are its cubes with
        // air on the far side: `l >> 1` brings the next slice down, and the bit past the chunk is 0.
        let mut planes = [[[0u64; N]; N]; 6];
        for axis in 0..3 {
            for t in 0..N {
                for (u, &l) in lines[axis][t].iter().enumerate() {
                    let mut plus = l & !(l >> 1);
                    let mut minus = l & !(l << 1);
                    while plus != 0 {
                        let s = plus.trailing_zeros() as usize;
                        planes[2 * axis][s][t] |= 1 << u;
                        plus &= plus - 1;
                    }
                    while minus != 0 {
                        let s = minus.trailing_zeros() as usize;
                        planes[2 * axis + 1][s][t] |= 1 << u;
                        minus &= minus - 1;
                    }
                }
            }
        }
        // greedy: per face and slice, take the lowest open bit of a row, widen it while the block id
        // holds, then grow it down the rows while the same bits are open with the same id
        let mut out = Mesh::default();
        for (face, slices) in planes.iter().enumerate() {
            let (axis, dir) = (face / 2, face % 2);
            for (s, plane) in slices.iter().enumerate() {
                let mut rows = *plane;
                let id_at = |t: usize, u: usize| {
                    let [x, y, z] = place(axis, s, t, u);
                    ids[at(x, y, z)]
                };
                for t0 in 0..N {
                    while rows[t0] != 0 {
                        let u0 = rows[t0].trailing_zeros() as usize;
                        let id = id_at(t0, u0);
                        let mut w = 1;
                        while u0 + w < N
                            && ((rows[t0] >> (u0 + w)) & 1) == 1
                            && id_at(t0, u0 + w) == id
                        {
                            w += 1;
                        }
                        let m = ((1u64 << w) - 1) << u0;
                        let mut h = 1;
                        while t0 + h < N
                            && (rows[t0 + h] & m) == m
                            && (u0..u0 + w).all(|u| id_at(t0 + h, u) == id)
                        {
                            h += 1;
                        }
                        for row in &mut rows[t0..t0 + h] {
                            *row &= !m;
                        }
                        emit(&mut out, (axis, dir, s), (t0, u0, w, h), id);
                    }
                }
            }
        }
        out
    }

    /// One quad: four vertices and two triangles. The plane sits on the block's far side for `+`
    /// (`s + 1`) and its near side for `-` (`s`). Winding is not set: the prototype is timed, not drawn.
    fn emit(
        out: &mut Mesh,
        (axis, dir, s): (usize, usize, usize),
        (t0, u0, w, h): (usize, usize, usize, usize),
        id: u16,
    ) {
        let p = (s + 1 - dir) as f32;
        let face = (2 * axis + dir) as u32;
        let base = out.verts.len() as u32;
        let (t_lo, u_lo) = (t0 as f32, u0 as f32);
        let (t_hi, u_hi) = ((t0 + h) as f32, (u0 + w) as f32);
        for (t, u) in [(t_lo, u_lo), (t_hi, u_lo), (t_hi, u_hi), (t_lo, u_hi)] {
            out.verts.push(Vert {
                pos: place(axis, p, t, u),
                slot: u32::from(id),
                face,
            });
        }
        out.idx
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

use binary::N;

/// Repeats of each timed pass; the median is reported.
const RUNS: usize = 3;
/// The padded grid the client copies a chunk into (the chunk and a block all round it).
const P: usize = N + 2;

/// One chunk to mesh, alone in a world of its own (air outside it).
struct Item {
    key: ChunkKey,
    world: World,
    /// every block in it is air or an opaque full cube
    pure: bool,
}

/// Whether block `id` is an opaque full cube: drawn by the opaque part, with no shape of its own.
/// Same test as the mesher's: not glass, liquid or flame, no shape, not a connecting block. (A
/// full cube is a `neighbour` of a connecting block, so `neighbour` is not part of the test.)
fn cube_table(pal: &Palette) -> Vec<bool> {
    let mut out = vec![false];
    for id in 1..=pal.defs.len() {
        let id = id as u16;
        out.push(
            pal.def(id)
                .is_some_and(|d| !d.glass && !d.liquid && !d.flame)
                && pal.shape(id).is_none()
                && pal.connect(id).is_none(),
        );
    }
    out
}

fn is_pure(chunk: &Chunk, o: Cell, cube: &[bool]) -> bool {
    (0..N).all(|y| {
        (0..N).all(|z| {
            (0..N).all(|x| {
                let id = chunk.get([o[0] + x as i32, o[1] + y as i32, o[2] + z as i32]);
                id == 0 || cube.get(usize::from(id)).copied().unwrap_or(false)
            })
        })
    })
}

/// The item for chunk `k` of `world`, or None when it is missing or empty.
fn item(world: &World, k: ChunkKey, cube: &[bool]) -> Option<Item> {
    let chunk = world.chunk(k)?;
    if chunk.is_empty() {
        return None;
    }
    let pure = is_pure(chunk, k.origin(), cube);
    let mut alone = World::new(everywhere(), world.kinds);
    alone.put_chunk(k, chunk.clone());
    Some(Item {
        key: k,
        world: alone,
        pure,
    })
}

/// The non-air blocks of the chunk, lazily, as `spawn_chunk` feeds them to `mesh_cells`.
fn chunk_cells(world: &World, k: ChunkKey) -> impl Iterator<Item = (IVec3, u16)> + '_ {
    let o = k.origin();
    let chunk = world.chunk(k);
    let n = CHUNK;
    (0..n)
        .flat_map(move |y| {
            (0..n).flat_map(move |z| (0..n).map(move |x| [o[0] + x, o[1] + y, o[2] + z]))
        })
        .filter_map(move |p| match chunk.map_or(0, |c| c.get(p)) {
            0 => None,
            id => Some((IVec3::from(p), id)),
        })
}

/// Copy the chunk and a block all round it into `grid` (`P` cubed), as the client does. The
/// border is read from the world; the interior from the chunk.
fn padded(world: &World, k: ChunkKey, grid: &mut Vec<u16>) {
    let o = k.origin();
    let chunk = world.chunk(k);
    grid.clear();
    grid.resize(P * P * P, 0);
    for y in 0..P {
        for z in 0..P {
            for x in 0..P {
                let p = [
                    o[0] + x as i32 - 1,
                    o[1] + y as i32 - 1,
                    o[2] + z as i32 - 1,
                ];
                let inside = (1..=N).contains(&x) && (1..=N).contains(&y) && (1..=N).contains(&z);
                grid[(y * P + z) * P + x] = if inside {
                    chunk.map_or(0, |c| c.get(p))
                } else {
                    world.get(p)
                };
            }
        }
    }
}

/// The client's path: copy into the padded grid, then `mesh_cells_with_tables` with merge on.
/// Returns the opaque faces.
fn client_path(it: &Item, tables: &MeshTables, grid: &mut Vec<u16>) -> usize {
    padded(&it.world, it.key, grid);
    let o = IVec3::from(it.key.origin());
    let grid: &Vec<u16> = grid;
    let get = |p: IVec3| {
        let l = p - o + IVec3::ONE;
        if l.cmpge(IVec3::ZERO).all() && l.cmplt(IVec3::splat(P as i32)).all() {
            grid[((l.y as usize) * P + l.z as usize) * P + l.x as usize]
        } else {
            it.world.get(p.to_array())
        }
    };
    let m =
        blocks::mesh_cells_with_tables(chunk_cells(&it.world, it.key), get, |_| 0, tables, true);
    let n = m.opaque.faces();
    black_box(m);
    n
}

/// Copy the chunk into `ids`, as the prototype's input (the same reads as the client's copy).
fn gather(world: &World, k: ChunkKey, ids: &mut Box<binary::Ids>) {
    let o = k.origin();
    if let Some(chunk) = world.chunk(k) {
        for y in 0..N {
            for z in 0..N {
                for x in 0..N {
                    ids[binary::at(x, y, z)] =
                        chunk.get([o[0] + x as i32, o[1] + y as i32, o[2] + z as i32]);
                }
            }
        }
    }
}

/// Gather the chunk into `ids` and run the prototype. Returns its quads.
fn binary_path(it: &Item, cube: &[bool], ids: &mut Box<binary::Ids>) -> usize {
    gather(&it.world, it.key, ids);
    let m = binary::mesh(ids, cube);
    let n = m.quads();
    black_box(m);
    n
}

/// One timed step: a mesher (or its input copy) for one chunk, returning a count (faces or quads).
type Step<'a> = Box<dyn FnMut(&Item) -> usize + 'a>;

/// Time every step on every chunk, interleaved: for each chunk, each step runs in turn. The
/// machine is shared and its load drifts, so interleaving puts the same drift on every step.
/// One warm-up pass (not recorded), then `RUNS` recorded passes. Returns, per step, the median
/// and the minimum over the passes (ms per chunk), and the mean count per chunk.
fn bench(items: &[&Item], steps: &mut [Step]) -> Vec<(f64, f64, f64)> {
    let n = steps.len();
    let mut ms = vec![vec![0.0f64; RUNS]; n];
    let mut counts = vec![0usize; n];
    for pass in 0..=RUNS {
        for &it in items {
            for (k, step) in steps.iter_mut().enumerate() {
                let t = Instant::now();
                let c = black_box(step(it));
                let dt = t.elapsed().as_secs_f64() * 1e3;
                if pass == 0 {
                    counts[k] += c;
                } else {
                    ms[k][pass - 1] += dt;
                }
            }
        }
    }
    let per = items.len() as f64;
    ms.into_iter()
        .zip(counts)
        .map(|(mut v, c)| {
            v.iter_mut().for_each(|x| *x /= per);
            v.sort_by(f64::total_cmp);
            (v[RUNS / 2], v[0], c as f64 / per)
        })
        .collect()
}

struct Env<'a> {
    pal: &'a Palette,
    rects: &'a HashMap<String, [f32; 4]>,
    index: &'a MaterialIndex,
    tables: &'a MeshTables,
    cube: &'a [bool],
}

/// Time one dataset and print its rows.
fn run(name: &str, items: &[Item], env: &Env) {
    if items.is_empty() {
        println!("{name}: no non-empty chunks");
        return;
    }
    let all: Vec<&Item> = items.iter().collect();
    let pure: Vec<&Item> = items.iter().filter(|i| i.pure).collect();
    let pct = 100.0 * pure.len() as f64 / items.len() as f64;
    println!(
        "{name}: {} non-empty chunks, {} pure opaque cubes ({pct:.0} %)",
        items.len(),
        pure.len()
    );
    let mw = |it: &Item| {
        let m = blocks::mesh_world(&it.world, env.pal, env.rects, env.index);
        let n = m.opaque.faces();
        black_box(m);
        n
    };
    let mut grid_all = Vec::new();
    let mut all_steps: Vec<Step> = vec![
        Box::new(mw),
        Box::new(|it: &Item| client_path(it, env.tables, &mut grid_all)),
    ];
    let ra = bench(&all, &mut all_steps);
    let (wm, wm_min, wf) = ra[0];
    let (cm, cm_min, _) = ra[1];
    println!(
        "  all non-empty, mesh_world (merge off): median {wm:.4} ms/chunk (min {wm_min:.4}), {wf:.0} opaque faces/chunk"
    );
    println!(
        "  all non-empty, client greedy (merge on): median {cm:.4} ms/chunk (min {cm_min:.4})"
    );
    if pure.is_empty() {
        println!("  no pure-cube chunks: the prototype has nothing to mesh here");
        return;
    }
    let mut grid_a = Vec::new();
    let mut grid_b = Vec::new();
    let mut ids_a: Box<binary::Ids> = Box::new([0; N * N * N]);
    let mut ids_b: Box<binary::Ids> = Box::new([0; N * N * N]);
    let mut steps: Vec<Step> = vec![
        Box::new(mw),
        Box::new(|it: &Item| client_path(it, env.tables, &mut grid_a)),
        Box::new(|it: &Item| {
            padded(&it.world, it.key, &mut grid_b);
            grid_b.len()
        }),
        Box::new(|it: &Item| binary_path(it, env.cube, &mut ids_a)),
        Box::new(|it: &Item| {
            gather(&it.world, it.key, &mut ids_b);
            ids_b.len()
        }),
    ];
    let r = bench(&pure, &mut steps);
    let names = [
        "mesh_world (merge off)",
        "client greedy, copy + mesh (merge on)",
        "  copy only (padded grid)",
        "binary prototype, gather + mesh",
        "  gather only",
    ];
    println!(
        "  pure cubes ({} chunks), ms per chunk: median (min), and per chunk:",
        pure.len()
    );
    for (i, (med, min, c)) in r.iter().enumerate() {
        let unit = if i == 1 || i == 3 {
            "faces/quads"
        } else {
            "faces"
        };
        println!(
            "    {:<38} {med:>8.4} ({min:.4})  {c:>7.0} {unit}",
            names[i]
        );
    }
    let (client, binary) = (r[1].0, r[3].0);
    // the whole level, as a rough estimate: the pure chunks on the prototype, the rest on the client's
    // path (its time for them is the all-chunks total minus the pure chunks' share)
    let (n_all, n_pure) = (items.len() as f64, pure.len() as f64);
    if n_all > n_pure {
        let impure = (cm * n_all - client * n_pure) / (n_all - n_pure);
        let mixed = binary * n_pure + impure * (n_all - n_pure);
        println!(
            "  whole level, estimate: client greedy {:.1} ms per pass; binary on the {} pure chunks and the client on the other {} ({impure:.4} ms each): {:.1} ms, {:.2}x",
            cm * n_all,
            pure.len(),
            items.len() - pure.len(),
            mixed,
            cm * n_all / mixed
        );
    }
    let (client_mesh, binary_mesh) = (r[1].0 - r[2].0, r[3].0 - r[4].0);
    println!(
        "  binary vs client greedy: {:.2}x with copy and gather ({:.2}x without: mesh only {:.4} vs {:.4} ms); binary vs mesh_world: {:.2}x",
        client / binary,
        client_mesh / binary_mesh,
        client_mesh,
        binary_mesh,
        r[0].0 / binary
    );
}

fn level_items(
    base: &std::path::Path,
    name: &str,
    pal: &Palette,
    cube: &[bool],
) -> Option<Vec<Item>> {
    let text = match std::fs::read_to_string(base.join("data/levels").join(format!("{name}.json")))
    {
        Ok(t) => t,
        Err(e) => {
            println!("skipped {name}: {e}");
            return None;
        }
    };
    let world = match blocks::load_level_world(&text, pal, None) {
        Ok(w) => w,
        Err(e) => {
            println!("skipped {name}: loading failed: {e}");
            return None;
        }
    };
    Some(
        world
            .keys()
            .into_iter()
            .filter_map(|k| item(&world, k, cube))
            .collect(),
    )
}

/// Surface chunks of noise terrain: `vox_core::terrain::height` (seed 1) over 128 by 128 blocks,
/// stone, dirt and grass only (no water, no trees). Each column's chunk from its bottom up to its
/// top block is filled; a chunk is taken when a column's top block is in it.
fn terrain_items(pal: &Palette, cube: &[bool]) -> Vec<Item> {
    let stone = pal.id("stone").expect("blocks.json has stone");
    let dirt = pal.id("dirt").expect("blocks.json has dirt");
    let grass = pal.id("grass").expect("blocks.json has grass");
    let mut world = World::new(everywhere(), pal.defs.len() as u16);
    let mut keys = HashSet::new();
    for x in 0..128 {
        for z in 0..128 {
            let h = terrain::height(1, x, z);
            let bottom = h.div_euclid(N as i32) * N as i32;
            for y in bottom..=h {
                let id = if y == h {
                    grass
                } else if y >= h - 2 {
                    dirt
                } else {
                    stone
                };
                world.set([x, y, z], id);
            }
            keys.insert(ChunkKey::of([x, h, z]));
        }
    }
    let mut keys: Vec<ChunkKey> = keys.into_iter().collect();
    keys.sort_by_key(|k| (k.0[1], k.0[2], k.0[0]));
    keys.into_iter()
        .filter_map(|k| item(&world, k, cube))
        .collect()
}

/// One chunk with a 3D checkerboard of stone: every face is open and nothing merges. Eight copies,
/// so a pass is long enough to time.
fn checker_items(pal: &Palette, cube: &[bool]) -> Vec<Item> {
    let stone = pal.id("stone").expect("blocks.json has stone");
    let mut world = World::new(everywhere(), pal.defs.len() as u16);
    for y in 0..N as i32 {
        for z in 0..N as i32 {
            for x in 0..N as i32 {
                if (x + y + z) % 2 == 0 {
                    world.set([x, y, z], stone);
                }
            }
        }
    }
    (0..8)
        .filter_map(|_| item(&world, ChunkKey::of([0, 0, 0]), cube))
        .collect()
}

#[test]
#[ignore = "timing harness: cargo test --release -p vox-world --test mesh_bench -- --ignored --nocapture"]
fn mesh_bench() {
    assert_eq!(
        CHUNK as usize, N,
        "the prototype is written for 32-block chunks"
    );
    let base = files::base();
    let index = blocks::read_index(&base);
    let (pal, atlas) =
        blocks::load_palette_atlas(&base, &index).expect("data/blocks.json and its tiles");
    let rects = atlas.rects;
    let tables = MeshTables::new(&pal, &rects, &index);
    let cube = cube_table(&pal);
    let env = Env {
        pal: &pal,
        rects: &rects,
        index: &index,
        tables: &tables,
        cube: &cube,
    };
    println!(
        "mesh_bench: chunk {} blocks, {} runs (median), {} hardware threads, profile {}",
        CHUNK,
        RUNS,
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        if cfg!(debug_assertions) {
            "debug (not valid)"
        } else {
            "release"
        }
    );
    let levels =
        std::env::var("MESH_BENCH_LEVELS").unwrap_or_else(|_| "yard,islands,sea".to_string());
    for name in levels.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(items) = level_items(&base, name, &pal, &cube) {
            run(&format!("level {name}"), &items, &env);
        }
    }
    run(
        "noise terrain (surface chunks, seed 1)",
        &terrain_items(&pal, &cube),
        &env,
    );
    run(
        "checkerboard (worst case, 8 copies)",
        &checker_items(&pal, &cube),
        &env,
    );
}

/// Deterministic pseudo-random blocks: 0 (air) or one of ids 1 to 3, all cubes.
fn random_ids(seed: u64) -> Box<binary::Ids> {
    let mut s = seed.max(1);
    let mut ids: Box<binary::Ids> = Box::new([0; N * N * N]);
    for v in ids.iter_mut() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *v = (s % 4) as u16;
    }
    ids
}

/// The prototype's quads cover exactly the visible faces of the cubes, each once, with the block's
/// id: checked against a plain scan of every face.
#[test]
fn binary_covers_each_visible_face_once() {
    let cube = [false, true, true, true];
    let mut cases: Vec<Box<binary::Ids>> = (1..=4).map(random_ids).collect();
    let mut checker: Box<binary::Ids> = Box::new([0; N * N * N]);
    for y in 0..N {
        for z in 0..N {
            for x in 0..N {
                checker[binary::at(x, y, z)] = if (x + y + z) % 2 == 0 { 2 } else { 0 };
            }
        }
    }
    cases.push(checker);
    for ids in &cases {
        let m = binary::mesh(ids, &cube);
        let solid = |c: [i32; 3]| {
            (0..3).all(|k| (0..N as i32).contains(&c[k]))
                && cube[usize::from(ids[binary::at(c[0] as usize, c[1] as usize, c[2] as usize)])]
        };
        let mut expected = HashSet::new();
        for z in 0..N as i32 {
            for y in 0..N as i32 {
                for x in 0..N as i32 {
                    if !solid([x, y, z]) {
                        continue;
                    }
                    for face in 0..6 {
                        let (axis, dir) = (face / 2, face % 2);
                        let mut n = [x, y, z];
                        n[axis] += if dir == 0 { 1 } else { -1 };
                        if !solid(n) {
                            expected.insert(([x, y, z], face as u32));
                        }
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        for q in 0..m.quads() {
            let base = m.idx[6 * q] as usize;
            let corners = &m.verts[base..base + 4];
            let face = corners[0].face;
            let (axis, dir) = ((face / 2) as usize, (face % 2) as usize);
            let mut lo = [f32::MAX; 3];
            let mut hi = [f32::MIN; 3];
            for v in corners {
                for k in 0..3 {
                    lo[k] = lo[k].min(v.pos[k]);
                    hi[k] = hi[k].max(v.pos[k]);
                }
            }
            assert_eq!(lo[axis], hi[axis], "a quad lies in one plane");
            let p = lo[axis] as i32;
            let solid_at = if dir == 0 { p - 1 } else { p };
            let (k1, k2) = match axis {
                0 => (1, 2),
                1 => (0, 2),
                _ => (0, 1),
            };
            for a in lo[k1] as i32..hi[k1] as i32 {
                for b in lo[k2] as i32..hi[k2] as i32 {
                    let mut c = [0i32; 3];
                    c[axis] = solid_at;
                    c[k1] = a;
                    c[k2] = b;
                    assert!(solid(c), "a quad covers air at {c:?}");
                    assert_eq!(
                        usize::from(ids[binary::at(c[0] as usize, c[1] as usize, c[2] as usize)]),
                        corners[0].slot as usize
                    );
                    assert!(seen.insert((c, face)), "a face is drawn twice at {c:?}");
                }
            }
        }
        assert_eq!(seen, expected, "the quads cover the visible faces exactly");
    }
}
