//! Shapes: what a block looks like and what a body bumps into, in sixteenths of a block.
//!
//! A [`Shape`] is a list of drawn boxes and six bits saying which sides those boxes fully
//! cover, so the mesher can leave out a face that a neighbour hides. Collision is the drawn
//! boxes: a body meets a block where it is drawn. No built-in shape needs a separate or taller
//! collision box (block-catalogue.md, "Scale"), so `Shape` keeps no separate list for one.
//! The built-in shapes (slabs, stairs, posts, doors, trapdoors) are pure functions here;
//! `data/shapes.json` will name them in a later step.
//!
//! Conventions: the sides are in the mesher's order (`FACES` in `vox-world`'s `blocks.rs`:
//! +X, -X, +Z, -Z, +Y, -Y), and north is -z, east is +x, as in `weather.rs` and `terrain.rs`.

/// Sixteenths in one block along each axis.
pub const UNITS: u8 = 16;
/// The covered mask with all six sides set.
pub const ALL_SIDES: u8 = 0b11_1111;

/// One box in sixteenths of a block, per axis (x, y, z): `min` is inside, `max` is outside.
/// Build one with [`Box16::new`] (fixed values in source) or [`Box16::checked`] (untrusted
/// values); both refuse an empty box or one that leaves the block. The fields are private so
/// that no other way can make a box that breaks that rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Box16 {
    min: [u8; 3],
    max: [u8; 3],
}

/// Is `min..max` non-empty and inside the block (`0..16`) on each axis?
const fn fits(min: [u8; 3], max: [u8; 3]) -> bool {
    let mut i = 0;
    while i < 3 {
        if min[i] >= max[i] || max[i] > UNITS {
            return false;
        }
        i += 1;
    }
    true
}

impl Box16 {
    /// The whole block.
    pub const FULL: Box16 = Box16 {
        min: [0; 3],
        max: [UNITS; 3],
    };

    /// A box from values written in the source. Panics if it is empty or leaves the block.
    pub const fn new(min: [u8; 3], max: [u8; 3]) -> Self {
        assert!(fits(min, max), "box must be non-empty and inside the block");
        Box16 { min, max }
    }

    /// A box from untrusted values, or `None` if it is empty or leaves the block.
    pub fn checked(min: [u8; 3], max: [u8; 3]) -> Option<Self> {
        fits(min, max).then_some(Box16 { min, max })
    }

    /// The low corner (inside the box), per axis.
    pub const fn min(&self) -> [u8; 3] {
        self.min
    }

    /// The high corner (just outside the box), per axis.
    pub const fn max(&self) -> [u8; 3] {
        self.max
    }

    /// Does the unit cell at `cell` (each axis 0..16) lie inside this box? Half-open, so two
    /// boxes that touch share no cell.
    pub const fn contains(&self, cell: [u8; 3]) -> bool {
        let mut i = 0;
        while i < 3 {
            if cell[i] < self.min[i] || cell[i] >= self.max[i] {
                return false;
            }
            i += 1;
        }
        true
    }
}

/// One of the six sides of a block. The discriminant is the side's bit in a covered mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
    PosX,
    NegX,
    PosZ,
    NegZ,
    PosY,
    NegY,
}

impl Side {
    /// All six, in bit order.
    pub const ALL: [Side; 6] = [
        Side::PosX,
        Side::NegX,
        Side::PosZ,
        Side::NegZ,
        Side::PosY,
        Side::NegY,
    ];

    /// 0 for x, 1 for y, 2 for z.
    pub const fn axis(self) -> usize {
        match self {
            Side::PosX | Side::NegX => 0,
            Side::PosY | Side::NegY => 1,
            Side::PosZ | Side::NegZ => 2,
        }
    }

    /// Is this the side at the high end of its axis?
    pub const fn positive(self) -> bool {
        matches!(self, Side::PosX | Side::PosZ | Side::PosY)
    }

    /// The side's bit in a covered mask.
    pub const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The way a stair, door or trapdoor faces: the side that is its front. North is -z, east +x.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    North,
    East,
    South,
    West,
}

impl Facing {
    pub const ALL: [Facing; 4] = [Facing::North, Facing::East, Facing::South, Facing::West];

    /// The side that faces the way this points.
    pub const fn front(self) -> Side {
        match self {
            Facing::North => Side::NegZ,
            Facing::East => Side::PosX,
            Facing::South => Side::PosZ,
            Facing::West => Side::NegX,
        }
    }
}

/// Where a door's hinge is: at the low or the high end of the wall it swings along (low is
/// the smaller x for a door facing north or south, the smaller z for one facing east or west).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hinge {
    Low,
    High,
}

