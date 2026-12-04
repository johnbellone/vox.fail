//! Value noise: smooth, seeded noise over a lattice, from a seed, the same on every machine.
//!
//! The weather's wind and the fog's billows both use it. The lattice hash is integer maths, so
//! a given point and seed give the same bits on every platform (native and wasm32 alike).

/// A pseudo-random value in 0..1 for one lattice point. Integer hashing only, so the result is
/// bit-identical everywhere.
pub fn lattice_hash(i: i32, j: i32, k: i32, seed: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(0x8da6_b343) ^ (j as u32).wrapping_mul(0xd816_3841) ^ (k as u32).wrapping_mul(0xcb1a_b31f) ^ seed;
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65535.0
}

/// Smooth value noise, 0..1, periodic in x and z: the lattice repeats every `period` cells
/// across x and z, so tiles built from it join without a seam. `y` does not wrap.
pub fn value_noise_periodic(x: f32, y: f32, z: f32, period: i32, seed: u32) -> f32 {
    let (i, j, k) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    // Smoothstep weights, so the noise has no visible cell edges.
    let s = |v: f32| {
        let t = v - v.floor();
        t * t * (3.0 - 2.0 * t)
    };
    let (u, v, w) = (s(x), s(y), s(z));
    let h = |di: i32, dj: i32, dk: i32| lattice_hash((i + di).rem_euclid(period), j + dj, (k + dk).rem_euclid(period), seed);
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let c = |dj: i32, dk: i32| l(h(0, dj, dk), h(1, dj, dk), u);
    l(l(c(0, 0), c(1, 0), v), l(c(0, 1), c(1, 1), v), w)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Recorded from the two copies this module replaced (weather::noise before its `* 2.0 - 1.0`,
    // and outdoors::tiled_noise), before the change; compared by bits so any drift shows.
    // Inputs: (x, y, z, period, seed). The second and fourth have a negative coordinate or a
    // lattice cell that wraps past the period.
    const CASES: [(f32, f32, f32, i32, u32); 5] = [
        (0.5, 0.25, 0.75, 4, 17),
        (-1.5, 2.3, -0.2, 8, 18),
        (7.9, 1.0, 3.4, 4, 17),
        (3.999, -0.5, 15.5, 16, 19),
        (12.25, 0.0, -7.125, 8, 0),
    ];

    #[test]
    fn periodic_noise_matches_the_recorded_outdoors_values() {
        let want: [u32; 5] = [1057046269, 1056042820, 1053806183, 1057305593, 1055362348];
        for ((x, y, z, p, s), bits) in CASES.into_iter().zip(want) {
            assert_eq!(value_noise_periodic(x, y, z, p, s).to_bits(), bits, "at {:?}", (x, y, z, p, s));
        }
    }

    #[test]
    fn periodic_noise_scaled_matches_the_recorded_weather_values() {
        let want: [u32; 5] = [1008696960, 3177253824, 3191916132, 1025933088, 3183711904];
        for ((x, y, z, p, s), bits) in CASES.into_iter().zip(want) {
            let got = value_noise_periodic(x, y, z, p, s) * 2.0 - 1.0;
            assert_eq!(got.to_bits(), bits, "at {:?}", (x, y, z, p, s));
        }
    }

    #[test]
    fn the_lattice_repeats_every_period_across_x_and_z() {
        // one cell past the period is the cell at 0 again, so the tile joins. The inputs are
        // exact in f32 (quarters), so adding the period does not round the fraction.
        let exact: [(f32, f32, f32, i32, u32); 3] = [(0.5, 0.25, 0.75, 4, 17), (-1.5, 2.25, -0.5, 8, 18), (3.75, 1.0, 6.125, 4, 19)];
        for (x, y, z, p, s) in exact {
            let a = value_noise_periodic(x, y, z, p, s);
            let b = value_noise_periodic(x + p as f32, y, z, p, s);
            let c = value_noise_periodic(x, y, z + p as f32, p, s);
            assert_eq!(a.to_bits(), b.to_bits());
            assert_eq!(a.to_bits(), c.to_bits());
        }
    }

    #[test]
    fn lattice_hash_is_in_unit_range() {
        for i in -3..3 {
            for j in -3..3 {
                let h = lattice_hash(i, j, i - j, 9);
                assert!((0.0..=1.0).contains(&h));
            }
        }
    }
}
