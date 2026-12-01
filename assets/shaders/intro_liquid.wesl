// Liquid ink for the Machine Ink studio intros (docs/design/studio-intro.md, "Liquid ink").
//
// A drop of ink that falls and splashes has to read as one wet liquid: blobs that stretch,
// merge and pinch off. Spheres joined smoothly (metaballs) do exactly that, and a signed distance
// field of them can be ray marched in the fragment shader, so no mesh is rebuilt per frame. The
// material is drawn on a proxy box that encloses the balls; each pixel of the box casts a ray,
// sphere-traces the field, and discards on a miss. A hit writes its own depth, so the liquid sits
// correctly against the paper and the voxels it turns into.
//
// Nothing moves by itself: the balls' places come from the example, which sets them from
// IntroClock::t each frame, so a recording is the same every run (globals.time is never read).
//
// On a camera without HDR, Bevy tone maps inside each material's shader rather than in a pass
// of its own, so the liquid does too (as portal.wesl does): otherwise a red drop would not match
// the red blocks it turns into, and its highlight would clip where theirs roll off.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};
@if(TONEMAP_IN_SHADER)
import bevy_core_pipeline::tonemapping::tone_mapping;

// the balls: world-space centre in xyz, radius in w (0 = unused)
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> balls: array<vec4<f32>, 32>;
// x: how many balls, y: smoothness k (metres), z: the intro clock (seconds; not used yet)
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> params: vec4<f32>;
// xyz: the direction towards the light
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<uniform> light: vec4<f32>;
// the proxy box, world space
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<uniform> box_min: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var<uniform> box_max: vec4<f32>;
// xyz: the liquid's body colour in linear light (ink by default); w: how much blue-black thin
// liquid lets through (1 for ink, 0 for a coloured liquid)
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var<uniform> tint: vec4<f32>;

// the paper's colour, in linear light (the room the liquid reflects)
const PAPER = vec3<f32>(0.890, 0.864, 0.791);

const STEPS = 72;
const HIT = 0.0015;

// Polynomial smooth minimum: the metaball blend.
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

fn scene(p: vec3<f32>) -> f32 {
    let n = u32(params.x);
    let k = max(params.y, 0.001);
    var d = 1.0e5;
    for (var i = 0u; i < 32u; i++) {
        if i >= n {
            break;
        }
        let b = balls[i];
        if b.w <= 0.0 {
            continue;
        }
        d = smin(d, length(p - b.xyz) - b.w, k);
    }
    return d;
}

// The gradient of the field (a tetrahedron of four samples).
fn normal_at(p: vec3<f32>) -> vec3<f32> {
    let e = 0.004;
    let k0 = vec3<f32>(1.0, -1.0, -1.0);
    let k1 = vec3<f32>(-1.0, -1.0, 1.0);
    let k2 = vec3<f32>(-1.0, 1.0, -1.0);
    let k3 = vec3<f32>(1.0, 1.0, 1.0);
    let g = k0 * scene(p + k0 * e) + k1 * scene(p + k1 * e) + k2 * scene(p + k2 * e) + k3 * scene(p + k3 * e);
    let l = length(g);
    if l < 1.0e-6 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    return g / l;
}

struct Out {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn fragment(in: VertexOutput) -> Out {
    let ro = view.world_position.xyz;
    let rd = normalize(in.world_position.xyz - ro);

    // the ray through the box (slabs); from the eye if it is already inside
    let inv = 1.0 / select(rd, vec3<f32>(1.0e-6), abs(rd) < vec3<f32>(1.0e-6));
    let ta = (box_min.xyz - ro) * inv;
    let tb = (box_max.xyz - ro) * inv;
    let tmin = min(ta, tb);
    let tmax = max(ta, tb);
    let t_enter = max(max(max(tmin.x, tmin.y), tmin.z), 0.0);
    let t_exit = min(min(tmax.x, tmax.y), tmax.z);

    var out: Out;
    out.color = vec4<f32>(0.0);
    out.depth = 0.0;
    if t_exit <= t_enter {
        discard;
    }

    var t = t_enter;
    var hit = false;
    for (var i = 0; i < STEPS; i++) {
        let d = scene(ro + rd * t);
        if d < HIT {
            hit = true;
            break;
        }
        t += max(d * 0.85, 0.002);
        if t > t_exit {
            break;
        }
    }
    if !hit {
        discard;
    }

    let p = ro + rd * t;
    let n = normal_at(p);
    let v = -rd;
    // guarded: a zero light direction, or a light exactly behind the view, would give NaN, and
    // NaN pixels spread through bloom
    let l = light.xyz / max(length(light.xyz), 1e-6);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.0);

    // wet ink: nearly black, a hard highlight, a broad softbox glint, and the pale room in the rim
    let lv = l + v;
    let h = lv / max(length(lv), 1e-6);
    let spec = pow(max(dot(n, h), 0.0), 260.0) * 7.0;
    let r = reflect(-v, n);
    let glint = pow(max(dot(r, l), 0.0), 28.0) * 0.28;
    let fres = 0.03 + 0.97 * pow(1.0 - ndv, 4.0);
    let room = PAPER * (0.30 + 0.70 * smoothstep(-0.3, 0.9, r.y));

    // thin liquid (a small drop, a rim) lets a little blue-black through
    let inner = scene(p - n * 0.05);
    let thin = clamp(1.0 + inner / 0.05, 0.0, 1.0);
    let blue = vec3<f32>(0.008, 0.020, 0.055) * tint.w * thin * (0.4 + 0.6 * ndl);

    var col = tint.xyz * (0.35 + 0.65 * ndl) + blue + room * fres * 0.6 + PAPER * (spec + glint);
    col = max(col, vec3<f32>(0.0));

    let clip = view.clip_from_world * vec4<f32>(p, 1.0);
    out.color = vec4<f32>(col, 1.0);
    @if(TONEMAP_IN_SHADER)
    out.color = tone_mapping(out.color, view.color_grading);
    out.depth = clip.z / clip.w;
    return out;
}
