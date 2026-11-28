//! Growing plants from a seed: trees, shrubs, cacti, dead snags and ground cover, as voxels
//! finer than a world block (`docs/design/biomes.md`, *Vegetation*). **A prototype**: species
//! are built in here rather than read from `data/plants.json`, and the output is a plain list of
//! voxels rather than a recipe operation.
//!
//! Plants are drawn at [`VOXEL_M`] (6.25 cm, a quarter of a 0.25 m world block): at block size
//! a branch is as thick as a trunk and a crown is a cube. Crowns are clumps of leaves at the
//! branch tips with gaps between them, not solid blobs, so light and sky show through.
//!
//! - **Broadleaf** (oak, birch, acacia, swamp trees): space colonisation (Runions, Lane and
//!   Prusinkiewicz 2007). Attraction points fill a crown envelope; each step every branch node
//!   grows towards the points nearest it, and points a branch reaches are used up. Branch
//!   thickness follows the pipe model (a parent's cross-section is its children's together).
//! - **Conifer**: a tapering trunk with whorls of drooping branches, shorter towards the top,
//!   carrying needles; optionally snow on whatever faces up.
//! - **Column** (cactus), **snag** (a dead, broken tree), **shrub** and **cover** (grass tufts
//!   and flowers).
//!
//! Only `+ - * /` and `sqrt` on `f32` (all exactly rounded by IEEE 754) and the shared [`Rng`],
//! no `sin`, `cos` or `pow`, so a seed grows the same plant natively and in wasm.

use std::collections::BTreeMap;

use crate::rng::Rng;

/// A plant voxel's edge, metres.
pub const VOXEL_M: f32 = 0.0625;

/// What a plant voxel is made of. The renderer picks the colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mat {
    Bark,
    BirchBark,
    BirchMark,
    Leaf,
    LeafLight,
    LeafDark,
    LeafAutumn,
    Needle,
    NeedleDark,
    Snow,
    Cactus,
    CactusRib,
    Blossom,
    DeadWood,
    Char,
    Grass,
    GrassDry,
    Petal,
    SwampLeaf,
    Moss,
    /// a second leaf tone, so a crown is patchy rather than one green
    LeafOlive,
    Fern,
    PalmBark,
    PalmRing,
    Frond,
    FrondDark,
    Coconut,
    Kelp,
    KelpBladder,
    Seagrass,
    CoralPink,
    CoralOrange,
    CoralPurple,
    Crystal,
    CrystalLight,
    /// glows (drawn emissive)
    Glow,
    GlowStem,
}

impl Mat {
    /// Whether this material gives off light.
    pub fn glows(self) -> bool {
        matches!(self, Mat::Glow | Mat::CrystalLight)
    }
}

/// A grown plant: voxels at [`VOXEL_M`], (0, 0, 0) the middle of its root on the ground.
#[derive(Default, Debug, Clone)]
pub struct Plant {
    pub voxels: BTreeMap<[i32; 3], Mat>,
}

impl Plant {
    fn put(&mut self, p: [i32; 3], m: Mat) {
        self.voxels.insert(p, m);
    }
    fn put_if_empty(&mut self, p: [i32; 3], m: Mat) {
        self.voxels.entry(p).or_insert(m);
    }
    /// The highest voxel, metres.
    pub fn height_m(&self) -> f32 {
        self.voxels.keys().map(|k| k[1]).max().map_or(0.0, |y| (y + 1) as f32 * VOXEL_M)
    }
}

/// The species of the prototype.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Species {
    Oak,
    Birch,
    Acacia,
    SwampTree,
    AutumnMaple,
    Pine,
    SnowPine,
    Cactus,
    Snag,
    Shrub,
    GrassTuft,
    Flower,
    Fern,
    Palm,
    BeachGrass,
    Kelp,
    Coral,
    Seagrass,
    CrystalSpire,
    GlowBulb,
}