/// A plate `thick` sixteenths thick at the low or high end of `axis`, full across the other two.
fn plate(axis: usize, low: bool, thick: u8) -> Box16 {
    let mut min = [0u8; 3];
    let mut max = [UNITS; 3];
    if low {
        max[axis] = thick;
    } else {
        min[axis] = UNITS - thick;
    }
    Box16::new(min, max)
}

/// Thickness of a door or trapdoor leaf, in sixteenths (3/16 of a block).
const LEAF: u8 = 3;

/// The shape of a block: its drawn boxes (which are also its collision) and the sides they
/// cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    boxes: Vec<Box16>,
    covered: u8,
}

impl Shape {
    /// A shape with these boxes. Its covered sides are worked out from the boxes.
    pub fn new(boxes: Vec<Box16>) -> Shape {
        let covered = covered_bits(&boxes);
        Shape { boxes, covered }
    }

    /// The drawn boxes. A body collides with these.
    pub fn boxes(&self) -> &[Box16] {
        &self.boxes
    }

    /// The covered sides as a mask (bit [`Side::bit`]).
    pub fn covered(&self) -> u8 {
        self.covered
    }

    /// Does the drawn shape fully cover this side?
    pub fn covers(&self, side: Side) -> bool {
        self.covered & side.bit() != 0
    }

    /// Does the shape cover all six sides (a cube, as far as faces go)?
    pub fn is_full(&self) -> bool {
        self.covered == ALL_SIDES
    }

    /// One whole block: all six sides covered.
    pub fn full() -> Shape {
        Shape::new(vec![Box16::FULL])
    }

    /// A slab: the bottom or the top half of a block.
    pub fn slab(top: bool) -> Shape {
        Shape::new(vec![plate(1, !top, UNITS / 2)])
    }

    /// Stairs: a slab, and a step of the same height on the half of the block away from
    /// `facing`. The bottom kind has its step on top; the top kind has it underneath.
    pub fn stairs(facing: Facing, top: bool) -> Shape {
        let axis = facing.front().axis();
        let mut min = [0u8; 3];
        let mut max = [UNITS; 3];
        let (lo, hi) = if top {
            (0, UNITS / 2)
        } else {
            (UNITS / 2, UNITS)
        };
        min[1] = lo;
        max[1] = hi;
        // The back half is the low half when the front points high, and the high half otherwise.
        if facing.front().positive() {
            max[axis] = UNITS / 2;
        } else {
            min[axis] = UNITS / 2;
        }
        Shape::new(vec![plate(1, !top, UNITS / 2), Box16::new(min, max)])
    }

    /// A fence post: a 4/16 square post, the full height of the block. A fence is built by
    /// stacking cells like any wall here. (Rails to connected neighbours are not here yet.)
    pub fn fence_post() -> Shape {
        Shape::new(vec![Box16::new([6, 0, 6], [10, UNITS, 10])])
    }

    /// A wall post: a thicker square post, 8/16 across, the full height of the block.
    pub fn wall_post() -> Shape {
        Shape::new(vec![Box16::new([4, 0, 4], [12, UNITS, 12])])
    }

    /// The post at the middle of a pane of glass: 2/16 square, the full height.
    pub fn pane_center() -> Shape {
        Shape::new(vec![Box16::new([7, 0, 7], [9, UNITS, 9])])
    }

    /// Carpet: one sixteenth high on the floor.
    pub fn carpet() -> Shape {
        Shape::new(vec![Box16::new([0, 0, 0], [UNITS, 1, UNITS])])
    }

    /// A door: one panel cell, one block tall, with no halves. Shut, the panel is 3/16 thick
    /// at the facing edge. Open, it swings 90 degrees about its hinge, so it lies 3/16 thick at
    /// the hinge's end of the other horizontal axis.
    pub fn door(facing: Facing, hinge: Hinge, open: bool) -> Shape {
        if open {
            let across = 2 - facing.front().axis();
            Shape::new(vec![plate(across, hinge == Hinge::Low, LEAF)])
        } else {
            Shape::new(vec![plate(
                facing.front().axis(),
                !facing.front().positive(),
                LEAF,
            )])
        }
    }

    /// A trapdoor: a 3/16 leaf in the bottom or the top of the block. Open, it stands against
    /// the facing side.
    pub fn trapdoor(facing: Facing, top: bool, open: bool) -> Shape {
        if open {
            Shape::new(vec![plate(
                facing.front().axis(),
                !facing.front().positive(),
                LEAF,
            )])
        } else {
            Shape::new(vec![plate(1, !top, LEAF)])
        }
    }
}

