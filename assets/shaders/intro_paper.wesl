// Paper and ink for the studio intros (docs/design/studio-intro.md, "Shaders"): bump and normal
// mapping made in the shader, with no texture files, so a flat colour reads as a real surface.
//
// Mode 0, paper: the normal is tilted by the slope of a few octaves of value noise over the
// world position: two layers of fibres (each stretched along one axis, one across the other, a
// few centimetres to a decimetre per feature) and a fine isotropic tooth, which also nudges the
// roughness; the colour mottles very slightly. Each octave fades out where one pixel covers
// about as much ground as the octave's feature (it would shimmer), so it stays subtle at the
// camera's distance and shows most under a grazing light.
//
// Mode 1, ink: low roughness (a wet sheen), fine ripples whose normals drift slowly, and a
// reflection of a faint studio (pale sky, paper below, a soft box behind that drifts), because a
// directional light alone gives a glossy surface only one pinpoint highlight and the scene has
// no environment map. The ripples bend that reflection, so the ink looks wet and alive.
//
// Deboss (any mode, up-facing surfaces): a height image of the print (R8, 0 flat to 1 pressed)
// covers a rectangle on the ground; its gradient (finite differences of the sample) tilts the
// normal so the print reads as pressed in, and the pressed area darkens a touch, as a crease
// would from ambient occlusion.
//
// Everything that moves reads `time.x`, which the example sets from IntroClock::t. It never
// reads Bevy's globals.time, so a recording is the same every run.

import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    forward_io::{VertexOutput, FragmentOutput},
    mesh_view_bindings::view,
};

// x: mode (0 paper, 1 ink), y: grain scale, z: grain strength, w: ripple strength
@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> params: vec4<f32>;
// x: seconds
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var<uniform> time: vec4<f32>;
// the deboss rectangle on the ground: x0, z0, x1, z1 (metres)
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var<uniform> deboss_rect: vec4<f32>;
// x: depth (m, 0 for none), y: 1 when the height image is real
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var<uniform> deboss_params: vec4<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var deboss_tex: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var deboss_smp: sampler;

fn hash3(p: vec3<f32>) -> f32 {
    let q = bitcast<vec3<u32>>(vec3<i32>(p));
    var h = q.x * 374761393u + q.y * 668265263u + q.z * 2147483647u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffu) / 65535.0;
}

