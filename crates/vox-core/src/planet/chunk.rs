//! One chunk of a planet tile's ground, made from the map's columns when it is needed (ADR 0007
//! decisions 2 and 4; `docs/design/planet.md`, "Blocks"). A tile's ground is not stored: the map
//! gives each column's height, water and biome, and the blocks of a chunk follow from those by the
//! rules `terrain::fill` uses for a flat tile. Only edits are kept ("Storage: edits only"), so the
//! world server and the edge view can each make any chunk of a tile and agree on it.
//!
//! For each column, with `h` its height and `w` its water top: the top block at `h`, the biome's
//! under block for `under_m` below it, its deep block below that; above `h` up to `w`, water, or
//! snow where the column is an ice cap (an ice sheet); air above `w`.

use super::{Column, Planet};
use crate::biome;
use crate::terrain::{TILE, mix};
use crate::world::{CHUNK, Chunk, ChunkKey, World};

/// The palette ids of the ground's blocks, looked up once per palette. A name the palette lacks
/// is `None`: that block is left out, as `terrain::fill` leaves it out. Id = position + 1; 0 is air.
struct Blocks {
    /// Per biome id.
    biomes: Vec<BiomeBlocks>,
    water: Option<u16>,
    snow: Option<u16>,
}

struct BiomeBlocks {
    /// The top blocks; a column with more than one picks one by hash.
    tops: Vec<Option<u16>>,
    under: Option<u16>,
    /// How deep `under` goes, in blocks.
    depth: i32,
    deep: Option<u16>,
}

impl Blocks {
    fn new(palette: &[String]) -> Blocks {
        let id = |name: &str| palette.iter().position(|n| n == name).map(|i| i as u16 + 1);
        Blocks {
            biomes: biome::table()
                .biomes
                .iter()
                .map(|b| BiomeBlocks {
                    tops: b.ground.top.iter().map(|n| id(n)).collect(),
                    under: id(&b.ground.under),
                    depth: crate::whole_blocks(b.ground.under_m),
                    deep: id(&b.ground.deep),
                })
                .collect(),
            water: id("water"),
            snow: id("snow"),
        }
    }
}

/// One column's ground, ready to fill: where its layers stop and which blocks they are.
#[derive(Clone, Copy)]
struct Layers {
    /// The top solid block's height.
    height: i64,
    /// The water's top; equal to `height` when there is no water.
    water: i64,
    ice: bool,
    top: Option<u16>,
    under: Option<u16>,
    depth: i32,
    deep: Option<u16>,
}