/// The sides that one of the boxes' union covers entirely: every unit cell in the layer next
/// to the side is inside some box. (A stair's back is covered only by its slab and step
/// together, so a single box is not enough to decide.)
fn covered_bits(boxes: &[Box16]) -> u8 {
    let mut bits = 0;
    for side in Side::ALL {
        let axis = side.axis();
        let layer = if side.positive() { UNITS - 1 } else { 0 };
        let (u, v) = match axis {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        let mut full = true;
        for a in 0..UNITS {
            for b in 0..UNITS {
                let mut cell = [0u8; 3];
                cell[axis] = layer;
                cell[u] = a;
                cell[v] = b;
                if !boxes.iter().any(|bx| bx.contains(cell)) {
                    full = false;
                }
            }
        }
        if full {
            bits |= side.bit();
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every built-in shape, every variant.
    fn built_in() -> Vec<Shape> {
        let mut v = vec![
            Shape::full(),
            Shape::slab(false),
            Shape::slab(true),
            Shape::fence_post(),
            Shape::wall_post(),
            Shape::pane_center(),
            Shape::carpet(),
        ];
        for facing in Facing::ALL {
            for top in [false, true] {
                v.push(Shape::stairs(facing, top));
                v.push(Shape::trapdoor(facing, top, false));
                v.push(Shape::trapdoor(facing, top, true));
            }
            for hinge in [Hinge::Low, Hinge::High] {
                for open in [false, true] {
                    v.push(Shape::door(facing, hinge, open));
                }
            }
        }
        v
    }

    #[test]
    fn shape_full_cube_covers_all_six() {
        let s = Shape::full();
        assert!(s.is_full());
        for side in Side::ALL {
            assert!(s.covers(side), "{side:?}");
        }
    }

    #[test]
    fn shape_bottom_slab_covers_only_the_bottom() {
        let s = Shape::slab(false);
        assert_eq!(s.covered(), Side::NegY.bit());
        assert!(s.covers(Side::NegY));
        assert!(!s.covers(Side::PosY));
        assert!(!s.is_full());
    }

    #[test]
    fn shape_top_slab_covers_only_the_top() {
        assert_eq!(Shape::slab(true).covered(), Side::PosY.bit());
    }

    #[test]
    fn shape_stairs_north_bottom_covers_bottom_and_back() {
        // Front faces north (-z), so the step is on the south (+z) half, and the back is +z.
        let s = Shape::stairs(Facing::North, false);
        assert_eq!(s.covered(), Side::NegY.bit() | Side::PosZ.bit());
        assert!(!s.covers(Side::NegZ), "the front is open above the slab");
    }

    #[test]
    fn shape_stairs_north_top_covers_top_and_back() {
        let s = Shape::stairs(Facing::North, true);
        assert_eq!(s.covered(), Side::PosY.bit() | Side::PosZ.bit());
    }

    #[test]
    fn shape_stairs_south_bottom_has_its_step_on_the_north_half() {
        let s = Shape::stairs(Facing::South, false);
        assert_eq!(s.covered(), Side::NegY.bit() | Side::NegZ.bit());
    }

    #[test]
    fn shape_closed_door_covers_its_facing_side_only() {
        assert_eq!(
            Shape::door(Facing::North, Hinge::Low, false).covered(),
            Side::NegZ.bit()
        );
        assert_eq!(
            Shape::door(Facing::East, Hinge::High, false).covered(),
            Side::PosX.bit()
        );
    }

    #[test]
    fn shape_door_is_one_panel_three_sixteenths_thick_at_the_facing_edge() {
        // Facing north, shut: a full-height, full-width panel at z 0..3 (the north edge).
        let shut = Shape::door(Facing::North, Hinge::Low, false);
        assert_eq!(shut.boxes(), &[Box16::new([0, 0, 0], [UNITS, UNITS, LEAF])]);
        // Facing east, shut: at x 13..16 (the east edge).
        let east = Shape::door(Facing::East, Hinge::High, false);
        assert_eq!(
            east.boxes(),
            &[Box16::new([13, 0, 0], [UNITS, UNITS, UNITS])]
        );
    }

    #[test]
    fn shape_open_door_lies_against_the_hinge_side() {
        // Facing north, the leaf swings to the low x end (west) with a low hinge.
        assert_eq!(
            Shape::door(Facing::North, Hinge::Low, true).covered(),
            Side::NegX.bit()
        );
        assert_eq!(
            Shape::door(Facing::North, Hinge::High, true).covered(),
            Side::PosX.bit()
        );
    }

    #[test]
    fn shape_open_door_rotates_the_panel_to_the_hinge_side() {
        // Facing north, the panel turns from the north edge (z 0..3) to the west edge (x 0..3)
        // with a low hinge, and to the east edge (x 13..16) with a high one. It is still one
        // panel, full height.
        assert_eq!(
            Shape::door(Facing::North, Hinge::Low, true).boxes(),
            &[Box16::new([0, 0, 0], [LEAF, UNITS, UNITS])]
        );
        assert_eq!(
            Shape::door(Facing::North, Hinge::High, true).boxes(),
            &[Box16::new([UNITS - LEAF, 0, 0], [UNITS, UNITS, UNITS])]
        );
    }

    #[test]
    fn shape_trapdoors_cover_the_floor_or_the_facing_side() {
        assert_eq!(
            Shape::trapdoor(Facing::North, false, false).covered(),
            Side::NegY.bit()
        );
        assert_eq!(
            Shape::trapdoor(Facing::North, true, false).covered(),
            Side::PosY.bit()
        );
        assert_eq!(
            Shape::trapdoor(Facing::North, false, true).covered(),
            Side::NegZ.bit()
        );
    }

    #[test]
    fn shape_carpet_covers_the_bottom_and_posts_cover_nothing() {
        assert_eq!(Shape::carpet().covered(), Side::NegY.bit());
        assert_eq!(Shape::fence_post().covered(), 0);
        assert_eq!(Shape::wall_post().covered(), 0);
        assert_eq!(Shape::pane_center().covered(), 0);
    }

    #[test]
    fn shape_covered_bits_match_a_cell_by_cell_check() {
        for shape in built_in() {
            for side in Side::ALL {
                // Walk every cell in the layer beside this side and see whether a drawn box
                // holds it; the side is covered only if all 256 are held.
                let mut on_face = 0;
                let mut all_held = true;
                for x in 0..UNITS {
                    for y in 0..UNITS {
                        for z in 0..UNITS {
                            let cell = [x, y, z];
                            let layer = if side.positive() { UNITS - 1 } else { 0 };
                            if cell[side.axis()] != layer {
                                continue;
                            }
                            on_face += 1;
                            if !shape.boxes().iter().any(|b| b.contains(cell)) {
                                all_held = false;
                            }
                        }
                    }
                }
                assert_eq!(on_face, 256);
                assert_eq!(shape.covers(side), all_held, "{side:?} of {shape:?}");
            }
        }
    }

    #[test]
    fn shape_fence_post_is_full_height() {
        // The post runs from the floor to the top of its block, and collides only there.
        let post = Shape::fence_post();
        assert_eq!(post.boxes(), &[Box16::new([6, 0, 6], [10, UNITS, 10])]);
        assert_eq!(post.boxes()[0].min()[1], 0);
        assert_eq!(post.boxes()[0].max()[1], UNITS);
    }

    #[test]
    fn shape_wall_post_is_full_height() {
        let post = Shape::wall_post();
        assert_eq!(post.boxes(), &[Box16::new([4, 0, 4], [12, UNITS, 12])]);
        assert_eq!(post.boxes()[0].min()[1], 0);
        assert_eq!(post.boxes()[0].max()[1], UNITS);
    }

    #[test]
    fn shape_box_refuses_empty_and_oversized_values() {
        assert!(Box16::checked([3, 0, 0], [3, 1, 1]).is_none(), "min == max");
        assert!(Box16::checked([9, 0, 0], [4, 1, 1]).is_none(), "min > max");
        assert!(Box16::checked([0, 0, 0], [17, 1, 1]).is_none(), "above 16");
        assert!(
            Box16::checked([0, 0, 0], [1, 17, 1]).is_none(),
            "y above 16"
        );
        assert!(Box16::checked([0, 0, 0], [UNITS; 3]).is_some());
    }

    #[test]
    fn shape_box_accessors_return_the_corners() {
        let b = Box16::new([6, 0, 6], [10, 16, 10]);
        assert_eq!(b.min(), [6, 0, 6]);
        assert_eq!(b.max(), [10, 16, 10]);
        assert_eq!(Box16::FULL.min(), [0; 3]);
        assert_eq!(Box16::FULL.max(), [UNITS; 3]);
    }

    #[test]
    fn shape_built_in_boxes_are_inside_the_block() {
        for shape in built_in() {
            for b in shape.boxes() {
                assert!(
                    Box16::checked(b.min(), b.max()).is_some(),
                    "{b:?} of {shape:?}"
                );
            }
        }
    }

    #[test]
    fn shape_box_contains_is_half_open() {
        let b = Box16::new([6, 0, 6], [10, 16, 10]);
        assert!(b.contains([6, 15, 9]));
        assert!(!b.contains([10, 0, 6]));
        assert!(!b.contains([9, 16, 9]));
        assert!(!b.contains([5, 0, 6]));
    }

    #[test]
    fn shape_sides_are_in_the_mesher_order() {
        // vox-world's FACES: +X, -X, +Z, -Z, +Y, -Y; bit i is side i.
        let order = [
            Side::PosX,
            Side::NegX,
            Side::PosZ,
            Side::NegZ,
            Side::PosY,
            Side::NegY,
        ];
        for (i, side) in order.into_iter().enumerate() {
            assert_eq!(Side::ALL[i], side);
            assert_eq!(side.bit(), 1 << i);
        }
    }
}
