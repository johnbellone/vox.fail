//! Vehicles: what kinds there are, a car's state on the wire, the checks the world makes on
//! it, and the cars a level places. Engine-free; the client simulates, the server checks.

use crate::in_blocks;
use crate::world::Bounds;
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
}
