//! Which block a ray hits: a voxel walk (Amanatides & Woo) through the blocks, then, for a shaped
//! block, a slab test against the boxes it is drawn with (block-catalogue.md, section 7).

use crate::shape::{Box16, UNITS};
use crate::world::{Cell, World};

/// A ray's hit: the block, and the face it came in through (as a unit step). The block
/// to place against it is `cell + normal`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub cell: Cell,
    pub normal: [i32; 3],
    /// how far along the ray, in blocks
    pub distance: f32,
    /// where the ray meets the block, in blocks (on its face, or inside it when the ray starts there)
    pub at: [f32; 3],
}

/// A whole cube, as the boxes of a solid block that has no shape.
const CUBE: [Box16; 1] = [Box16::FULL];

/// The first solid block along `dir` from `origin` (both in blocks) within `max` blocks.
/// A ray starting inside a block hits it, with a zero normal.
pub fn raycast(world: &World, origin: [f32; 3], dir: [f32; 3], max: f32) -> Option<Hit> {
    raycast_with(|c| world.solid(c), origin, dir, max)
}

/// [`raycast`] against any test for "is this block solid". A solid block is a whole cube.
pub fn raycast_with(solid: impl Fn(Cell) -> bool, origin: [f32; 3], dir: [f32; 3], max: f32) -> Option<Hit> {
    raycast_shaped(|c| solid(c).then_some(&CUBE[..]), origin, dir, max)
}

/// The first block along `dir` from `origin` (both in blocks) within `max` blocks whose drawn
/// boxes the ray meets. `boxes(cell)` is `None` for air (the ray goes through) and otherwise the
/// boxes the block is drawn with: a cube is [`Box16::FULL`], a slab its half. A ray that misses
/// a shaped block goes on through its cell, so it passes over a slab's empty half.
pub fn raycast_shaped<'a>(boxes: impl Fn(Cell) -> Option<&'a [Box16]>, origin: [f32; 3], dir: [f32; 3], max: f32) -> Option<Hit> {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if !(len > 1e-9) || !origin.iter().all(|v| v.is_finite()) {
        return None;
    }
    let d = [dir[0] / len, dir[1] / len, dir[2] / len];
    let mut cell = [origin[0].floor() as i32, origin[1].floor() as i32, origin[2].floor() as i32];
    let mut step = [0i32; 3];
    let mut t_max = [f32::INFINITY; 3];
    let mut t_delta = [f32::INFINITY; 3];
    for i in 0..3 {
        if d[i] > 0.0 {
            step[i] = 1;
            t_max[i] = (cell[i] as f32 + 1.0 - origin[i]) / d[i];
            t_delta[i] = 1.0 / d[i];
        } else if d[i] < 0.0 {
            step[i] = -1;
            t_max[i] = (origin[i] - cell[i] as f32) / -d[i];
            t_delta[i] = -1.0 / d[i];
        }
    }
    let mut normal = [0i32; 3];
    let mut t = 0.0;
    loop {
        if let Some(bs) = boxes(cell) {
            // a cube keeps the walk's own entry, as it always did; a shape is met by its boxes
            if bs.len() == 1 && bs[0] == Box16::FULL {
                return Some(Hit { cell, normal, distance: t, at: point(origin, d, t) });
            }
            if let Some((t_hit, n)) = meet_boxes(cell, bs, origin, d) {
                if t_hit > max {
                    return None;
                }
                return Some(Hit { cell, normal: n, distance: t_hit, at: point(origin, d, t_hit) });
            }
        }
        let i = if t_max[0] < t_max[1] {
            if t_max[0] < t_max[2] { 0 } else { 2 }
        } else if t_max[1] < t_max[2] {
            1
        } else {
            2
        };
        t = t_max[i];
        if t > max {
            return None;
        }
        cell[i] += step[i];
        t_max[i] += t_delta[i];
        normal = [0; 3];
        normal[i] = -step[i];
    }
}

/// The point `t` blocks along the unit direction `d` from `origin`.
fn point(origin: [f32; 3], d: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| origin[i] + d[i] * t)
}