impl Species {
    pub const ALL: [Species; 20] = [
        Species::Oak,
        Species::Birch,
        Species::AutumnMaple,
        Species::Acacia,
        Species::SwampTree,
        Species::Pine,
        Species::SnowPine,
        Species::Cactus,
        Species::Snag,
        Species::Shrub,
        Species::GrassTuft,
        Species::Flower,
        Species::Fern,
        Species::Palm,
        Species::BeachGrass,
        Species::Kelp,
        Species::Coral,
        Species::Seagrass,
        Species::CrystalSpire,
        Species::GlowBulb,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Species::Oak => "oak",
            Species::Birch => "birch",
            Species::Acacia => "acacia",
            Species::SwampTree => "swamp tree",
            Species::AutumnMaple => "autumn maple",
            Species::Pine => "pine",
            Species::SnowPine => "snow pine",
            Species::Cactus => "cactus",
            Species::Snag => "snag",
            Species::Shrub => "shrub",
            Species::GrassTuft => "grass",
            Species::Flower => "flower",
            Species::Fern => "fern",
            Species::Palm => "palm",
            Species::BeachGrass => "beach grass",
            Species::Kelp => "kelp",
            Species::Coral => "coral",
            Species::Seagrass => "seagrass",
            Species::CrystalSpire => "crystal spire",
            Species::GlowBulb => "glow bulb",
        }
    }

    /// The least distance between two of this species' roots, metres (placement).
    pub fn spacing_m(self) -> f32 {
        match self {
            Species::Oak | Species::Acacia | Species::AutumnMaple => 7.0,
            Species::SwampTree => 6.0,
            Species::Birch => 4.5,
            Species::Pine | Species::SnowPine => 4.0,
            Species::Snag => 5.0,
            Species::Cactus => 3.0,
            Species::Shrub => 2.0,
            Species::Palm => 5.0,
            Species::Kelp => 1.2,
            Species::Coral => 1.0,
            Species::CrystalSpire => 3.5,
            Species::GlowBulb => 1.5,
            Species::Fern => 0.8,
            Species::GrassTuft | Species::Flower | Species::BeachGrass | Species::Seagrass => 0.25,
        }
    }

    /// Grows one full-grown plant of this species from `seed`.
    pub fn grow(self, seed: u64) -> Plant {
        self.grow_sized(seed, 1.0)
    }

    /// Grows one plant at `size` (0.3 to 1) of full grown: young trees for a forest's
    /// understorey. Only trees take any notice of it.
    pub fn grow_sized(self, seed: u64, size: f32) -> Plant {
        let mut r = Rng::new(seed ^ 0x005E_ED0F_7EE5);
        let size = size.clamp(0.3, 1.0);
        match self {
            Species::Oak => broadleaf(&mut r, &Broadleaf::OAK, size),
            Species::Birch => broadleaf(&mut r, &Broadleaf::BIRCH, size),
            Species::Acacia => broadleaf(&mut r, &Broadleaf::ACACIA, size),
            Species::SwampTree => broadleaf(&mut r, &Broadleaf::SWAMP, size),
            Species::AutumnMaple => broadleaf(&mut r, &Broadleaf::MAPLE, size),
            Species::Pine => conifer(&mut r, false, size),
            Species::SnowPine => conifer(&mut r, true, size),
            Species::Cactus => cactus(&mut r),
            Species::Snag => snag(&mut r),
            Species::Shrub => broadleaf(&mut r, &Broadleaf::SHRUB, 1.0),
            Species::GrassTuft => grass(&mut r, Mat::Grass, Mat::GrassDry, 3, 7),
            Species::Flower => flower(&mut r),
            Species::Fern => fern(&mut r),
            Species::Palm => palm(&mut r),
            Species::BeachGrass => grass(&mut r, Mat::GrassDry, Mat::Grass, 5, 10),
            Species::Kelp => kelp(&mut r),
            Species::Coral => coral(&mut r),
            Species::Seagrass => grass(&mut r, Mat::Seagrass, Mat::Kelp, 6, 14),
            Species::CrystalSpire => crystals(&mut r),
            Species::GlowBulb => glow_bulb(&mut r),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// small vector maths (no trigonometry)
// ---------------------------------------------------------------------------------------------

type V3 = [f32; 3];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn norm(a: V3) -> V3 {
    let l = len(a);
    if l < 1e-6 { [0.0, 1.0, 0.0] } else { mul(a, 1.0 / l) }
}
/// A number in `[lo, hi)`.
fn range(r: &mut Rng, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * r.unit()
}
/// A random unit vector (rejection sampling in the cube: no trigonometry).
fn unit_vec(r: &mut Rng) -> V3 {
    loop {
        let v = [range(r, -1.0, 1.0), range(r, -1.0, 1.0), range(r, -1.0, 1.0)];
        let l = dot(v, v);
        if l > 0.01 && l <= 1.0 {
            return mul(v, 1.0 / l.sqrt());
        }
    }
}
/// A random horizontal unit vector.
fn flat_dir(r: &mut Rng) -> V3 {
    loop {
        let v = [range(r, -1.0, 1.0), 0.0, range(r, -1.0, 1.0)];
        let l = dot(v, v);
        if l > 0.01 && l <= 1.0 {
            return mul(v, 1.0 / l.sqrt());
        }
    }
}
fn vox(p: V3) -> [i32; 3] {
    [(p[0] / VOXEL_M).floor() as i32, (p[1] / VOXEL_M).floor() as i32, (p[2] / VOXEL_M).floor() as i32]
}
/// A small hash of a voxel, for patterns and gaps that don't depend on draw order.
fn hash3(p: [i32; 3], salt: u64) -> u32 {
    let mut r = Rng::new(salt ^ (p[0] as i64 as u64).wrapping_mul(0x9E37_79B9) ^ (p[1] as i64 as u64).wrapping_mul(0x85EB_CA6B) << 1 ^ (p[2] as i64 as u64).wrapping_mul(0xC2B2_AE35) << 2);
    (r.next_u64() >> 40) as u32
}

/// A round-ended rod from `a` to `b` with radii `ra` to `rb` (metres), into `plant`.
fn rod(plant: &mut Plant, a: V3, b: V3, ra: f32, rb: f32, mat: &dyn Fn([i32; 3], f32) -> Mat) {
    let d = sub(b, a);
    let l = len(d);
    let rmax = ra.max(rb).max(VOXEL_M * 0.5);
    let lo = vox(sub([a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])], [rmax; 3]));
    let hi = vox(add([a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])], [rmax; 3]));
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let c = [(x as f32 + 0.5) * VOXEL_M, (y as f32 + 0.5) * VOXEL_M, (z as f32 + 0.5) * VOXEL_M];
                let t = if l < 1e-6 { 0.0 } else { (dot(sub(c, a), d) / (l * l)).clamp(0.0, 1.0) };
                let rad = (ra + (rb - ra) * t).max(VOXEL_M * 0.5);
                let dist = len(sub(c, add(a, mul(d, t))));
                if dist <= rad {
                    plant.put([x, y, z], mat([x, y, z], t));
                }
            }
        }
    }
}

