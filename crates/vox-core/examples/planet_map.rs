//! Draws a planet's map as PNG pictures for review (`docs/design/planet.md`, "Versions and
//! tuning"): `height.png`, `biomes.png`, `climate.png` (temperature) and `moisture.png`.
//!
//! Run it with `cargo run --release -p vox-core --example planet_map -- --seed 7 --out /tmp/planet`.
//! Flags, all optional:
//!
//! - `--seed N` (default 7);
//! - `--size WxH` in tiles (default 200x200, as `Planet::new` takes it);
//! - `--out DIR` (default /tmp/planet);
//! - `--scale S`: blocks per pixel (default a quarter of a map cell, so four pixels a cell). The
//!   picture is at most 4096 pixels on each side, so a scale too small for the map is refused.
//!
//! Each pixel samples `Planet::column` at its centre: map block `x = px * S + S / 2 - 512`, and `z`
//! likewise (the coordinates are in the `planet` module doc). Climate is read from the cell that
//! holds the pixel. The legend and the temperature range are printed, so a picture can be read
//! against its numbers.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Instant;

use vox_core::BLOCK_M;
use vox_core::biome;
use vox_core::planet::{Params, Planet};
use vox_core::terrain::{SEA, TILE};

/// The most pixels on a side of a picture: the memory for four pictures stays a few hundred MB.
const MAX_PX: i64 = 4096;

/// One colour per biome id, in order. An id past the end reuses these from the start; the
/// legend prints every biome's colour.
const PALETTE: [[u8; 3]; 16] = [
    [225, 205, 120],
    [60, 140, 60],
    [30, 100, 40],
    [110, 170, 80],
    [170, 190, 90],
    [200, 120, 60],
    [150, 80, 50],
    [120, 110, 100],
    [240, 240, 250],
    [60, 60, 200],
    [200, 60, 60],
    [160, 60, 160],
    [60, 180, 180],
    [250, 120, 180],
    [90, 70, 40],
    [30, 30, 30],
];

/// Sea by depth: pale at the shore, deep blue at the bottom.
const SEA_STOPS: [(f32, [u8; 3]); 2] = [(0.0, [150, 215, 255]), (1.0, [10, 30, 100])];
/// Land by height above sea level: green, then browns, then white on the peaks.
const LAND_STOPS: [(f32, [u8; 3]); 5] = [
    (0.0, [60, 140, 60]),
    (0.4, [130, 150, 70]),
    (0.65, [120, 95, 55]),
    (0.85, [95, 75, 55]),
    (1.0, [250, 250, 250]),
];
/// A river on top of the land.
const RIVER: [u8; 3] = [40, 120, 230];
/// Temperature: blue for the coldest cell in the map, red for the warmest.
const TEMP_STOPS: [(f32, [u8; 3]); 3] = [
    (0.0, [40, 80, 220]),
    (0.5, [240, 240, 240]),
    (1.0, [220, 40, 30]),
];
/// Moisture, 0..=1000: tan when dry, blue when wet.
const MOIST_STOPS: [(f32, [u8; 3]); 3] = [
    (0.0, [210, 180, 120]),
    (0.5, [150, 190, 120]),
    (1.0, [30, 90, 170]),
];

struct Args {
    seed: u64,
    size: [i32; 2],
    out: PathBuf,
    scale: Option<i64>,
}

impl Args {
    fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut a = Args {
            seed: 7,
            size: [200, 200],
            out: PathBuf::from("/tmp/planet"),
            scale: None,
        };
        while let Some(flag) = it.next() {
            let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--seed" => {
                    a.seed = value()?
                        .parse()
                        .map_err(|_| "--seed takes a whole number".to_string())?
                }
                "--size" => {
                    let v = value()?;
                    let (w, h) = v.split_once('x').ok_or("--size takes WxH, in tiles")?;
                    a.size = [
                        w.parse().map_err(|_| "--size: width is not a number")?,
                        h.parse().map_err(|_| "--size: height is not a number")?,
                    ];
                }
                "--out" => a.out = PathBuf::from(value()?),
                "--scale" => {
                    a.scale = Some(
                        value()?
                            .parse()
                            .map_err(|_| "--scale takes a whole number of blocks".to_string())?,
                    )
                }
                "-h" | "--help" => {
                    eprintln!("usage: planet_map [--seed N] [--size WxH] [--out DIR] [--scale S]");
                    std::process::exit(0);
                }
                other => return Err(format!("unknown flag {other}")),
            }
        }
        Ok(a)
    }
}

/// Piecewise linear colour: `t` (clamped to 0..=1) through `stops`, which are sorted by position.
fn ramp(stops: &[(f32, [u8; 3])], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    for pair in stops.windows(2) {
        let ((a_t, a), (b_t, b)) = (pair[0], pair[1]);
        if t <= b_t {
            let k = ((t - a_t) / (b_t - a_t).max(f32::EPSILON)).clamp(0.0, 1.0);
            return std::array::from_fn(|i| {
                let (a, b) = (f32::from(a[i]), f32::from(b[i]));
                (a + (b - a) * k).round() as u8
            });
        }
    }
    stops[stops.len() - 1].1
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Writes an 8-bit RGB PNG (the encoder is the one `vox-art`'s render uses).
fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("{}: PNG header: {e}", path.display()))?;
    writer
        .write_image_data(rgb)
        .map_err(|e| format!("{}: PNG data: {e}", path.display()))?;
    writer
        .finish()
        .map_err(|e| format!("{}: PNG end: {e}", path.display()))?;
    Ok(())
}