/// Where a ray from `origin` along the unit `d` first meets one of `boxes` in `cell`: its
/// distance, and the face it comes in through (zero when it starts inside a box). A slab test on
/// each box, in blocks; the nearest box wins.
fn meet_boxes(cell: Cell, boxes: &[Box16], origin: [f32; 3], d: [f32; 3]) -> Option<(f32, [i32; 3])> {
    let unit = f32::from(UNITS);
    let mut best: Option<(f32, [i32; 3])> = None;
    for b in boxes {
        let mut near = f32::NEG_INFINITY;
        let mut far = f32::INFINITY;
        let mut axis = 0;
        let mut miss = false;
        for i in 0..3 {
            let lo = cell[i] as f32 + f32::from(b.min()[i]) / unit;
            let hi = cell[i] as f32 + f32::from(b.max()[i]) / unit;
            if d[i] == 0.0 {
                // parallel to this pair of faces: it misses unless it is between them
                miss |= origin[i] < lo || origin[i] > hi;
                continue;
            }
            let (a, z) = ((lo - origin[i]) / d[i], (hi - origin[i]) / d[i]);
            let (a, z) = if a <= z { (a, z) } else { (z, a) };
            if a > near {
                near = a;
                axis = i;
            }
            far = far.min(z);
        }
        if miss || near > far || far < 0.0 {
            continue;
        }
        let mut n = [0i32; 3];
        if near > 0.0 {
            n[axis] = if d[axis] > 0.0 { -1 } else { 1 };
        }
        let t = near.max(0.0);
        if best.is_none_or(|(bt, _)| t < bt) {
            best = Some((t, n));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Bounds;

    fn floor_world() -> World {
        let mut w = World::new(Bounds::default(), 4);
        for x in -10..10 {
            for z in -10..10 {
                w.set([x, -1, z], 1);
            }
        }
        w.set([3, 0, 0], 2);
        w
    }

    /// The lower half of a block (a bottom slab), for the shape tests.
    const SLAB_BOTTOM: [Box16; 1] = [Box16::new([0, 0, 0], [16, 8, 16])];

    /// A bottom slab at [0, 0, 0] and a cube at [0, 0, 3], and air elsewhere.
    fn slab_and_cube(c: Cell) -> Option<&'static [Box16]> {
        match c {
            [0, 0, 0] => Some(&SLAB_BOTTOM[..]),
            [0, 0, 3] => Some(&CUBE[..]),
            _ => None,
        }
    }

    #[test]
    fn looks_down_at_the_floor() {
        let w = floor_world();
        let h = raycast(&w, [0.5, 3.6, 0.5], [0.0, -1.0, 0.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, -1, 0]);
        assert_eq!(h.normal, [0, 1, 0]);
        assert!((h.distance - 3.6).abs() < 1e-4);
        assert!((h.at[1] - 0.0).abs() < 1e-4, "the hit point is on the floor's top face");
    }

    #[test]
    fn hits_the_side_of_a_block() {
        let w = floor_world();
        let h = raycast(&w, [0.5, 0.5, 0.5], [1.0, 0.0, 0.0], 10.0).unwrap();
        assert_eq!(h.cell, [3, 0, 0]);
        assert_eq!(h.normal, [-1, 0, 0]);
        assert!((h.distance - 2.5).abs() < 1e-4);
    }

    #[test]
    fn diagonal_and_negative_directions() {
        let w = floor_world();
        let h = raycast(&w, [-0.5, 2.5, -0.5], [-1.0, -1.0, -1.0], 20.0).unwrap();
        assert_eq!(h.cell[1], -1);
        assert_eq!(h.normal, [0, 1, 0]);
        // the cell before the hit is air: where a block would be placed
        let p = [h.cell[0] + h.normal[0], h.cell[1] + h.normal[1], h.cell[2] + h.normal[2]];
        assert!(!w.solid(p));
    }

    #[test]
    fn misses_beyond_reach_and_into_the_sky() {
        let w = floor_world();
        assert!(raycast(&w, [0.5, 3.0, 0.5], [0.0, -1.0, 0.0], 2.0).is_none());
        assert!(raycast(&w, [0.5, 3.0, 0.5], [0.0, 1.0, 0.0], 50.0).is_none());
        assert!(raycast(&w, [0.5, 3.0, 0.5], [0.0, 0.0, 0.0], 50.0).is_none());
        assert!(raycast(&w, [f32::NAN, 3.0, 0.5], [0.0, -1.0, 0.0], 50.0).is_none());
    }

    #[test]
    fn starting_inside_a_block() {
        let w = floor_world();
        let h = raycast(&w, [3.5, 0.5, 0.5], [1.0, 0.0, 0.0], 10.0).unwrap();
        assert_eq!(h.cell, [3, 0, 0]);
        assert_eq!(h.normal, [0, 0, 0]);
    }

    #[test]
    fn a_ray_over_a_slabs_empty_half_goes_on() {
        // y 0.75 is above the slab's top (0.5): the ray passes it and meets the cube behind
        let h = raycast_shaped(slab_and_cube, [0.5, 0.75, -0.5], [0.0, 0.0, 1.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, 0, 3]);
        assert_eq!(h.normal, [0, 0, -1]);
        assert!((h.distance - 3.5).abs() < 1e-4);
    }

    #[test]
    fn a_ray_hits_a_slabs_box() {
        // y 0.25 is in the slab's lower half: the ray stops on its face at z = 0
        let h = raycast_shaped(slab_and_cube, [0.5, 0.25, -0.5], [0.0, 0.0, 1.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, 0, 0]);
        assert_eq!(h.normal, [0, 0, -1]);
        assert!((h.distance - 0.5).abs() < 1e-4);
        assert!((h.at[2] - 0.0).abs() < 1e-4);
    }

    #[test]
    fn a_ray_from_above_lands_on_a_slabs_top() {
        let h = raycast_shaped(slab_and_cube, [0.5, 3.0, 0.5], [0.0, -1.0, 0.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, 0, 0]);
        assert_eq!(h.normal, [0, 1, 0]);
        assert!((h.distance - 2.5).abs() < 1e-4);
        assert!((h.at[1] - 0.5).abs() < 1e-4, "the slab's top is at half a block");
    }

    #[test]
    fn a_ray_inside_a_shaped_block_hits_it_at_zero() {
        let h = raycast_shaped(slab_and_cube, [0.5, 0.25, 0.5], [1.0, 0.0, 0.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, 0, 0]);
        assert_eq!(h.normal, [0, 0, 0]);
        assert_eq!(h.distance, 0.0);
    }

    #[test]
    fn a_shape_beyond_reach_is_a_miss() {
        assert!(raycast_shaped(slab_and_cube, [0.5, 0.25, -0.5], [0.0, 0.0, 1.0], 0.2).is_none());
    }

    #[test]
    fn raycast_with_still_hits_cubes_as_before() {
        let h = raycast_with(|c| c == [0, 0, 3], [0.5, 0.75, -0.5], [0.0, 0.0, 1.0], 10.0).unwrap();
        assert_eq!(h.cell, [0, 0, 3]);
        assert_eq!(h.normal, [0, 0, -1]);
        assert!((h.distance - 3.5).abs() < 1e-4);
    }
}