/// A clump of leaves round `c`: an ellipsoid of radius `rad` (squashed in y by `flat`), filled
/// at `fill` (0-1) so it has holes, the voxels on top lighter and those underneath darker.
fn clump(plant: &mut Plant, c: V3, rad: f32, flat: f32, fill: u32, salt: u64, leaf: (Mat, Mat, Mat)) {
    let ry = rad * flat;
    let lo = vox(sub(c, [rad, ry, rad]));
    let hi = vox(add(c, [rad, ry, rad]));
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let p = [(x as f32 + 0.5) * VOXEL_M, (y as f32 + 0.5) * VOXEL_M, (z as f32 + 0.5) * VOXEL_M];
                let q = sub(p, c);
                let e = (q[0] * q[0] + q[2] * q[2]) / (rad * rad) + q[1] * q[1] / (ry * ry);
                if e > 1.0 {
                    continue;
                }
                // fuller in the middle, ragged at the edge; the gaps come in 2-voxel lumps (a
                // speckle of single holes reads as noise from any distance), plus a few strays
                let keep = fill as f32 * (1.15 - 0.5 * e);
                if (hash3([x.div_euclid(2), y.div_euclid(2), z.div_euclid(2)], salt) % 1000) as f32 >= keep {
                    continue;
                }
                if hash3([x, y, z], salt ^ 0x55) % 1000 < 80 {
                    continue;
                }
                let up = q[1] / ry;
                let m = if up > 0.35 { leaf.1 } else if up < -0.4 { leaf.2 } else { leaf.0 };
                plant.put_if_empty([x, y, z], m);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// broadleaf: space colonisation
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Broadleaf {
    /// height of the whole tree, m
    height: (f32, f32),
    /// where the crown starts, as a share of the height
    crown_from: f32,
    /// the crown's radius as a share of the height, and its vertical squash
    width: f32,
    squash: f32,
    /// attraction points
    points: u32,
    /// growth step, influence and kill distances, m
    step: f32,
    reach: f32,
    kill: f32,
    /// pull upwards (negative droops)
    up: f32,
    /// a branch tip's radius, and the leaf clumps' radius, m
    tip: f32,
    leaves: f32,
    /// leaf fill, per mille
    fill: u32,
    bark: Mat,
    leaf: (Mat, Mat, Mat),
    /// roots flaring out at the foot (swamp trees)
    roots: bool,
    /// a shrub: several stems from the ground, no trunk
    shrub: bool,
}

impl Broadleaf {
    const OAK: Broadleaf = Broadleaf {
        height: (7.0, 11.0),
        crown_from: 0.3,
        width: 0.42,
        squash: 0.75,
        points: 700,
        step: 0.25,
        reach: 2.2,
        kill: 0.55,
        up: 0.15,
        tip: 0.035,
        leaves: 0.42,
        fill: 420,
        bark: Mat::Bark,
        leaf: (Mat::Leaf, Mat::LeafLight, Mat::LeafDark),
        roots: false,
        shrub: false,
    };
    const BIRCH: Broadleaf = Broadleaf {
        height: (8.0, 12.0),
        crown_from: 0.35,
        width: 0.2,
        squash: 1.6,
        points: 450,
        step: 0.22,
        reach: 1.8,
        kill: 0.45,
        up: 0.35,
        tip: 0.03,
        leaves: 0.32,
        fill: 400,
        bark: Mat::BirchBark,
        leaf: (Mat::LeafLight, Mat::LeafLight, Mat::Leaf),
        roots: false,
        shrub: false,
    };
    const MAPLE: Broadleaf = Broadleaf {
        height: (7.0, 10.0),
        crown_from: 0.3,
        width: 0.36,
        squash: 0.95,
        points: 600,
        step: 0.25,
        reach: 2.0,
        kill: 0.5,
        up: 0.2,
        tip: 0.035,
        leaves: 0.4,
        fill: 420,
        bark: Mat::Bark,
        leaf: (Mat::LeafAutumn, Mat::Blossom, Mat::LeafAutumn),
        roots: false,
        shrub: false,
    };
    const ACACIA: Broadleaf = Broadleaf {
        height: (6.0, 8.5),
        crown_from: 0.62,
        width: 0.62,
        squash: 0.28,
        points: 500,
        step: 0.25,
        reach: 2.4,
        kill: 0.5,
        up: 0.05,
        tip: 0.03,
        leaves: 0.4,
        fill: 420,
        bark: Mat::Bark,
        leaf: (Mat::Leaf, Mat::LeafLight, Mat::LeafDark),
        roots: false,
        shrub: false,
    };
    const SWAMP: Broadleaf = Broadleaf {
        height: (6.0, 9.0),
        crown_from: 0.35,
        width: 0.45,
        squash: 0.7,
        points: 550,
        step: 0.25,
        reach: 2.0,
        kill: 0.5,
        up: -0.25,
        tip: 0.03,
        leaves: 0.36,
        fill: 380,
        bark: Mat::Bark,
        leaf: (Mat::SwampLeaf, Mat::Moss, Mat::SwampLeaf),
        roots: true,
        shrub: false,
    };
    const SHRUB: Broadleaf = Broadleaf {
        height: (0.9, 1.6),
        crown_from: 0.1,
        width: 0.6,
        squash: 0.65,
        points: 160,
        step: 0.12,
        reach: 0.7,
        kill: 0.2,
        up: 0.1,
        tip: 0.03,
        leaves: 0.28,
        fill: 640,
        bark: Mat::Bark,
        leaf: (Mat::LeafDark, Mat::Leaf, Mat::LeafDark),
        roots: false,
        shrub: true,
    };
}

struct Node {
    pos: V3,
    parent: Option<usize>,
    /// pipe-model radius squared, summed up from the tips
    area: f32,
    children: u32,
}

fn broadleaf(r: &mut Rng, s: &Broadleaf, size: f32) -> Plant {
    // a young tree: smaller and with fewer, closer branch points, but twigs and leaves as big
    let h = range(r, s.height.0, s.height.1) * size;
    let k = size.sqrt();
    let s = &Broadleaf {
        points: ((s.points as f32) * size).max(60.0) as u32,
        step: s.step * k,
        reach: s.reach * k,
        kill: s.kill * k,
        leaves: s.leaves * (0.5 + 0.5 * k),
        ..*s
    };
    let crown_lo = h * s.crown_from;
    // the crown fills the height above `crown_lo`; `squash` only flattens the leaf clumps
    let rx = h * s.width * range(r, 0.85, 1.15);
    let ry = (h - crown_lo) * 0.5;
    let centre = [range(r, -0.3, 0.3) * rx * 0.3, crown_lo + ry, range(r, -0.3, 0.3) * rx * 0.3];
    // attraction points in the crown envelope (the lower part thinner, so the crown is open below)
    let mut pts: Vec<V3> = Vec::new();
    let mut guard = 0;
    while pts.len() < s.points as usize && guard < s.points * 20 {
        guard += 1;
        let q = [range(r, -1.0, 1.0), range(r, -1.0, 1.0), range(r, -1.0, 1.0)];
        if dot(q, q) > 1.0 {
            continue;
        }
        if q[1] < -0.3 && r.unit() < 0.6 {
            continue;
        }
        pts.push(add(centre, [q[0] * rx, q[1] * ry, q[2] * rx]));
    }
    // the trunk (or, for a shrub, a few stems) up to the crown
    let mut nodes: Vec<Node> = vec![Node { pos: [0.0, 0.0, 0.0], parent: None, area: 0.0, children: 0 }];
    if !s.shrub {
        let lean = mul(flat_dir(r), range(r, 0.0, 0.08));
        while nodes.last().map_or(0.0, |n| n.pos[1]) < crown_lo - s.step {
            let last = nodes.len() - 1;
            let p = add(nodes[last].pos, mul(norm(add([0.0, 1.0, 0.0], lean)), s.step));
            nodes.push(Node { pos: p, parent: Some(last), area: 0.0, children: 0 });
            nodes[last].children += 1;
        }
    }
    // grow
    let mut alive = vec![true; pts.len()];
    for _ in 0..140 {
        let mut pull: Vec<(V3, u32)> = vec![([0.0; 3], 0); nodes.len()];
        let mut any = false;
        for (i, p) in pts.iter().enumerate() {
            if !alive[i] {
                continue;
            }
            let mut best = None;
            let mut bd = s.reach;
            for (j, n) in nodes.iter().enumerate() {
                let d = len(sub(*p, n.pos));
                if d < s.kill {
                    alive[i] = false;
                    best = None;
                    break;
                }
                if d < bd {
                    bd = d;
                    best = Some(j);
                }
            }
            if let Some(j) = best {
                pull[j].0 = add(pull[j].0, norm(sub(*p, nodes[j].pos)));
                pull[j].1 += 1;
                any = true;
            }
        }
        if !any {
            // nothing in reach: grow the newest node straight on towards the crown
            let last = nodes.len() - 1;
            if alive.iter().any(|a| *a) && nodes[last].pos[1] < centre[1] + ry {
                let towards = norm(sub(centre, nodes[last].pos));
                let p = add(nodes[last].pos, mul(norm(add(towards, [0.0, 0.6, 0.0])), s.step));
                nodes.push(Node { pos: p, parent: Some(last), area: 0.0, children: 0 });
                nodes[last].children += 1;
                continue;
            }
            break;
        }
        let n0 = nodes.len();
        for j in 0..n0 {
            if pull[j].1 == 0 {
                continue;
            }
            let dir = norm(add(norm(pull[j].0), add([0.0, s.up, 0.0], mul(unit_vec(r), 0.12))));
            let p = add(nodes[j].pos, mul(dir, s.step));
            if nodes.iter().skip(n0).any(|n| len(sub(n.pos, p)) < s.step * 0.4) {
                continue;
            }
            nodes.push(Node { pos: p, parent: Some(j), area: 0.0, children: 0 });
            nodes[j].children += 1;
        }
    }
    // the pipe model: tips carry `tip`², each parent the sum of its children
    let tip2 = s.tip * s.tip;
    for i in (0..nodes.len()).rev() {
        if nodes[i].children == 0 {
            nodes[i].area = tip2;
        }
        if let Some(p) = nodes[i].parent {
            let a = nodes[i].area;
            nodes[p].area += a;
        }
    }
    // the root's area can be huge on a shrub with many stems: no trunk there
    let mut plant = Plant::default();
    let bark = s.bark;
    let bark_mat = move |p: [i32; 3], _t: f32| -> Mat {
        match bark {
            Mat::BirchBark => {
                if hash3([p[0] / 2, p[1] / 3, p[2] / 2], 77).is_multiple_of(9) { Mat::BirchMark } else { Mat::BirchBark }
            }
            m => m,
        }
    };
    for i in 1..nodes.len() {
        let p = nodes[i].parent.expect("only the root has none");
        let (ra, rb) = (nodes[p].area.sqrt(), nodes[i].area.sqrt());
        rod(&mut plant, nodes[p].pos, nodes[i].pos, ra, rb, &bark_mat);
    }
    if s.roots {
        // a few roots flaring out over the ground
        let base = nodes.get(1).map_or(0.15, |n| n.area.sqrt());
        for _ in 0..r.below(3) + 4 {
            let d = flat_dir(r);
            let end = add(mul(d, range(r, 0.6, 1.1)), [0.0, -0.05, 0.0]);
            rod(&mut plant, [0.0, 0.7, 0.0], end, base * 0.5, 0.04, &bark_mat);
        }
    }
    // leaves round the tips and the twigs just behind them, as flattish pads (foliage lies in
    // layers, it isn't a ball), each pad one of the tree's two tones so the crown is patchy
    let thin = 2.0 * tip2;
    let flat = (s.squash * 0.6).clamp(0.38, 0.8);
    let other = match s.leaf.0 {
        Mat::Leaf => (Mat::LeafOlive, Mat::Leaf, Mat::LeafDark),
        Mat::LeafLight => (Mat::Leaf, Mat::LeafLight, Mat::LeafOlive),
        Mat::SwampLeaf => (Mat::LeafOlive, Mat::Moss, Mat::SwampLeaf),
        _ => s.leaf,
    };
    let mut k = 0u64;
    for n in nodes.iter() {
        if n.area <= thin && n.pos[1] > crown_lo * 0.8 {
            k += 1;
            let size = s.leaves * range(r, 0.6, 1.1);
            let tone = if r.unit() < 0.35 { other } else { s.leaf };
            let at = add(n.pos, [0.0, size * flat * 0.4, 0.0]);
            clump(&mut plant, at, size, flat, s.fill, k.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 31, tone);
        }
    }
    plant
}

// ---------------------------------------------------------------------------------------------
// conifer
// ---------------------------------------------------------------------------------------------

fn conifer(r: &mut Rng, snow: bool, size: f32) -> Plant {
    let h = range(r, 7.0, 13.0) * size;
    let base_r = h * 0.018 + 0.08;
    let bare = h * range(r, 0.18, 0.26);
    let mut plant = Plant::default();
    rod(&mut plant, [0.0, 0.0, 0.0], [0.0, h, 0.0], base_r, 0.03, &|_, _| Mat::Bark);
    let mut y = bare;
    let mut whorl = 0u64;
    while y < h - 0.3 {
        let k = (h - y) / (h - bare);
        let reach = (0.3 + 2.0 * k) * range(r, 0.85, 1.1);
        let n = 5 + r.below(3);
        for _ in 0..n {
            let d = flat_dir(r);
            // out, then drooping: the bend comes from a midpoint pulled down
            let droop = reach * range(r, 0.1, 0.22);
            let start = [0.0, y, 0.0];
            let mid = add(start, add(mul(d, reach * 0.5), [0.0, -droop * 0.2, 0.0]));
            let end = add(start, add(mul(d, reach), [0.0, -droop, 0.0]));
            let br = (0.02 + 0.05 * k).min(base_r * 0.6);
            rod(&mut plant, start, mid, br, br * 0.7, &|_, _| Mat::Bark);
            rod(&mut plant, mid, end, br * 0.7, 0.02, &|_, _| Mat::Bark);
            // needles: flat sprays along the branch, thicker towards the middle
            for s in 1..=4 {
                let t = s as f32 / 4.0;
                let at = if t < 0.5 { add(start, mul(sub(mid, start), t * 2.0)) } else { add(mid, mul(sub(end, mid), (t - 0.5) * 2.0)) };
                whorl += 1;
                let rad = (0.18 + 0.34 * k) * (1.1 - 0.5 * t);
                clump(&mut plant, add(at, [0.0, 0.05, 0.0]), rad * 0.85, 0.4, 520, whorl.wrapping_mul(0xA24B_AED4_963E_E407), (Mat::Needle, Mat::Needle, Mat::NeedleDark));
            }
        }
        y += range(r, 0.38, 0.55);
    }
    // the leader at the top
    clump(&mut plant, [0.0, h - 0.15, 0.0], 0.22, 1.8, 800, 991, (Mat::Needle, Mat::Needle, Mat::NeedleDark));
    if snow {
        // snow on whatever faces the sky
        let tops: Vec<[i32; 3]> = plant
            .voxels
            .iter()
            .filter(|(k, m)| matches!(m, Mat::Needle | Mat::NeedleDark) && !plant.voxels.contains_key(&[k[0], k[1] + 1, k[2]]))
            .map(|(k, _)| *k)
            .collect();
        for k in tops {
            if hash3(k, 4242) % 10 < 8 {
                plant.put(k, Mat::Snow);
            }
        }
    }
    plant
}

// ---------------------------------------------------------------------------------------------
// cactus, snag, ground cover
// ---------------------------------------------------------------------------------------------

fn cactus(r: &mut Rng) -> Plant {
    let h = range(r, 2.0, 4.2);
    let rad = range(r, 0.15, 0.22);
    let mut plant = Plant::default();
    let ribs = |p: [i32; 3], _t: f32| if (p[0] + p[2]).rem_euclid(3) == 0 { Mat::CactusRib } else { Mat::Cactus };
    rod(&mut plant, [0.0, 0.0, 0.0], [0.0, h, 0.0], rad, rad * 0.9, &ribs);
    for _ in 0..r.below(3) + 1 {
        let d = flat_dir(r);
        let y = range(r, h * 0.3, h * 0.6);
        let out = range(r, 0.35, 0.6);
        let up = range(r, 0.5, 1.3).min(h - y - 0.2);
        let a = [0.0, y, 0.0];
        let b = add(a, mul(d, out));
        let c = add(b, [0.0, up, 0.0]);
        rod(&mut plant, a, b, rad * 0.7, rad * 0.7, &ribs);
        rod(&mut plant, b, c, rad * 0.7, rad * 0.65, &ribs);
    }
    if r.unit() < 0.6 {
        clump(&mut plant, [0.0, h + 0.05, 0.0], 0.1, 0.6, 900, 5, (Mat::Blossom, Mat::Blossom, Mat::Blossom));
    }
    plant
}

fn snag(r: &mut Rng) -> Plant {
    let h = range(r, 3.0, 6.5);
    let base = range(r, 0.15, 0.24);
    let mut plant = Plant::default();
    let burnt = |p: [i32; 3], _t: f32| if hash3([p[0], p[1] / 2, p[2]], 13).is_multiple_of(5) { Mat::Char } else { Mat::DeadWood };
    let lean = mul(flat_dir(r), range(r, 0.0, 0.4));
    let top = add([0.0, h, 0.0], lean);
    rod(&mut plant, [0.0, 0.0, 0.0], top, base, 0.06, &burnt);
    for _ in 0..r.below(4) + 3 {
        let t = range(r, 0.35, 0.85);
        let at = mul(top, t);
        let d = norm(add(flat_dir(r), [0.0, range(r, 0.2, 0.9), 0.0]));
        let l = range(r, 0.4, 1.6) * (1.2 - t);
        rod(&mut plant, at, add(at, mul(d, l)), base * 0.35 * (1.1 - t), 0.03, &burnt);
    }
    plant
}

fn grass(r: &mut Rng, blade: Mat, tip: Mat, lo: u32, hi: u32) -> Plant {
    let mut plant = Plant::default();
    let dry = r.unit() < 0.2;
    for _ in 0..r.below(5) + 4 {
        let (x, z) = (r.below(3) as i32 - 1, r.below(3) as i32 - 1);
        let tall = (lo + r.below(hi - lo + 1)) as i32;
        let lean = flat_dir(r);
        for y in 0..tall {
            let k = y as f32 / tall as f32;
            let dx = (lean[0] * k * 1.6).round() as i32;
            let dz = (lean[2] * k * 1.6).round() as i32;
            plant.put([x + dx, y, z + dz], if dry || (y == tall - 1 && r.unit() < 0.3) { tip } else { blade });
        }
    }
    plant
}

fn flower(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let tall = 4 + r.below(4) as i32;
    for y in 0..tall {
        plant.put([0, y, 0], Mat::Grass);
    }
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        plant.put([dx, tall, dz], Mat::Petal);
    }
    plant.put([0, tall, 0], Mat::Blossom);
    // a leaf or two up the stem, on any side
    for _ in 0..r.below(2) + 1 {
        let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][r.below(4) as usize];
        plant.put([dx, 1 + r.below(tall as u32 - 2) as i32, dz], Mat::Grass);
    }
    plant
}