fn run() -> Result<(), String> {
    let args = Args::parse(std::env::args().skip(1))?;
    let started = Instant::now();
    let planet = Planet::new(args.seed, args.size, Params::default())?;
    println!(
        "planet seed {} size {}x{} tiles: {}x{} cells of {} blocks, built in {:?}",
        args.seed,
        args.size[0],
        args.size[1],
        planet.grid[0],
        planet.grid[1],
        planet.cell,
        started.elapsed()
    );

    // a pixel is `scale` blocks; the picture covers the whole map, which wraps east to west
    let scale = args.scale.unwrap_or(i64::from((planet.cell / 4).max(1)));
    if scale < 1 {
        return Err("--scale must be at least 1 block".to_string());
    }
    let tile = i64::from(TILE);
    let (map_w, map_h) = (
        i64::from(args.size[0]) * tile,
        i64::from(args.size[1]) * tile,
    );
    let (wpx, hpx) = ((map_w + scale - 1) / scale, (map_h + scale - 1) / scale);
    if wpx > MAX_PX || hpx > MAX_PX {
        return Err(format!(
            "--scale {scale} makes a {wpx}x{hpx} picture; at most {MAX_PX} pixels a side, so use a bigger --scale"
        ));
    }
    let (wpx, hpx) = (wpx as u32, hpx as u32);

    // the climate's colours are scaled to the map's own range, so the range is printed too
    let mut tmin = i16::MAX;
    let mut tmax = i16::MIN;
    for cy in 0..planet.grid[1] {
        for cx in 0..planet.grid[0] {
            let t = planet.temperature_dc(cx, cy);
            tmin = tmin.min(t);
            tmax = tmax.max(t);
        }
    }
    let (tmin_f, tmax_f) = (f32::from(tmin), f32::from(tmax));

    // sea depth and land height, in blocks: a metre is 1 / BLOCK_M blocks
    let per_m = 1.0 / BLOCK_M;
    let sea_depth = f32::from(planet.params.ocean_m) * per_m;
    let land_top =
        (f32::from(planet.params.mountain_m) + f32::from(planet.params.continent_m)) * per_m;
    let biomes = biome::table();

    let n = (wpx as usize) * (hpx as usize) * 3;
    let (mut height, mut biome_px, mut temp, mut moist) =
        (vec![0u8; n], vec![0u8; n], vec![0u8; n], vec![0u8; n]);
    let sampling = Instant::now();
    for py in 0..hpx {
        for px in 0..wpx {
            let x = (i64::from(px) * scale + scale / 2 - 512) as i32;
            let z = (i64::from(py) * scale + scale / 2 - 512) as i32;
            let c = planet.column(x, z);
            let (cx, cy) = planet.cell_of(x, z);
            let t = f32::from(planet.temperature_dc(cx, cy));
            let m = f32::from(planet.moisture(cx, cy));

            let h_rgb = if c.river {
                RIVER
            } else if c.height < SEA {
                ramp(&SEA_STOPS, (SEA - c.height) as f32 / sea_depth.max(1.0))
            } else {
                ramp(&LAND_STOPS, (c.height - SEA) as f32 / land_top.max(1.0))
            };
            let b_rgb = PALETTE[usize::from(c.biome) % PALETTE.len()];
            let t_rgb = ramp(&TEMP_STOPS, (t - tmin_f) / (tmax_f - tmin_f).max(1.0));
            let m_rgb = ramp(&MOIST_STOPS, m / 1000.0);

            let at = ((py as usize) * (wpx as usize) + px as usize) * 3;
            height[at..at + 3].copy_from_slice(&h_rgb);
            biome_px[at..at + 3].copy_from_slice(&b_rgb);
            temp[at..at + 3].copy_from_slice(&t_rgb);
            moist[at..at + 3].copy_from_slice(&m_rgb);
        }
    }
    println!(
        "sampled {wpx}x{hpx} pixels at {scale} blocks each in {:?}",
        sampling.elapsed()
    );

    println!("temperature: {tmin} to {tmax} tenths of a degree C (blue to red)");
    println!("biome legend (id, colour, name):");
    for (i, b) in biomes.biomes.iter().enumerate() {
        println!("  {i:>2}  {}  {}", hex(PALETTE[i % PALETTE.len()]), b.name);
    }
    if biomes.biomes.len() > PALETTE.len() {
        println!(
            "  ids past {} reuse the palette from its start",
            PALETTE.len()
        );
    }

    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
    for (name, rgb) in [
        ("height.png", &height),
        ("biomes.png", &biome_px),
        ("climate.png", &temp),
        ("moisture.png", &moist),
    ] {
        let path = args.out.join(name);
        write_png(&path, wpx, hpx, rgb)?;
        let bytes = std::fs::metadata(&path)
            .map(|m| m.len())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{}  {wpx}x{hpx}  {bytes} bytes", path.display());
    }
    println!("done in {:?}", started.elapsed());
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("planet_map: {e}");
        std::process::exit(1);
    }
}
