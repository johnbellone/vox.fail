//! Benchmark of the far field's octree (`vox_core::octree`) on the built-in levels: how long
//! tiles take to build, how big they are, how fast they encode and decode, and what one block
//! edit costs in the sea. Run it with `cargo run --release -p vox-core --example octree_bench`.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};
use vox_core::octree::{Classes, MAX_DEPTH, TILE_BLOCKS, Tile, TileKey, tile_of};
use vox_core::{CHUNK, World, level, palette_names};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");
const LEVELS: [&str; 3] = ["sea", "islands", "void"];
const DEPTHS: [u8; 3] = [9, 7, 5];
/// Edits timed in the sea (each a random chunk's random cell, set to stone or cleared).
const EDITS: usize = 1000;

struct DepthStats {
    depth: u8,
    /// The shallowest depth any tile was written at (below `depth` only where the node cap cut it).
    min_used: u8,
    encode: Duration,
    bytes: usize,
    bytes_max: usize,
    decode: Duration,
}

struct Stats {
    name: &'static str,
    tiles: usize,
    build: Duration,
    nodes: usize,
    nodes_max: usize,
    /// Mean time of one `update_cell`, for the levels where it is measured.
    edit: Option<Duration>,
    depths: Vec<DepthStats>,
}

fn next(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn bench(name: &'static str, names: &[String], classes: &Classes, stone: u16) -> Result<Stats, String> {
    let text = std::fs::read_to_string(format!("{DIR}/levels/{name}.json")).map_err(|e| e.to_string())?;
    // A level without "bounds" (sea, islands) has blocks anywhere, so it is read whole, as the
    // mesh profile does.
    let bounds = level::bounds(&text).unwrap_or_else(level::everywhere);
    let mut world = World::new(bounds, names.len() as u16);
    level::apply(&text, names, bounds, |c, b| {
        world.set(c, b);
    })?;

    // Tiles covering every loaded chunk, built over the whole chunk height of the world.
    let ys = world.bounds.lo[1].div_euclid(CHUNK)..=(world.bounds.hi[1] - 1).div_euclid(CHUNK);
    let keys: BTreeSet<TileKey> = world.keys().iter().map(|k| tile_of(k.origin())).collect();
    let t0 = Instant::now();
    let mut tiles: HashMap<TileKey, Tile> = HashMap::new();
    for &key in &keys {
        let tile = Tile::build(key, |k| world.chunk(k), ys.clone(), classes);
        tiles.insert(key, tile);
    }
    let build = t0.elapsed();
    let nodes = tiles.values().map(Tile::node_count).sum();
    let nodes_max = tiles.values().map(Tile::node_count).max().unwrap_or(0);

    let mut depths = Vec::new();
    for depth in DEPTHS {
        let mut encode = Duration::ZERO;
        let (mut bytes, mut bytes_max) = (0usize, 0usize);
        let mut min_used = MAX_DEPTH;
        let mut encoded: Vec<(TileKey, Vec<u8>)> = Vec::with_capacity(tiles.len());
        for (&key, tile) in &tiles {
            let t0 = Instant::now();
            let enc = tile.encode(depth);
            encode += t0.elapsed();
            bytes += enc.len();
            bytes_max = bytes_max.max(enc.len());
            // The second byte is the depth the encoding wrote.
            min_used = min_used.min(enc.get(1).copied().unwrap_or(0));
            encoded.push((key, enc));
        }
        let mut decode = Duration::ZERO;
        for (key, enc) in &encoded {
            let t0 = Instant::now();
            Tile::decode(*key, enc, names.len() as u16).map_err(|e| format!("{name} at depth {depth}: {e}"))?;
            decode += t0.elapsed();
        }
        depths.push(DepthStats {
            depth,
            min_used,
            encode,
            bytes,
            bytes_max,
            decode,
        });
    }

    // Edits go last: they change the world and its tiles.
    let edit = if name == "sea" {
        Some(edit_timing(&mut world, &mut tiles, classes, stone))
    } else {
        None
    };

    Ok(Stats {
        name,
        tiles: tiles.len(),
        build,
        nodes,
        nodes_max,
        edit,
        depths,
    })
}

/// Mean time of one `update_cell` after a block edit in the world, over `EDITS` edits. Each edit
/// picks a random cell of a random loaded chunk and sets it to stone, or clears it if it is
/// solid. Only the tile update is timed; the world's own edit is not.
fn edit_timing(world: &mut World, tiles: &mut HashMap<TileKey, Tile>, classes: &Classes, stone: u16) -> Duration {
    let keys = world.keys();
    if keys.is_empty() {
        return Duration::ZERO;
    }
    let mut seed = 0x853C_49E6_748F_EA9Bu64;
    let mut spent = Duration::ZERO;
    for _ in 0..EDITS {
        let chunk = keys[(next(&mut seed) % keys.len() as u64) as usize];
        let origin = chunk.origin();
        let cell = [0, 1, 2].map(|i| origin[i] + (next(&mut seed) % CHUNK as u64) as i32);
        let block = if world.get(cell) == 0 { stone } else { 0 };
        world.set(cell, block);
        let key = tile_of(cell);
        let tile = tiles.entry(key).or_insert_with(|| Tile::new(key));
        let t0 = Instant::now();
        tile.update_cell(cell, |p| world.get(p), classes);
        spent += t0.elapsed();
    }
    spent
}

fn print(rows: &[Stats]) {
    println!("octree_bench: tiles of {TILE_BLOCKS} blocks; depths {DEPTHS:?}; release build");
    println!();
    println!(
        "{:<9} {:>6} {:>10} {:>11} {:>12} {:>10} {:>10}",
        "level", "tiles", "build ms", "nodes", "nodes/tile", "max nodes", "edit ms"
    );
    for r in rows {
        let mean = if r.tiles == 0 { 0.0 } else { r.nodes as f64 / r.tiles as f64 };
        let edit = r.edit.map_or("-".to_string(), |d| format!("{:.4}", ms(d) / EDITS as f64));
        println!(
            "{:<9} {:>6} {:>10.1} {:>11} {:>12.1} {:>10} {:>10}",
            r.name,
            r.tiles,
            ms(r.build),
            r.nodes,
            mean,
            r.nodes_max,
            edit
        );
    }
    println!();
    println!(
        "{:<9} {:>5} {:>9} {:>10} {:>12} {:>13} {:>13} {:>10}",
        "level", "depth", "min used", "encode ms", "bytes", "bytes/tile", "max bytes/tile", "decode ms"
    );
    for r in rows {
        for d in &r.depths {
            let mean = if r.tiles == 0 { 0.0 } else { d.bytes as f64 / r.tiles as f64 };
            println!(
                "{:<9} {:>5} {:>9} {:>10.1} {:>12} {:>13.1} {:>13} {:>10.1}",
                r.name,
                d.depth,
                d.min_used,
                ms(d.encode),
                d.bytes,
                mean,
                d.bytes_max,
                ms(d.decode)
            );
        }
    }
    println!();
    println!("edit ms: mean over {EDITS} update_cell calls in the sea (sea only).");
}

fn main() {
    let blocks = std::fs::read_to_string(format!("{DIR}/blocks.json")).expect("data/blocks.json");
    let names = palette_names(&blocks).expect("the palette");
    let classes = Classes::from_blocks_json(&blocks).expect("the palette's clear blocks");
    let stone = names.iter().position(|n| n == "stone").map_or(1, |i| i as u16 + 1);
    let mut rows = Vec::new();
    for name in LEVELS {
        match bench(name, &names, &classes, stone) {
            Ok(r) => rows.push(r),
            Err(e) => println!("skipped {name}: {e}"),
        }
    }
    print(&rows);
}