/// A fern: fronds arching out from the middle, leaflets either side shrinking to the tip.
fn fern(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let n = 5 + r.below(4);
    for _ in 0..n {
        let d = flat_dir(r);
        let side = [-d[2], 0.0, d[0]];
        let reach = range(r, 0.45, 0.8);
        let rise = range(r, 0.25, 0.45);
        let mut prev = [0.0, 0.05, 0.0];
        for i in 1..=10 {
            let t = i as f32 / 10.0;
            // up and out, then over: a parabola
            let p = add(mul(d, reach * t), [0.0, 0.05 + rise * 4.0 * t * (1.0 - t) + rise * 0.3 * t, 0.0]);
            rod(&mut plant, prev, p, 0.02, 0.02, &|_, _| Mat::Fern);
            let leaf = 0.16 * (1.0 - t) + 0.03;
            for sgn in [-1.0f32, 1.0] {
                let q = add(p, add(mul(side, sgn * leaf), [0.0, -0.02, 0.0]));
                rod(&mut plant, p, q, 0.025, 0.02, &|_, _| if t > 0.7 { Mat::LeafLight } else { Mat::Fern });
            }
            prev = p;
        }
    }
    plant
}

/// A palm: a ringed trunk curving up and over, a crown of drooping fronds and a few coconuts.
fn palm(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let h = range(r, 5.0, 8.0);
    let lean = mul(flat_dir(r), range(r, 0.8, 2.2));
    let ringed = |p: [i32; 3], _t: f32| if p[1].rem_euclid(4) == 0 { Mat::PalmRing } else { Mat::PalmBark };
    // the trunk bends: offset grows with the square of the height
    let mut prev = [0.0; 3];
    let segs = 14;
    for i in 1..=segs {
        let t = i as f32 / segs as f32;
        let p = add(mul(lean, t * t), [0.0, h * t, 0.0]);
        let rad = 0.17 - 0.05 * t;
        rod(&mut plant, prev, p, rad + 0.01, rad, &ringed);
        prev = p;
    }
    let top = prev;
    for _ in 0..r.below(4) + 3 {
        let c = add(top, add(mul(unit_vec(r), 0.12), [0.0, -0.15, 0.0]));
        clump(&mut plant, c, 0.1, 1.0, 1000, 7, (Mat::Coconut, Mat::Coconut, Mat::Coconut));
    }
    let fronds = 8 + r.below(4);
    for f in 0..fronds {
        let d = flat_dir(r);
        let side = [-d[2], 0.0, d[0]];
        let reach = range(r, 2.0, 3.0);
        let up = range(r, 0.3, 0.7);
        let mut prev = top;
        for i in 1..=12 {
            let t = i as f32 / 12.0;
            // up a little, then drooping well down at the tip
            let p = add(top, add(mul(d, reach * t), [0.0, up * t - (up + 1.1) * t * t, 0.0]));
            rod(&mut plant, prev, p, 0.03, 0.025, &|_, _| Mat::FrondDark);
            let leaf = 0.5 * (1.0 - 0.7 * t);
            for sgn in [-1.0f32, 1.0] {
                let q = add(p, add(mul(side, sgn * leaf), [0.0, -0.18 * leaf, 0.0]));
                let m = if (f + i) % 3 == 0 { Mat::FrondDark } else { Mat::Frond };
                rod(&mut plant, p, q, 0.025, 0.02, &move |_, _| m);
            }
            prev = p;
        }
    }
    plant
}

