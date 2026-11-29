//! Icicles under the edges of a snowy roof (block-state.md §4). Pure and deterministic: every
//! client draws the same icicles from the same cell, snow cover and air temperature, so nothing
//! about them is sent or stored. The lengths are quarter-metre steps (a block is 0.25 m).

/// Icicles need this much snow cover (thousandths of a block's depth): 4/16.
const SNOW_MIN: u16 = 250;
/// Icicles form only between -6.0 and 2.0 °C (keyframe temperature, tenths of a degree).
const TEMP_MIN_DC: i16 = -60;
const TEMP_MAX_DC: i16 = 20;
/// The longest icicle, in quarter-metre steps (2 m).
pub const MAX_LEN: u8 = 8;

/// The SplitMix64 finaliser: one cell's coordinates in, a well-mixed 64-bit value out.
fn splitmix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A hash of a cell (x, y, z), starting from `salt`. Different salts give unrelated hashes of the
/// same cell, so one rule can draw several things in a cell without them moving together (`length`
/// uses salt 0; the drawing's sideways offset uses its own). Negative coordinates hash too (`as u32`
/// keeps their bits).
pub fn cell_hash(cell: [i32; 3], salt: u64) -> u64 {
    cell.iter().fold(salt, |h, &v| splitmix(h.wrapping_add(v as u32 as u64).wrapping_add(0x9e37_79b9_7f4a_7c15)))
}

/// Whether the air is in the icicle bands at all: enough snow cover and a temperature between the
/// two limits. Outside them `length` is 0 for every cell, so a caller can skip the scan.
pub fn forms(snow_thousandths: u16, temp_dc: i16) -> bool {
    snow_thousandths >= SNOW_MIN && (TEMP_MIN_DC..=TEMP_MAX_DC).contains(&temp_dc)
}

/// The length of the icicle in an edge cell, in quarter-metre steps (0-8; 0 is none).
///
/// `snow_thousandths` is the column's snow cover (0-1000) and `temp_dc` the air's temperature in
/// tenths of a degree C. Both come from the keyframe, so the same inputs give the same icicle on
/// every client. The cell's own hash picks a base length and makes about one edge in three a gap.
/// The base length is shortened as the air warms above -2 °C, reaching none at 2 °C; colder air
/// never makes it shorter, so the same cell is never shorter in colder air.
pub fn length(cell: [i32; 3], snow_thousandths: u16, temp_dc: i16) -> u8 {
    if !forms(snow_thousandths, temp_dc) {
        return 0;
    }
    let h = cell_hash(cell, 0);
    if (h >> 32).is_multiple_of(3) {
        return 0;
    }
    let base = (h % (MAX_LEN as u64 + 1)) as f32;
    let over = (temp_dc as f32 / 10.0 + 2.0).max(0.0);
    let scale = (1.0 - over / 4.0).clamp(0.0, 1.0);
    (base * scale).round().clamp(0.0, MAX_LEN as f32) as u8
}

/// Whether an icicle hangs in this air cell: it is air, directly under a solid cell whose top
/// the sky sees (`exposed_top`, the caller's check), and at least one of its four horizontal
/// neighbours is air. That last test makes it an edge: a sealed cavity (solid all round) gets
/// none. `side_solid(dx, dz)` says whether the neighbour at that horizontal offset is solid.
pub fn is_edge(solid_above: bool, air_here: bool, side_solid: impl Fn(i32, i32) -> bool, exposed_top: bool) -> bool {
    if !(solid_above && air_here && exposed_top) {
        return false;
    }
    [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| !side_solid(dx, dz))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 × 10 × 10 block of cells.
    fn cells() -> impl Iterator<Item = [i32; 3]> {
        (0..10).flat_map(|x| (0..10).flat_map(move |y| (0..10).map(move |z| [x, y, z])))
    }

    #[test]
    fn length_is_deterministic() {
        for c in cells() {
            assert_eq!(length(c, 800, -40), length(c, 800, -40));
        }
        assert_eq!(length([-3, 7, -90], 600, -20), length([-3, 7, -90], 600, -20));
    }

    #[test]
    fn no_icicles_without_snow_or_in_warm_air() {
        for c in cells() {
            assert_eq!(length(c, 0, -40), 0, "no snow");
            assert_eq!(length(c, SNOW_MIN - 1, -40), 0, "under 4/16 of snow");
            assert_eq!(length(c, 1000, 20), 0, "2.0 C is the warmest for an icicle, and it is none");
            assert_eq!(length(c, 1000, 21), 0, "above 2.0 C");
            assert_eq!(length(c, 1000, 60), 0, "warm");
            assert_eq!(length(c, 1000, -61), 0, "below -6.0 C");
        }
    }

    #[test]
    fn forms_only_in_the_snow_and_temperature_bands() {
        assert!(forms(SNOW_MIN, TEMP_MIN_DC) && forms(1000, TEMP_MAX_DC));
        assert!(!forms(SNOW_MIN - 1, -40), "under the snow band");
        assert!(!forms(1000, TEMP_MIN_DC - 1) && !forms(1000, TEMP_MAX_DC + 1), "outside the temperature band");
    }

    #[test]
    fn salts_give_unrelated_hashes() {
        let same = cells().filter(|c| cell_hash(*c, 0) == cell_hash(*c, 0x6a09_e667_f3bc_c908)).count();
        assert_eq!(same, 0, "the same cell, two salts");
        assert_eq!(cell_hash([3, 4, 5], 7), cell_hash([3, 4, 5], 7), "deterministic");
    }

    #[test]
    fn lengths_stay_in_bounds() {
        for temp in [-60, -40, -20, 0, 10, 20] {
            for c in cells() {
                assert!(length(c, 1000, temp) <= MAX_LEN);
            }
        }
    }

    #[test]
    fn colder_is_at_least_as_long() {
        let (mut cold, mut warm) = (0u32, 0u32);
        for c in cells() {
            let (a, b) = (length(c, 1000, -60), length(c, 1000, 0));
            assert!(a >= b, "{c:?}: {a} < {b}");
            cold += u32::from(a);
            warm += u32::from(b);
        }
        assert!(cold > warm, "{cold} {warm}");
    }

    #[test]
    fn gaps_exist_and_most_cells_hang() {
        let zero = cells().filter(|c| length(*c, 1000, -40) == 0).count();
        assert!(zero > 100, "gaps: {zero}");
        assert!(zero < 600, "too many gaps: {zero}");
    }

    #[test]
    fn edges_are_air_under_an_exposed_roof_beside_air() {
        let open = |_: i32, _: i32| false;
        assert!(is_edge(true, true, open, true), "the air under a roof edge");
        // one open side is enough: the roof is an edge there
        assert!(is_edge(true, true, |dx, dz| (dx, dz) != (0, 1), true));
        // a sealed cavity has no icicle
        assert!(!is_edge(true, true, |_, _| true, true));
        // no solid above, or the roof is under something else, or the cell is not air
        assert!(!is_edge(false, true, open, true));
        assert!(!is_edge(true, false, open, true));
        assert!(!is_edge(true, true, open, false), "the sky does not reach the top");
    }
}