// smooth value noise, 0 to 1
fn noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = mix(mix(hash3(i), hash3(i + vec3(1.0, 0.0, 0.0)), u.x), mix(hash3(i + vec3(0.0, 1.0, 0.0)), hash3(i + vec3(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(hash3(i + vec3(0.0, 0.0, 1.0)), hash3(i + vec3(1.0, 0.0, 1.0)), u.x), mix(hash3(i + vec3(0.0, 1.0, 1.0)), hash3(i + vec3(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

// the paper's height, in rough metres: fibres along x, fibres along z, and tooth. Each octave
// is divided by its frequency so every one tilts the normal about as much; `fade` (per octave)
// removes the ones finer than a pixel.
fn paper_height(w: vec3<f32>, s: f32, fade: vec3<f32>) -> f32 {
    let s1 = s;
    let s2 = s * 2.3;
    let s3 = s * 5.0;
    let a = noise3(vec3(w.x * s1 * 0.3, w.y * s1, w.z * s1)) / s1;
    let b = noise3(vec3(w.x * s2, w.y * s2, w.z * s2 * 0.3) + vec3(17.0, 3.0, 9.0)) / s2;
    let c = noise3(w * s3 + vec3(41.0, 7.0, 23.0)) / s3;
    return a * fade.x * 1.0 + b * fade.y * 0.7 + c * fade.z * 0.45;
}

fn ink_height(w: vec3<f32>, t: f32, fade: f32) -> f32 {
    let r = 22.0;
    let a = noise3(w * r + vec3(t * 0.11, t * 0.07, -t * 0.09)) / r;
    let b = noise3(w * r * 2.3 + vec3(-t * 0.17, t * 0.05, t * 0.13) + vec3(5.0, 9.0, 2.0)) / (r * 2.3);
    let c = noise3(w * 3.0 + vec3(0.0, t * 0.05, t * 0.04)) / 3.0;
    return (a + 0.5 * b) * fade + 0.12 * c;
}

fn deboss_height(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(deboss_tex, deboss_smp, uv, 0.0).r;
}

@fragment
fn fragment(vertex_output: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    let in = vertex_output;
    // how much ground one pixel covers (taken here, while every pixel is still in step)
    let foot = max(length(dpdx(in.world_position.xyz)), length(dpdy(in.world_position.xyz)));
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let w = in.world_position.xyz;
    let t = time.x;
    let e = 0.002;
    var n = pbr_input.N;

    if params.x < 0.5 {
        // paper
        let s = params.y;
        let fade = vec3(
            1.0 - smoothstep(0.5, 1.6, foot * s),
            1.0 - smoothstep(0.5, 1.6, foot * s * 2.3),
            1.0 - smoothstep(0.5, 1.6, foot * s * 5.0),
        );
        let h0 = paper_height(w, s, fade);
        let g = vec3(
            paper_height(w + vec3(e, 0.0, 0.0), s, fade) - h0,
            paper_height(w + vec3(0.0, e, 0.0), s, fade) - h0,
            paper_height(w + vec3(0.0, 0.0, e), s, fade) - h0,
        ) / e;
        n = normalize(n - params.z * (g - dot(g, n) * n));
        // tooth: the roughness wobbles a little; the colour mottles very slightly
        let tooth = noise3(w * s * 3.1 + vec3(3.0, 11.0, 5.0));
        let blot = noise3(w * s * 0.35);
        pbr_input.material.perceptual_roughness = clamp(pbr_input.material.perceptual_roughness + (tooth - 0.5) * 0.12 * fade.z, 0.05, 1.0);
        let bc = pbr_input.material.base_color;
        pbr_input.material.base_color = vec4(bc.rgb * (1.0 + (blot - 0.5) * 0.035 + (h0 * s - 0.5) * 0.0), bc.a);
    } else {
        // wet ink
        let fade = 1.0 - smoothstep(0.5, 1.6, foot * 22.0);
        let h0 = ink_height(w, t, fade);
        let g = vec3(
            ink_height(w + vec3(e, 0.0, 0.0), t, fade) - h0,
            ink_height(w + vec3(0.0, e, 0.0), t, fade) - h0,
            ink_height(w + vec3(0.0, 0.0, e), t, fade) - h0,
        ) / e;
        n = normalize(n - params.w * (g - dot(g, n) * n));
        // a slow swell in the sheen
        let swell = noise3(w * 1.7 + vec3(t * 0.08, 0.0, t * 0.05));
        pbr_input.material.perceptual_roughness = clamp(pbr_input.material.perceptual_roughness * (0.8 + 0.5 * swell), 0.04, 1.0);
    }

    // the print pressed into the surface (up-facing only)
    if deboss_params.x > 0.0 && deboss_params.y > 0.5 && in.world_normal.y > 0.5 {
        let size = vec2(deboss_rect.z - deboss_rect.x, deboss_rect.w - deboss_rect.y);
        let uv = (w.xz - deboss_rect.xy) / size;
        if uv.x > 0.0 && uv.x < 1.0 && uv.y > 0.0 && uv.y < 1.0 {
            let dims = vec2<f32>(textureDimensions(deboss_tex));
            let px = 1.0 / dims;
            let h = deboss_height(uv);
            // slope of the height along the ground, per metre (centred differences, a pixel each way)
            let sx = (deboss_height(uv + vec2(px.x, 0.0)) - deboss_height(uv - vec2(px.x, 0.0))) / (2.0 * px.x * size.x);
            let sz = (deboss_height(uv + vec2(0.0, px.y)) - deboss_height(uv - vec2(0.0, px.y))) / (2.0 * px.y * size.y);
            // the surface is `depth * h` below the sheet: it leans toward where the print is shallower
            let depth = deboss_params.x;
            n = normalize(n + vec3(depth * sx, 0.0, depth * sz));
            let bc = pbr_input.material.base_color;
            pbr_input.material.base_color = vec4(bc.rgb * (1.0 - 0.10 * h), bc.a);
        }
    }

    pbr_input.N = n;
    pbr_input.material.base_color = alpha_discard(pbr_input.material.flags, pbr_input.material.alpha_cutoff, pbr_input.material.base_color);
    var out: FragmentOutput;
    out.color = apply_pbr_lighting(pbr_input);
    if params.x > 0.5 {
        let v = normalize(view.world_position.xyz - w);
        let nv = clamp(dot(n, v), 0.0, 1.0);
        let r = reflect(-v, n);
        let fres = 0.04 + 0.5 * pow(1.0 - nv, 4.0);
        let sky = mix(vec3(0.5, 0.49, 0.46), vec3(0.95, 0.95, 0.93), smoothstep(-0.25, 0.35, r.y));
        // a soft box up and behind, drifting a little with the clock
        let drift = sin(t * 0.7) * 0.12;
        let box_dir = normalize(vec3(-0.1 + drift, 0.5, -0.86));
        let box = smoothstep(0.92, 0.985, dot(r, box_dir));
        let refl = (sky * 0.25 + vec3(9.0) * box) * fres;
        out.color = vec4(out.color.rgb + refl * pbr_input.material.base_color.a, out.color.a);
    }
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}