/// Kelp: a stipe wandering up from the seabed, with blades and floats along it.
fn kelp(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let h = range(r, 2.5, 6.0);
    let mut p = [0.0; 3];
    let mut drift = [0.0f32; 3];
    let mut y = 0.0;
    let mut i = 0;
    while y < h {
        // a slow random walk sideways: kelp sways, it never grows straight
        drift = add(mul(drift, 0.8), mul(flat_dir(r), 0.04));
        let q = add(p, add(drift, [0.0, 0.2, 0.0]));
        rod(&mut plant, p, q, 0.03, 0.03, &|_, _| Mat::Kelp);
        i += 1;
        if i % 2 == 0 {
            let d = flat_dir(r);
            let tip = add(q, add(mul(d, range(r, 0.25, 0.45)), [0.0, 0.25, 0.0]));
            rod(&mut plant, q, tip, 0.06, 0.03, &|_, _| Mat::Kelp);
            plant.put(vox(add(q, mul(d, 0.06))), Mat::KelpBladder);
        }
        p = q;
        y = p[1];
    }
    plant
}

/// Branching coral in one of three colours, knobbed at the tips.
fn coral(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let colour = [Mat::CoralPink, Mat::CoralOrange, Mat::CoralPurple][r.below(3) as usize];
    let mut stack: Vec<(V3, V3, f32, u32)> = vec![([0.0; 3], [0.0, 1.0, 0.0], 0.06, 0)];
    while let Some((at, dir, rad, depth)) = stack.pop() {
        let l = range(r, 0.12, 0.22);
        let to = add(at, mul(dir, l));
        rod(&mut plant, at, to, rad, rad * 0.8, &move |_, _| colour);
        if depth < 4 {
            for _ in 0..2 + r.below(2) {
                let d = norm(add(dir, add(mul(unit_vec(r), 0.7), [0.0, 0.25, 0.0])));
                stack.push((to, d, rad * 0.8, depth + 1));
            }
        } else {
            clump(&mut plant, to, 0.05, 1.0, 1000, 3, (colour, colour, colour));
        }
    }
    plant
}

