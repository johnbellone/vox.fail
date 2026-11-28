//! Vehicles: what kinds there are, a car's state on the wire, the checks the world makes on
//! it, and the cars a level places. Engine-free; the client simulates, the server checks.

use crate::body::PLAYER_HEIGHT;
use crate::in_blocks;
use crate::world::{Bounds, Cell};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One kind of vehicle. Sizes are in blocks, relative to the car's origin (centre of the floor line).
#[derive(Debug, PartialEq)]
pub struct VehicleKind {
    pub name: &'static str,
    /// half the box the body fills: length (x), height (y), width (z)
    pub half: [f32; 3],
    /// where the driver sits
    pub seat: [f32; 3],
    /// wheel centres: front left, front right, rear left, rear right
    pub wheels: [[f32; 3]; 4],
    pub wheel_radius: f32,
    /// how near (to the car's origin) a player must stand to get in
    pub enter_radius: f32,
}

pub const FASTBACK: VehicleKind = VehicleKind {
    name: "fastback",
    half: [in_blocks(2.4), in_blocks(0.7), in_blocks(0.95)],
    seat: [in_blocks(-0.3), in_blocks(0.5), in_blocks(-0.4)],
    // body voxels x 38 / 9, y 3, z 1 / 17, less the pivot (24, 0, 9), times 0.1 m
    wheels: [
        [in_blocks(1.4), in_blocks(0.3), in_blocks(-0.8)],
        [in_blocks(1.4), in_blocks(0.3), in_blocks(0.8)],
        [in_blocks(-1.5), in_blocks(0.3), in_blocks(-0.8)],
        [in_blocks(-1.5), in_blocks(0.3), in_blocks(0.8)],
    ],
    wheel_radius: in_blocks(0.35),
    enter_radius: in_blocks(2.5),
};

