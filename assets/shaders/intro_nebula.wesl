// Nebula for the Machine Ink studio intros (docs/design/studio-intro.md, "Shaders"): dim volumetric
// gas ray-marched through layered 3D noise, drawn on a big sphere seen from inside. It is a
// backdrop for the Big bang intro: a few wispy clouds in two tints, black in between, lit by a
// flash at a point (the gas near the flash glows, falling off with distance squared).
//
// The clock is the `params.x` uniform (the intro's own time), never `globals.time`, so a
// recording repeats exactly.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};

// x: time (s), y: overall brightness 0..1, z: density scale, w: seed
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> params: vec4<f32>;
// xyz: the flash's world position, w: its intensity
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> flash: vec4<f32>;
// the two gas colours (linear)
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<uniform> tint: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<uniform> tint2: vec4<f32>;

fn hash3(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

fn noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(hash3(i), hash3(i + vec3(1.0, 0.0, 0.0)), u.x), mix(hash3(i + vec3(0.0, 1.0, 0.0)), hash3(i + vec3(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash3(i + vec3(0.0, 0.0, 1.0)), hash3(i + vec3(1.0, 0.0, 1.0)), u.x), mix(hash3(i + vec3(0.0, 1.0, 1.0)), hash3(i + vec3(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn fbm(p0: vec3<f32>, octaves: i32) -> f32 {
    var p = p0;
    var s = 0.0;
    var a = 0.5;
    for (var i = 0; i < octaves; i++) {
        s += a * noise3(p);
        p = p * 2.03 + vec3(1.7, 9.2, 3.1);
        a *= 0.5;
    }
    return s;
}

// Gas density at world point `p`: a few big clouds (low-frequency mask) carved into filaments by
// a domain-warped fbm. 0 in the gaps, so the black stays black.
fn density(p: vec3<f32>, t: f32, seed: f32) -> f32 {
    let drift = vec3(t * 0.12, t * 0.05, -t * 0.08);
    let q = p * 0.085 + vec3(seed * 7.13, seed * 3.7, seed * 1.9) + drift;
    // where the clouds are
    let mask = smoothstep(0.48, 0.64, fbm(q * 0.5, 3));
    // most of the volume is gap: skip the warp and the fine noise there (the result is mask * fil,
    // so this changes nothing but the cost)
    if mask <= 0.0 {
        return 0.0;
    }
    // one warp, so the gas streams into filaments
    let w = vec3(fbm(q * 1.3 + 5.2, 3), fbm(q * 1.3 + 11.7, 3), fbm(q * 1.3 + 17.1, 3)) - 0.5;
    let f = fbm(q * 2.2 + w * 2.4, 5);
    // thin the body and keep the ridges
    let fil = smoothstep(0.34, 0.66, f);
    return mask * fil;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let eye = view.world_position;
    let dir = normalize(in.world_position.xyz - eye);
    let t = params.x;
    let seed = params.w;

    const STEPS = 48;
    let near = 8.0;
    let far = 55.0;
    let dt = (far - near) / f32(STEPS);
    // dither the start by a per-pixel hash so the layers of steps do not band
    let jitter = hash3(vec3(in.position.xy, fract(seed * 13.0) * 7.0));
    var d = near + dt * jitter;

    var colour = vec3(0.0);
    var trans = 1.0;
    for (var i = 0; i < STEPS; i++) {
        let p = eye + dir * d;
        let dens = density(p, t, seed) * params.z;
        if dens > 0.004 {
            // two gas colours by a second noise
            let m = smoothstep(0.35, 0.6, fbm(p * 0.05 + vec3(seed * 2.0, 4.0, 8.0), 2));
            let gas = mix(tint.rgb, tint2.rgb, m);
            // the flash lights the gas near it: inverse square, softened so it never blows up
            let r = distance(p, flash.xyz);
            let lit = flash.w * 30.0 / (r * r + 40.0);
            // a faint glow of its own (scaled by the brightness) ...
            colour += trans * gas * 0.35 * dens * dt * 0.22 * params.y;
            // ... and the flash's light, which does not wait for the brightness
            colour += trans * gas * lit * dens * dt * 0.22;
            trans *= exp(-dens * dt * 0.05);
        }
        d += dt;
    }
    return vec4(colour, 1.0);
}