/// A cluster of crystal spires from one root, leaning out, lit along their edges.
fn crystals(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    for i in 0..r.below(5) + 3 {
        let d = norm(add([0.0, 1.0, 0.0], mul(unit_vec(r), if i == 0 { 0.15 } else { 0.55 })));
        let len_m = if i == 0 { range(r, 2.0, 3.5) } else { range(r, 0.6, 1.8) };
        let rad = len_m * 0.11;
        let tip = mul(d, len_m);
        // a column, then a point
        let shoulder = mul(d, len_m * 0.75);
        rod(&mut plant, [0.0; 3], shoulder, rad, rad, &|p, _| if (p[0] + p[1] + p[2]).rem_euclid(5) == 0 { Mat::CrystalLight } else { Mat::Crystal });
        rod(&mut plant, shoulder, tip, rad, 0.0, &|_, t| if t > 0.6 { Mat::CrystalLight } else { Mat::Crystal });
    }
    plant
}

/// A glow bulb: a curling stalk with a lit bulb at its end, and glowing beads on its stem.
fn glow_bulb(r: &mut Rng) -> Plant {
    let mut plant = Plant::default();
    let h = range(r, 0.8, 2.0);
    let bend = mul(flat_dir(r), range(r, 0.2, 0.6));
    let mut prev = [0.0; 3];
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        let p = add(mul(bend, t * t), [0.0, h * t, 0.0]);
        rod(&mut plant, prev, p, 0.045, 0.035, &|_, _| Mat::GlowStem);
        if i % 3 == 0 {
            plant.put(vox(add(p, [0.06, 0.0, 0.0])), Mat::Glow);
        }
        prev = p;
    }
    clump(&mut plant, add(prev, [0.0, 0.12, 0.0]), range(r, 0.14, 0.22), 1.2, 1000, 11, (Mat::Glow, Mat::Glow, Mat::Glow));
    plant
}