/// The kind called `name`, if there is one.
pub fn kind(name: &str) -> Option<&'static VehicleKind> {
    match name {
        "fastback" => Some(&FASTBACK),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VehicleState {
    /// the car's origin, in blocks
    pub at: [f32; 3],
    /// rotation as a quaternion [x, y, z, w]
    pub rot: [f32; 4],
    /// front wheels' steer angle, radians, within ±MAX_STEER
    pub steer: f32,
    /// wheel spin angle, radians, within [0, TAU] inclusive (checked by `valid`)
    pub spin: f32,
}

pub const MAX_STEER: f32 = 0.6;
/// most cars one level may place
pub const MAX_CARS: usize = 16;

impl VehicleState {
    /// standing upright at `at`, turned `yaw` radians about y. The rotation is the usual
    /// right-handed one about +y: `[0, sin(yaw/2), 0, cos(yaw/2)]`, so a positive yaw turns +x
    /// toward -z.
    pub fn upright(at: [f32; 3], yaw: f32) -> Self {
        let h = yaw * 0.5;
        VehicleState { at, rot: [0.0, h.sin(), 0.0, h.cos()], steer: 0.0, spin: 0.0 }
    }

    /// Every number finite, `at` within `bounds` (x and z inside, y within lo-64..hi+128 as
    /// player poses are checked), rotation length within 0.98..1.02, |steer| <= MAX_STEER,
    /// spin within [0, TAU].
    pub fn valid(&self, bounds: &Bounds) -> bool {
        let finite = self.at.iter().chain(&self.rot).all(|v| v.is_finite())
            && self.steer.is_finite()
            && self.spin.is_finite();
        if !finite {
            return false;
        }
        let [x, y, z] = self.at;
        let inside = x >= bounds.lo[0] as f32
            && x < bounds.hi[0] as f32
            && z >= bounds.lo[2] as f32
            && z < bounds.hi[2] as f32
            && y >= bounds.lo[1].saturating_sub(64) as f32
            && y < bounds.hi[1].saturating_add(128) as f32;
        let len = self.rot.iter().map(|v| v * v).sum::<f32>().sqrt();
        inside
            && (0.98..=1.02).contains(&len)
            && self.steer.abs() <= MAX_STEER
            && (0.0..=std::f32::consts::TAU).contains(&self.spin)
    }

    /// Rotate a point given relative to the car into world blocks: the rotation applied to
    /// `local`, then `at` added.
    pub fn to_world(&self, local: [f32; 3]) -> [f32; 3] {
        // v + 2w(q x v) + 2 q x (q x v), for the quaternion q = (x, y, z) and scalar w
        let [qx, qy, qz, qw] = self.rot;
        let [vx, vy, vz] = local;
        let cx = qy * vz - qz * vy;
        let cy = qz * vx - qx * vz;
        let cz = qx * vy - qy * vx;
        let dx = qy * cz - qz * cy;
        let dy = qz * cx - qx * cz;
        let dz = qx * cy - qy * cx;
        [
            self.at[0] + vx + 2.0 * (qw * cx + dx),
            self.at[1] + vy + 2.0 * (qw * cy + dy),
            self.at[2] + vz + 2.0 * (qw * cz + dz),
        ]
    }
}

/// a car a level places: its kind, where, and which way it faces
#[derive(Clone, Debug, PartialEq)]
pub struct VehicleSpawn {
    pub kind: &'static VehicleKind,
    pub at: [f32; 3],
    pub yaw: f32,
}

/// The cars a level's `"world"."vehicles"` list places: each `{ "kind", "at": [x,y,z], "yaw" }`.
/// An unknown kind or a missing or non-finite `at` is an error naming its index; more than
/// MAX_CARS is an error; a non-finite yaw is 0.
pub fn spawns(level_text: &str) -> Result<Vec<VehicleSpawn>, String> {
    let v: Value = serde_json::from_str(level_text).map_err(|e| e.to_string())?;
    let Some(list) = v.get("world").and_then(|w| w.get("vehicles")) else {
        return Ok(Vec::new());
    };
    let list = list.as_array().ok_or("the vehicles must be a list")?;
    if list.len() > MAX_CARS {
        return Err(format!("a level may place at most {MAX_CARS} cars, not {}", list.len()));
    }
    list.iter()
        .enumerate()
        .map(|(i, c)| {
            let name = c
                .get("kind")
                .and_then(|k| k.as_str())
                .ok_or_else(|| format!("vehicle {i}: needs a kind"))?;
            let k = kind(name).ok_or_else(|| format!("vehicle {i}: no kind named {name:?}"))?;
            let at = vec3(c, "at").ok_or_else(|| format!("vehicle {i}: needs a position, at"))?;
            let yaw = c
                .get("yaw")
                .and_then(|y| y.as_f64())
                .map(|y| y as f32)
                .filter(|y| y.is_finite())
                .unwrap_or(0.0);
            Ok(VehicleSpawn { kind: k, at, yaw })
        })
        .collect()
}

/// Three finite numbers under `key` in a JSON object, if they are all there.
fn vec3(v: &Value, key: &str) -> Option<[f32; 3]> {
    let a = v.get(key)?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let mut out = [0.0f32; 3];
    for (o, n) in out.iter_mut().zip(a) {
        let f = n.as_f64()? as f32;
        if !f.is_finite() {
            return None;
        }
        *o = f;
    }
    Some(out)
}

/// Sideways, metres a second: top speed about 30, with room for lag.
pub const MAX_SPEED: f32 = 35.0;
/// Up, metres a second: ramps and kerbs, never flying.
pub const MAX_RISE: f32 = 6.0;
/// Down, metres a second. Banked like sideways and up (from rest a car can drop only what
/// MAX_FALL allows since its last move): a per-pose slack would let a stream of poses fall
/// without limit.
pub const MAX_FALL: f32 = 70.0;
/// How much unspent movement may be saved up, in seconds' worth.
pub const SLACK_SECONDS: f32 = 2.0;
/// Above the ground this far (blocks) for longer than AIR_SECONDS, the car gets no rise budget.
pub const AIR_HEIGHT: f32 = in_blocks(1.0);
pub const AIR_SECONDS: f32 = 1.5;
/// After AIR_SECONDS in the air a car must be coming down at least this fast, m/s; gravity
/// gives about 15 by then.
pub const MIN_SINK: f32 = 2.0;
/// An empty car goes back to its spawn after this long.
pub const EMPTY_SECONDS: f64 = 120.0;
/// ...unless a player stands this near its spawn (blocks).
pub const SPAWN_CLEAR: f32 = in_blocks(4.0);
/// ResetCar at most this often.
pub const RESET_COOLDOWN: f64 = 5.0;
/// Cars stay this many blocks inside a world's x/z bounds (an atlas tile's edge included).
pub const EDGE_MARGIN: f32 = 2.0;
/// Highest a reset searches above a blocked spawn, blocks.
pub const MAX_CLEAR_SEARCH: f32 = in_blocks(16.0);

/// One car's movement so far, as `moves::Moves` is for a player.
#[derive(Clone, Debug)]
pub struct VehicleMoves {
    last: [f32; 3],
    at: f64,
    sideways: f32,
    up: f32,
    fall: f32,
    /// when the car last went airborne (None while on the ground)
    air_since: Option<f64>,
}

impl VehicleMoves {
    /// A car started at `at` (time `now`, seconds), or None if `at` is not finite. Its first
    /// move is checked against `at`: there is always a last good position.
    pub fn new(at: [f32; 3], now: f64) -> Option<VehicleMoves> {
        if !at.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some(VehicleMoves { last: at, at: now, sideways: 0.0, up: 0.0, fall: 0.0, air_since: None })
    }

    /// Restart the car at `at` (time `now`, seconds), budgets reset. False, and nothing
    /// changes, if `at` is not finite.
    pub fn start(&mut self, at: [f32; 3], now: f64) -> bool {
        if !at.iter().all(|v| v.is_finite()) {
            return false;
        }
        self.air_since = None;
        self.accept(at, now);
        true
    }

    /// Where the car last stood, as accepted.
    pub fn last(&self) -> [f32; 3] {
        self.last
    }

    /// Spend the budget on a move to `to`. `airborne` is whether the car is more than
    /// AIR_HEIGHT above the ground (the caller works it out with `height_above_ground`).
    /// Err carries the last good position: a non-finite `to` is refused and gives it back.
    pub fn check(&mut self, to: [f32; 3], now: f64, block_size: f32, airborne: bool) -> Result<(), [f32; 3]> {
        if !to.iter().all(|v| v.is_finite()) {
            return Err(self.last);
        }
        if airborne {
            self.air_since.get_or_insert(now);
        } else {
            self.air_since = None;
        }
        let from = self.last;
        let elapsed = (now - self.at).max(0.0) as f32;
        let per_block = 1.0 / block_size.max(0.01);
        let cap = SLACK_SECONDS * per_block;
        let sideways = (self.sideways + MAX_SPEED * per_block * elapsed).min(MAX_SPEED * cap);
        let up = (self.up + MAX_RISE * per_block * elapsed).min(MAX_RISE * cap);
        let flat = ((to[0] - from[0]).powi(2) + (to[2] - from[2]).powi(2)).sqrt();
        let rise = to[1] - from[1];
        let fall = (self.fall + MAX_FALL * per_block * elapsed).min(MAX_FALL * cap);
        let flying_too_long = self.air_since.is_some_and(|t| now - t > f64::from(AIR_SECONDS));
        let hovering = flying_too_long && rise > -(MIN_SINK * per_block * elapsed);
        if flat > sideways || rise > up || -rise > fall || hovering {
            // refused: keep what was saved up, so a later honest move isn't refused too
            self.sideways = sideways;
            self.up = up;
            self.fall = fall;
            self.at = now;
            return Err(from);
        }
        self.sideways = sideways - flat;
        self.up = up - rise.max(0.0);
        self.fall = fall - (-rise).max(0.0);
        self.last = to;
        self.at = now;
        Ok(())
    }

    fn accept(&mut self, to: [f32; 3], now: f64) {
        self.last = to;
        self.at = now;
        self.sideways = 0.0;
        self.up = 0.0;
        self.fall = 0.0;
    }
}

/// The cell holding point `p`, or None if `p` is not finite.
fn cell_of(p: [f32; 3]) -> Option<Cell> {
    if !p.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some([p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32])
}

/// The car's origin plus its four wheel centres, in world blocks.
pub fn points(state: &VehicleState, kind: &VehicleKind) -> [[f32; 3]; 5] {
    let mut out = [state.at; 5];
    for (o, w) in out[1..].iter_mut().zip(kind.wheels) {
        *o = state.to_world(w);
    }
    out
}

/// None of `points` is in a solid cell (a non-finite point is not clear). Only the origin and
/// the four wheel centres are tested: it is cheap, and the body's box is checked by the
/// client's physics; the server needs only that the car is not sunk into blocks.
pub fn clear(state: &VehicleState, kind: &VehicleKind, solid: impl Fn(Cell) -> bool) -> bool {
    points(state, kind)
        .iter()
        .all(|p| cell_of(*p).is_some_and(|c| !solid(c)))
}

/// The distance from `at` down to the top of the first solid cell, if that is within `max`.
fn ground_distance(at: [f32; 3], solid: &impl Fn(Cell) -> bool, max: f32) -> Option<f32> {
    let c = cell_of(at)?;
    let max = max.max(0.0);
    let limit = max.ceil().min(4096.0) as i32;
    for k in 0..=limit {
        let j = c[1].saturating_sub(1).saturating_sub(k);
        let d = at[1] - j.saturating_add(1) as f32;
        if d > max {
            break;
        }
        if solid([c[0], j, c[2]]) {
            return Some(d.max(0.0));
        }
    }
    None
}

/// Blocks from `at` down to the first solid cell, capped at `max`.
pub fn height_above_ground(at: [f32; 3], solid: impl Fn(Cell) -> bool, max: f32) -> f32 {
    ground_distance(at, &solid, max).unwrap_or(max)
}

/// `at` is at least EDGE_MARGIN inside `bounds` on x and z.
pub fn inside_wall(at: [f32; 3], bounds: &Bounds) -> bool {
    let [x, _, z] = at;
    x >= bounds.lo[0] as f32 + EDGE_MARGIN
        && x <= bounds.hi[0] as f32 - EDGE_MARGIN
        && z >= bounds.lo[2] as f32 + EDGE_MARGIN
        && z <= bounds.hi[2] as f32 - EDGE_MARGIN
}

/// A driver's feet at `p` can stand there: the cells at its feet and head are free and there
/// is ground within 2 blocks below.
fn can_stand(p: [f32; 3], solid: &impl Fn(Cell) -> bool) -> bool {
    let (Some(feet), Some(head)) = (cell_of(p), cell_of([p[0], p[1] + PLAYER_HEIGHT, p[2]])) else {
        return false;
    };
    !solid(feet) && !solid(head) && ground_distance(p, solid, 2.0).is_some()
}

/// Where a driver steps out: the first of left-of-seat, right-of-seat, behind, in front
/// (1.5 m out, standing height free) that is clear and has ground within 2 blocks below.
pub fn exit_point(state: &VehicleState, kind: &VehicleKind, solid: impl Fn(Cell) -> bool) -> Option<[f32; 3]> {
    let d = in_blocks(1.5);
    let [sx, _, sz] = kind.seat;
    // the feet at the car's floor line (y 0 in the car's frame), not seat height
    let offsets = [[sx, 0.0, sz - d], [sx, 0.0, sz + d], [sx - d, 0.0, sz], [sx + d, 0.0, sz]];
    offsets
        .into_iter()
        .map(|local| state.to_world(local))
        .find(|&p| can_stand(p, &solid))
}

/// The lowest upright state at `spawn`'s x/z, from `spawn.at` up to MAX_CLEAR_SEARCH
/// (inclusive), in steps of one block, that is `clear`; None if none is.
pub fn find_clear_above(spawn: &VehicleSpawn, solid: impl Fn(Cell) -> bool) -> Option<VehicleState> {
    let [x, y0, z] = spawn.at;
    let mut dy = 0.0f32;
    while dy <= MAX_CLEAR_SEARCH {
        let s = VehicleState::upright([x, y0 + dy, z], spawn.yaw);
        if clear(&s, spawn.kind, &solid) {
            return Some(s);
        }
        dy += 1.0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Bounds;

    fn b() -> Bounds { Bounds { lo: [-100, -10, -100], hi: [100, 50, 100] } }

    #[test]
    fn upright_is_valid() {
        assert!(VehicleState::upright([0.0, 0.0, 0.0], 1.0).valid(&b()));
    }

    #[test]
    fn bounds_edges_lo_inclusive_hi_exclusive() {
        let at = |x: f32, y: f32, z: f32| VehicleState::upright([x, y, z], 0.0).valid(&b());
        assert!(at(-100.0, 0.0, 0.0));
        assert!(!at(100.0, 0.0, 0.0));
        assert!(at(99.9, 0.0, 0.0));
        assert!(at(0.0, 0.0, -100.0));
        assert!(!at(0.0, 0.0, 100.0));
        assert!(at(0.0, 0.0, 99.9));
        // y: lo-64 = -74 inclusive, hi+128 = 178 exclusive
        assert!(at(0.0, -74.0, 0.0));
        assert!(!at(0.0, -74.5, 0.0));
        assert!(at(0.0, 177.9, 0.0));
        assert!(!at(0.0, 178.0, 0.0));
        assert!(!at(0.0, 178.5, 0.0));
    }

    #[test]
    fn to_world_quarter_turns_about_z_and_x() {
        let h = std::f32::consts::FRAC_PI_4;
        let about_z = VehicleState { at: [0.0; 3], rot: [0.0, 0.0, h.sin(), h.cos()], steer: 0.0, spin: 0.0 };
        let p = about_z.to_world([1.0, 0.0, 0.0]);
        assert!(p.iter().zip([0.0, 1.0, 0.0]).all(|(a, b)| (a - b).abs() < 1e-4), "{p:?}");
        let about_x = VehicleState { rot: [h.sin(), 0.0, 0.0, h.cos()], ..about_z };
        let p = about_x.to_world([0.0, 1.0, 0.0]);
        assert!(p.iter().zip([0.0, 0.0, 1.0]).all(|(a, b)| (a - b).abs() < 1e-4), "{p:?}");
    }

    #[test]
    fn rotation_length_is_checked() {
        let with = |w: f32| VehicleState { rot: [0.0, 0.0, 0.0, w], ..VehicleState::upright([0.0; 3], 0.0) };
        assert!(!with(0.97).valid(&b()));
        assert!(with(0.99).valid(&b()));
        assert!(with(1.01).valid(&b()));
        assert!(!with(1.03).valid(&b()));
    }

    #[test]
    fn steer_and_spin_limits() {
        let ok = VehicleState::upright([0.0; 3], 0.0);
        assert!(VehicleState { steer: MAX_STEER, ..ok }.valid(&b()));
        assert!(VehicleState { steer: -MAX_STEER, ..ok }.valid(&b()));
        assert!(!VehicleState { steer: -0.61, ..ok }.valid(&b()));
        assert!(VehicleState { spin: std::f32::consts::TAU, ..ok }.valid(&b()));
        assert!(!VehicleState { spin: std::f32::consts::TAU + 0.01, ..ok }.valid(&b()));
    }

    #[test]
    fn spawn_yaw_at_and_count() {
        let v = spawns(r#"{"world":{"vehicles":[{"kind":"fastback","at":[0,0,0],"yaw":1e300}]}}"#).unwrap();
        assert_eq!(v[0].yaw, 0.0);
        assert!(spawns(r#"{"world":{"vehicles":[{"kind":"fastback"}]}}"#).is_err());
        let full: Vec<String> = (0..MAX_CARS).map(|_| r#"{"kind":"fastback","at":[0,0,0]}"#.into()).collect();
        let n = spawns(&format!(r#"{{"world":{{"vehicles":[{}]}}}}"#, full.join(","))).unwrap().len();
        assert_eq!(n, MAX_CARS);
    }

    #[test]
    fn bad_numbers_are_refused() {
        let ok = VehicleState::upright([0.0, 0.0, 0.0], 0.0);
        for s in [
            VehicleState { at: [f32::NAN, 0.0, 0.0], ..ok },
            VehicleState { at: [0.0, 0.0, 1e9], ..ok },
            VehicleState { rot: [0.0, 0.0, 0.0, 2.0], ..ok },
            VehicleState { rot: [0.0, f32::INFINITY, 0.0, 1.0], ..ok },
            VehicleState { steer: 1.0, ..ok },
            VehicleState { spin: -1.0, ..ok },
        ] {
            assert!(!s.valid(&b()), "{s:?}");
        }
    }

    #[test]
    fn to_world_turns_with_yaw() {
        let s = VehicleState::upright([10.0, 0.0, 10.0], std::f32::consts::FRAC_PI_2);
        let p = s.to_world([4.0, 0.0, 0.0]);
        assert!((p[0] - 10.0).abs() < 1e-4 && (p[2] - 6.0).abs() < 1e-4, "{p:?}");
    }

    #[test]
    fn level_spawns_parse() {
        let t = r#"{"world":{"vehicles":[{"kind":"fastback","at":[1,2,3],"yaw":0.5}]}}"#;
        let v = spawns(t).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].kind.name, "fastback");
        assert_eq!(v[0].at, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn level_spawns_refuse_unknown_kind_and_too_many() {
        assert!(spawns(r#"{"world":{"vehicles":[{"kind":"tank","at":[0,0,0]}]}}"#).is_err());
        let many: Vec<String> = (0..=MAX_CARS).map(|_| r#"{"kind":"fastback","at":[0,0,0]}"#.into()).collect();
        assert!(spawns(&format!(r#"{{"world":{{"vehicles":[{}]}}}}"#, many.join(","))).is_err());
        assert!(spawns(r#"{"world":{}}"#).unwrap().is_empty());
    }

    const BS: f32 = crate::BLOCK_M;

    #[test]
    fn ordinary_driving_passes() {
        let mut m = VehicleMoves::new([0.0, 0.0, 0.0], 0.0).unwrap();
        // 25 m/s for 3 s in 0.05 s steps
        let step = 25.0 * 0.05 / BS;
        for i in 1..=60 {
            assert!(m.check([step * i as f32, 0.0, 0.0], 0.05 * i as f64, BS, false).is_ok(), "step {i}");
        }
    }

    #[test]
    fn a_teleport_is_refused() {
        let mut m = VehicleMoves::new([0.0, 0.0, 0.0], 0.0).unwrap();
        assert!(m.check([crate::in_blocks(500.0), 0.0, 0.0], 0.1, BS, false).is_err());
    }

    #[test]
    fn flying_is_refused_after_air_seconds() {
        let mut m = VehicleMoves::new([0.0, 0.0, 0.0], 0.0).unwrap();
        let mut y = 0.0;
        let mut refused = false;
        for i in 1..=60 {
            y += 4.0 * 0.05 / BS; // 4 m/s up, under MAX_RISE
            if m.check([0.0, y, 0.0], 0.05 * i as f64, BS, true).is_err() { refused = true; break; }
        }
        assert!(refused, "a car climbing in the air for 3 s must be refused");
    }

    #[test]
    fn a_fall_is_allowed() {
        let mut m = VehicleMoves::new([0.0, 100.0, 0.0], 0.0).unwrap();
        assert!(m.check([0.0, 100.0 - 30.0 / BS * 0.5, 0.0], 0.5, BS, true).is_ok());
    }

    #[test]
    fn clear_and_wall_and_exit() {
        let s = VehicleState::upright([10.0, 1.0, 10.0], 0.0);
        let floor = |c: Cell| c[1] < 1;
        assert!(clear(&s, &FASTBACK, floor));
        assert!(!clear(&s, &FASTBACK, |_c: Cell| true));
        let b = Bounds { lo: [0, -10, 0], hi: [100, 50, 100] };
        assert!(inside_wall([10.0, 1.0, 10.0], &b));
        assert!(!inside_wall([1.0, 1.0, 10.0], &b));
        assert!(exit_point(&s, &FASTBACK, floor).is_some());
        assert!(exit_point(&s, &FASTBACK, |c: Cell| c[1] < 1 || c[1] > 0).is_none());
    }

    #[test]
    fn reset_searches_up_past_a_build() {
        let sp = VehicleSpawn { kind: &FASTBACK, at: [10.0, 1.0, 10.0], yaw: 0.0 };
        // a 5-block-high pile on the spawn
        let pile = |c: Cell| c[1] < 1 || (c[1] < 6 && (5..16).contains(&c[0]) && (5..16).contains(&c[2]));
        let s = find_clear_above(&sp, pile).unwrap();
        assert!(s.at[1] == 6.0, "{s:?}");
        assert!(find_clear_above(&sp, |_c: Cell| true).is_none());
    }

    #[test]
    fn exit_from_a_raised_car_finds_the_floor() {
        // the car's origin is 1.1 blocks up; the floor's top is at y 1
        let s = VehicleState::upright([10.0, 1.1, 10.0], 0.0);
        let floor = |c: Cell| c[1] < 1;
        assert!(exit_point(&s, &FASTBACK, floor).is_some());
    }

    #[test]
    fn exit_skips_a_blocked_side() {
        // a wall across the -z side (where the left-hand exit stands), from the floor up
        let s = VehicleState::upright([10.0, 1.0, 10.0], 0.0);
        let wall = |c: Cell| c[1] < 1 || ((0..=3).contains(&c[2]) && (1..=9).contains(&c[1]));
        let p = exit_point(&s, &FASTBACK, wall).expect("the right-hand side is clear");
        assert!(p[2] > 10.0, "{p:?}");
    }

    #[test]
    fn an_airborne_car_moving_level_must_sink_after_air_seconds() {
        let mut m = VehicleMoves::new([0.0, 10.0, 0.0], 0.0).unwrap();
        let mut x = 0.0;
        let mut first_refused = None;
        for i in 1..=60 {
            x += 5.0 * 0.05 / BS; // 5 m/s sideways at constant height
            let t = 0.05 * i as f64;
            if m.check([x, 10.0, 0.0], t, BS, true).is_err() && first_refused.is_none() {
                first_refused = Some(t);
            }
        }
        let t = first_refused.expect("hovering must be refused");
        assert!(t > f64::from(AIR_SECONDS), "refused at {t}");
    }

    #[test]
    fn an_airborne_car_falling_at_10_mps_is_accepted() {
        let mut m = VehicleMoves::new([0.0, 100.0, 0.0], 0.0).unwrap();
        let mut y = 100.0;
        for i in 1..=40 {
            y -= 10.0 * 0.05 / BS; // 10 m/s down
            let t = 0.05 * i as f64;
            assert!(m.check([0.0, y, 0.0], t, BS, true).is_ok(), "step {i}");
        }
    }

    #[test]
    fn a_stream_of_claimed_ten_metre_drops_runs_out() {
        let mut m = VehicleMoves::new([0.0, 100.0, 0.0], 0.0).unwrap();
        let mut y = 100.0;
        let mut refused = false;
        for i in 1..=20 {
            y -= 10.0 / BS; // each pose claims 10 m further down
            if m.check([0.0, y, 0.0], 0.05 * i as f64, BS, false).is_err() {
                refused = true;
                break;
            }
        }
        assert!(refused, "20 poses of 10 m drops in 0.05 s each must be refused");
    }

    #[test]
    fn a_moves_tracker_always_has_a_start() {
        assert!(VehicleMoves::new([f32::NAN, 0.0, 0.0], 0.0).is_none());
        let mut m = VehicleMoves::new([1.0, 2.0, 3.0], 0.0).unwrap();
        assert!(!m.start([f32::INFINITY, 0.0, 0.0], 1.0));
        assert_eq!(m.last(), [1.0, 2.0, 3.0]);
        assert_eq!(m.check([f32::NAN, 0.0, 0.0], 1.0, BS, false), Err([1.0, 2.0, 3.0]));
    }

    #[test]
    fn ground_search_does_not_overflow_far_below() {
        assert_eq!(height_above_ground([0.0, -2.1e9, 0.0], |_| false, 4.0), 4.0);
        assert_eq!(height_above_ground([0.0, -3.0e9, 0.0], |_| false, 4.0), 4.0);
    }
}