/// Map x (or z) of block `local` in tile `t`, where `local` is tile-local as [`Planet::column`]
/// takes it. Clamped to `i32`, so a key far outside the map gives an edge column, not an overflow.
fn map_coord(t: i32, local: i64) -> i32 {
    (i64::from(t) * i64::from(TILE) + local).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The chunk keys along one axis that overlap blocks `lo..hi`, first and last. None when the
/// range is empty.
fn key_span(lo: i32, hi: i32) -> Option<(i32, i32)> {
    if hi <= lo {
        return None;
    }
    let last = (i64::from(hi) - 1).div_euclid(i64::from(CHUNK));
    Some((lo.div_euclid(CHUNK), last as i32))
}

/// The layers of one column at map position `(mx, mz)`.
fn layers(seed: u64, mx: i32, mz: i32, col: &Column, blocks: &Blocks) -> Layers {
    let b = &blocks.biomes[usize::from(col.biome)];
    // a biome with several tops picks one per column, by the same hash `terrain::fill` uses
    let pick = mix(seed ^ ((mx as u64) << 32) ^ (mz as u64)) % b.tops.len().max(1) as u64;
    Layers {
        height: i64::from(col.height),
        water: i64::from(col.water),
        ice: col.ice,
        top: b.tops.get(pick as usize).copied().flatten(),
        under: b.under,
        depth: b.depth,
        deep: b.deep,
    }
}

/// The blocks of chunk `key`, from the layers of its 32 × 32 columns (`cols`, `z` major).
fn fill_chunk(key: ChunkKey, cols: &[Layers], blocks: &Blocks) -> Chunk {
    // i64: a key from outside the map can be far up or down, and its y must not overflow
    let y0 = i64::from(key.0[1]) * i64::from(CHUNK);
    // Fast path: when every column is deep (below its under-layer) through this whole chunk, and
    // they all name the same deep block, the chunk is that block throughout. Most of a tile is
    // like this, so it is made without a cell-by-cell pass.
    let top_y = y0 + i64::from(CHUNK) - 1;
    let deep = cols.first().and_then(|l| l.deep);
    if !cols.is_empty() && cols.iter().all(|l| l.deep == deep && top_y < l.height - i64::from(l.depth)) {
        return Chunk::filled(deep.unwrap_or(0));
    }
    let mut out = Chunk::default();
    for cz in 0..CHUNK {
        for cx in 0..CHUNK {
            let l = cols[(cz * CHUNK + cx) as usize];
            for cy in 0..CHUNK {
                let y = y0 + i64::from(cy);
                let block = if y <= l.height {
                    if y == l.height {
                        l.top
                    } else if y >= l.height - i64::from(l.depth) {
                        l.under
                    } else {
                        l.deep
                    }
                } else if y <= l.water {
                    // an ice sheet: the water's top is snow, not water
                    if l.ice && y == l.water {
                        blocks.snow
                    } else {
                        blocks.water
                    }
                } else {
                    None
                };
                // the cell is given in chunk-local coordinates; `Chunk::set` takes them as they are
                if let Some(b) = block {
                    out.set([cx, cy, cz], b);
                }
            }
        }
    }
    out
}

impl Planet {
    /// The layers of the 32 × 32 columns of chunk column `(kx, kz)` of `tile`, `z` major.
    fn chunk_column(&self, tile: [i32; 2], kx: i32, kz: i32, blocks: &Blocks) -> Vec<Layers> {
        let mut out = Vec::with_capacity((CHUNK * CHUNK) as usize);
        for cz in 0..CHUNK {
            for cx in 0..CHUNK {
                let mx = map_coord(tile[0], i64::from(kx) * i64::from(CHUNK) + i64::from(cx));
                let mz = map_coord(tile[1], i64::from(kz) * i64::from(CHUNK) + i64::from(cz));
                let col = self.column(mx, mz);
                // hashed on the wrapped column (as `column` itself is), so the same ground gets
                // the same top whichever tile, or lap of the map, it is reached from
                out.push(layers(self.seed, self.u_of(mx) as i32, mz, &col, blocks));
            }
        }
        out
    }

    /// Chunk `key` of tile `tile`'s ground: its blocks as the columns give them (see the module
    /// doc). Blocks are looked up by name in `palette`; a name it lacks is left out. Empty where
    /// the chunk is above the ground and the water.
    pub fn chunk(&self, tile: [i32; 2], key: ChunkKey, palette: &[String]) -> Chunk {
        let blocks = Blocks::new(palette);
        let cols = self.chunk_column(tile, key.0[0], key.0[2], &blocks);
        fill_chunk(key, &cols, &blocks)
    }

    /// Puts the chunks of `tile`'s ground that overlap `world.bounds` into `world`, skipping any
    /// that are empty. Each chunk replaces what the world had there, so call it on a world with no
    /// edits in those chunks. The columns of a chunk column are made once and shared by every
    /// chunk of it, and a chunk column's chunks above its highest block are not made.
    pub fn fill(&self, world: &mut World, tile: [i32; 2], palette: &[String]) {
        let b = world.bounds;
        let (Some((kx0, kx1)), Some((kz0, kz1)), Some((ky0, _))) = (
            key_span(b.lo[0], b.hi[0]),
            key_span(b.lo[2], b.hi[2]),
            key_span(b.lo[1], b.hi[1]),
        ) else {
            return;
        };
        let blocks = Blocks::new(palette);
        let top_bound = i64::from(b.hi[1]) - 1;
        for kz in kz0..=kz1 {
            for kx in kx0..=kx1 {
                let cols = self.chunk_column(tile, kx, kz, &blocks);
                let top = cols
                    .iter()
                    .map(|l| l.height.max(l.water))
                    .max()
                    .unwrap_or(i64::MIN);
                let top = top.min(top_bound);
                if top < i64::from(b.lo[1]) {
                    continue;
                }
                let ky1 = top.div_euclid(i64::from(CHUNK)) as i32;
                for ky in ky0..=ky1 {
                    let key = ChunkKey([kx, ky, kz]);
                    let chunk = fill_chunk(key, &cols, &blocks);
                    if !chunk.is_empty() {
                        world.put_chunk(key, chunk);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planet::Params;
    use crate::world::Bounds;
    use std::collections::HashMap;

    /// A palette with every block name the biome table uses, plus water and snow, sorted.
    fn palette() -> Vec<String> {
        let mut names = vec!["water".to_string(), "snow".to_string()];
        for b in &biome::table().biomes {
            names.extend(b.ground.top.iter().cloned());
            names.push(b.ground.under.clone());
            names.push(b.ground.deep.clone());
        }
        names.sort();
        names.dedup();
        names
    }

    /// A column that is deep through the whole chunk (below its under-layer, with the same deep block).
    fn deep_column(deep: Option<u16>) -> Layers {
        Layers { height: 1000, water: 1000, ice: false, top: Some(1), under: Some(2), depth: 3, deep }
    }

    /// Every cell of `a` and `b` is the same block.
    fn same_cells(a: &Chunk, b: &Chunk) -> bool {
        (0..CHUNK).all(|y| (0..CHUNK).all(|z| (0..CHUNK).all(|x| a.get([x, y, z]) == b.get([x, y, z]))))
    }

    #[test]
    fn a_deep_stone_chunk_is_the_same_as_one_made_cell_by_cell() {
        let blocks = Blocks { biomes: Vec::new(), water: None, snow: None };
        // chunk 0 is y 0..31: under every column's ground (its deep layer starts 997 down)
        let cols = vec![deep_column(Some(3)); (CHUNK * CHUNK) as usize];
        let fast = fill_chunk(ChunkKey([0, 0, 0]), &cols, &blocks);
        let mut slow = Chunk::default();
        for y in 0..CHUNK {
            for z in 0..CHUNK {
                for x in 0..CHUNK {
                    slow.set([x, y, z], 3);
                }
            }
        }
        assert!(same_cells(&fast, &slow));
        assert_eq!(fast.is_empty(), slow.is_empty());
        // one column that names no deep block breaks the run: the chunk is made cell by cell, and
        // that column is air
        let mut mixed = cols.clone();
        mixed[5] = deep_column(None);
        let made = fill_chunk(ChunkKey([0, 0, 0]), &mixed, &blocks);
        assert_eq!(made.get([5, 0, 0]), 0);
        assert_eq!(made.get([6, 0, 0]), 3);
    }

    #[test]
    fn filled_zero_is_empty_and_filled_stone_is_solid() {
        assert!(Chunk::filled(0).is_empty());
        let stone = Chunk::filled(3);
        assert!(!stone.is_empty());
        assert_eq!(stone.get([31, 31, 31]), 3);
    }

    fn ids_of(palette: &[String]) -> HashMap<&str, u16> {
        palette
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i as u16 + 1))
            .collect()
    }

    /// One cell by the rules, one column at a time: the column at map `(mx, mz)` gives the
    /// layers, names come from the palette, and a name it lacks is air.
    fn expected(
        planet: &Planet,
        ids: &HashMap<&str, u16>,
        mx: i32,
        mz: i32,
        col: &Column,
        y: i32,
    ) -> u16 {
        let id = |name: &str| ids.get(name).copied().unwrap_or(0);
        let g = &biome::table().biomes[usize::from(col.biome)].ground;
        let (h, w) = (col.height, col.water);
        if y <= h {
            if y == h {
                let pick = mix(planet.seed ^ ((planet.u_of(mx) as i32 as u64) << 32) ^ (mz as u64))
                    % g.top.len().max(1) as u64;
                g.top.get(pick as usize).map_or(0, |n| id(n))
            } else if y >= h - crate::whole_blocks(g.under_m) {
                id(&g.under)
            } else {
                id(&g.deep)
            }
        } else if y <= w {
            if col.ice && y == w {
                id("snow")
            } else {
                id("water")
            }
        } else {
            0
        }
    }

    /// The east edge of the last tile and the west edge of the first are the same ground.
    #[test]
    fn chunks_agree_across_the_wrap() {
        let planet = Planet::new(7, [64, 32], Params::default()).unwrap();
        let pal = palette();
        for (ky, kz) in [(0, 0), (-1, 3), (1, -5)] {
            let east = planet.chunk([64, 10], ChunkKey([-16, ky, kz]), &pal);
            let west = planet.chunk([0, 10], ChunkKey([-16, ky, kz]), &pal);
            assert!(east == west, "a lap of the map later, the same chunk");
            let last = planet.chunk([63, 10], ChunkKey([16, ky, kz]), &pal);
            let first = planet.chunk([0, 10], ChunkKey([-16, ky, kz]), &pal);
            assert!(last == first, "tile 63's x 512.. is tile 0's x -512..");
        }
    }

    #[test]
    fn chunk_matches_column_by_column() {
        let planet = Planet::new(7, [64, 32], Params::default()).unwrap();
        let pal = palette();
        let ids = ids_of(&pal);
        let tile = [3, 5];
        // a 2 × 2 block of chunk columns at the tile's corner: 64 × 64 map columns
        let cols: Vec<Column> = (0..64)
            .flat_map(|lz| (0..64).map(move |lx| (lx, lz)))
            .map(|(lx, lz)| planet.column(map_coord(tile[0], lx), map_coord(tile[1], lz)))
            .collect();
        let top = cols.iter().map(|c| c.height.max(c.water)).max().unwrap();
        let (ky_lo, ky_hi) = ((-256i32).div_euclid(CHUNK), top.div_euclid(CHUNK));
        let mut solid = 0usize;
        for kz in 0..2 {
            for kx in 0..2 {
                for ky in ky_lo..=ky_hi {
                    let chunk = planet.chunk(tile, ChunkKey([kx, ky, kz]), &pal);
                    for cz in 0..CHUNK {
                        for cx in 0..CHUNK {
                            let (lx, lz) = (kx * CHUNK + cx, kz * CHUNK + cz);
                            let col = cols[(lz * 64 + lx) as usize];
                            let (mx, mz) =
                                (map_coord(tile[0], lx.into()), map_coord(tile[1], lz.into()));
                            for cy in 0..CHUNK {
                                let y = ky * CHUNK + cy;
                                let want = expected(&planet, &ids, mx, mz, &col, y);
                                let got = chunk.get([cx, cy, cz]);
                                assert_eq!(
                                    got,
                                    want,
                                    "column ({mx}, {y}, {mz}) of chunk {:?}",
                                    [kx, ky, kz]
                                );
                                solid += usize::from(got != 0);
                            }
                        }
                    }
                }
            }
        }
        assert!(solid > 0, "the window holds no ground at all");
    }

    #[test]
    fn fill_matches_chunk_per_key() {
        let planet = Planet::new(7, [64, 32], Params::default()).unwrap();
        let pal = palette();
        let tile = [3, 5];
        let bounds = Bounds {
            lo: [-64, -256, -64],
            hi: [64, 512, 64],
        };
        let mut world = World::new(bounds, 1000);
        planet.fill(&mut world, tile, &pal);
        let mut any = false;
        for kz in -2..=1 {
            for kx in -2..=1 {
                for ky in -8..=15 {
                    let key = ChunkKey([kx, ky, kz]);
                    let want = planet.chunk(tile, key, &pal);
                    let got = world.chunk(key).cloned().unwrap_or_default();
                    assert!(want == got, "chunk {:?} differs from fill", key.0);
                    any |= !want.is_empty();
                }
            }
        }
        assert!(any, "the window holds no ground at all");
    }

    /// For the 32 × 32 corner of each tile in `tiles`, which must all be ice cap: the block on the
    /// top of each column is snow, whether the top is water (an ice sheet) or ground. Returns how
    /// many columns had water and how many had ground on top.
    fn snow_on_top(planet: &Planet, tiles: impl Iterator<Item = [i32; 2]>) -> (usize, usize) {
        let pal = palette();
        let snow = ids_of(&pal)["snow"];
        let (mut on_water, mut on_ground) = (0, 0);
        for tile in tiles {
            let mut chunks: HashMap<i32, Chunk> = HashMap::new();
            for lz in 0..CHUNK {
                for lx in 0..CHUNK {
                    let col =
                        planet.column(map_coord(tile[0], lx.into()), map_coord(tile[1], lz.into()));
                    assert!(
                        col.ice,
                        "column ({lx}, {lz}) of tile {tile:?} is not an ice cap"
                    );
                    let top = col.height.max(col.water);
                    let ky = top.div_euclid(CHUNK);
                    let chunk = chunks
                        .entry(ky)
                        .or_insert_with(|| planet.chunk(tile, ChunkKey([0, ky, 0]), &pal));
                    assert_eq!(
                        chunk.get([lx, top, lz]),
                        snow,
                        "no snow on top of column ({lx}, {lz}) of tile {tile:?}"
                    );
                    if col.water > col.height {
                        on_water += 1;
                    } else {
                        on_ground += 1;
                    }
                }
            }
        }
        (on_water, on_ground)
    }

    #[test]
    fn ice_cap_has_snow_on_top() {
        // Seed 7's north cap (tile row 0, `ice_rows` 3 tiles deep) is all sea: snow on the water.
        let planet = Planet::new(7, [64, 32], Params::default()).unwrap();
        let (on_water, _) = snow_on_top(&planet, (0..64).map(|i| [i, 0]));
        assert!(on_water > 0, "no ice-cap column with water in tile row 0");
        // With the cap over the whole map, land is ice too: snow on the ground.
        let all_ice = Params {
            ice_rows: 1000,
            ..Params::default()
        };
        let planet = Planet::new(7, [64, 32], all_ice).unwrap();
        let (on_water, on_ground) = snow_on_top(
            &planet,
            (0..64)
                .step_by(5)
                .flat_map(|i| (0..32).step_by(4).map(move |j| [i, j])),
        );
        assert!(
            on_water > 0 && on_ground > 0,
            "water {on_water}, ground {on_ground}: need both"
        );
    }

    /// How long `chunk` takes for 100 surface chunks, in release. Run by hand:
    /// `cargo test -p vox-core planet::chunk::tests::timing --release -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing only; run in release"]
    fn timing_surface_chunks() {
        let planet = Planet::new(7, [64, 32], Params::default()).unwrap();
        let pal = palette();
        let tile = [3, 5];
        let mut keys = Vec::new();
        for kz in 0..10 {
            for kx in 0..10 {
                let col = planet.column(
                    map_coord(tile[0], i64::from(kx) * 32),
                    map_coord(tile[1], i64::from(kz) * 32),
                );
                keys.push(ChunkKey([kx, col.height.div_euclid(CHUNK), kz]));
            }
        }
        let start = std::time::Instant::now();
        let mut solid = 0usize;
        for key in &keys {
            let c = planet.chunk(tile, *key, &pal);
            solid += usize::from(!c.is_empty());
            std::hint::black_box(&c);
        }
        let took = start.elapsed();
        println!(
            "chunk(): {} surface chunks ({solid} with blocks) in {took:?}",
            keys.len()
        );
    }
}