/// Where plants root in a square patch `size` metres across: a jittered grid of `cell`-metre
/// cells, each rooting at most one plant with chance `density` (0-1), kept at least the
/// species' spacing from the others. Returns (x, z) in metres and a seed per plant.
pub fn place(seed: u64, size: f32, cell: f32, density: f32, species: Species) -> Vec<(f32, f32, u64)> {
    let mut out: Vec<(f32, f32, u64)> = Vec::new();
    let n = (size / cell) as i32;
    let space = species.spacing_m();
    for i in 0..n {
        for j in 0..n {
            let mut r = Rng::new(seed ^ ((i as u64) << 32 | j as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            if r.unit() >= density {
                continue;
            }
            let x = (i as f32 + range(&mut r, 0.1, 0.9)) * cell;
            let z = (j as f32 + range(&mut r, 0.1, 0.9)) * cell;
            if out.iter().any(|(px, pz, _)| (px - x) * (px - x) + (pz - z) * (pz - z) < space * space) {
                continue;
            }
            out.push((x, z, r.next_u64()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_grows_the_same_plant() {
        for s in Species::ALL {
            let a = s.grow(42);
            let b = s.grow(42);
            assert_eq!(a.voxels, b.voxels, "{}", s.name());
            assert!(!a.voxels.is_empty(), "{}", s.name());
            assert_ne!(a.voxels, s.grow(43).voxels, "{} varies with its seed", s.name());
        }
    }

    #[test]
    fn trees_are_tree_sized() {
        for s in [Species::Oak, Species::Birch, Species::Pine, Species::Acacia, Species::SwampTree] {
            for seed in 0..4 {
                let h = s.grow(seed).height_m();
                assert!((3.0..16.0).contains(&h), "{} {seed}: {h} m", s.name());
            }
        }
        assert!(Species::Shrub.grow(1).height_m() < 2.5);
        assert!(Species::GrassTuft.grow(1).height_m() < 1.0);
    }

    #[test]
    fn placement_keeps_its_spacing() {
        let p = place(9, 60.0, 4.0, 0.6, Species::Oak);
        assert!(!p.is_empty());
        for (i, a) in p.iter().enumerate() {
            for b in &p[i + 1..] {
                assert!((a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1) >= 49.0);
            }
        }
    }
}

#[cfg(test)]
mod sizes {
    #[test]
    #[ignore]
    fn print_sizes() {
        for s in super::Species::ALL {
            let p = s.grow(3);
            eprintln!("{:14} {:7} voxels {:5.1} m", s.name(), p.voxels.len(), p.height_m());
        }
    }
}

#[cfg(test)]
mod faces {
    #[test]
    #[ignore]
    fn print_faces() {
        use std::collections::HashSet;
        for s in super::Species::ALL {
            let p = s.grow(3);
            let set: HashSet<[i32; 3]> = p.voxels.keys().copied().collect();
            let mut f = 0;
            for k in &set {
                for d in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
                    if !set.contains(&[k[0] + d[0], k[1] + d[1], k[2] + d[2]]) {
                        f += 1;
                    }
                }
            }
            eprintln!("{:14} {:7} voxels {:7} faces", s.name(), p.voxels.len(), f);
        }
    }
}
