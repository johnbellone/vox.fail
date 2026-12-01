// Toon for the Machine Ink studio intros (docs/design/studio-intro.md, "Shaders"): a cel shader
// with halftone dots, so a block landscape reads as a printed comic panel. The light on a face
// (N.L) is quantised into flat tone bands (lit, mid, shadow); the darker bands also carry
// Ben-Day dots in the ink colour on a rotated screen-space grid, their radius growing with the
// darkness, anti-aliased with the screen derivative of the distance. Faces turned away from the
// light get the darkest band. No specular. `params.z` fades the dots in (0 = plain flat colour).
//
// The clock is `params.w` (the intro's time), never `globals.time`, so a recording repeats
// exactly. On a camera without HDR, Bevy tone maps inside each material's shader, so this does
// too (as intro_liquid.wesl does), or its colours would not match the rest of the scene.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
};
@if(TONEMAP_IN_SHADER)
import bevy_core_pipeline::tonemapping::tone_mapping;

// the lit colour (linear)
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> base: vec4<f32>;
// the dot colour (linear)
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> ink: vec4<f32>;
// xyz: the direction towards the light, w: unused (ambient is the dimmed band colour)
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var<uniform> light: vec4<f32>;
// x: dot cell (pixels), y: bands (2 or 3), z: halftone strength, w: unused
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<uniform> params: vec4<f32>;

// the paper the page is cleared to (linear light)
const PAPER = vec3<f32>(0.890, 0.864, 0.791);

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let l = light.xyz / max(length(light.xyz), 1e-6);
    let ndl = dot(n, l);

    // the dot grid, rotated 30 degrees, in pixels; the derivative is taken before any branch
    let c = cos(0.5236);
    let s = sin(0.5236);
    let p = in.position.xy / max(params.x, 2.0);
    let q = vec2<f32>(c * p.x - s * p.y, s * p.x + c * p.y);
    let cell = fract(q) - vec2<f32>(0.5);
    let dist = length(cell);
    let aa = max(fwidth(dist), 1e-4);

    // the bands: darkness (how much ink) and how far the colour dims
    var darkness = 0.0;
    var dim = 1.0;
    if params.y > 2.5 {
        if ndl < 0.18 {
            darkness = 0.85;
            dim = 0.62;
        } else if ndl < 0.60 {
            darkness = 0.45;
            dim = 0.82;
        }
    } else {
        if ndl < 0.35 {
            darkness = 0.7;
            dim = 0.72;
        }
    }
    // the colour dims only as far as the halftone is on, so before it a page is flat colour
    let k = clamp(params.z, 0.0, 1.0);
    var col = base.xyz * mix(1.0, dim, k);

    // dots: a disc whose area is the darkness
    let radius = sqrt(darkness / 3.14159) * 0.9;
    let dots = (1.0 - smoothstep(radius - aa, radius + aa, dist)) * step(0.001, darkness) * k;
    col = mix(col, ink.xyz, dots);

    var out = vec4<f32>(max(col, vec3<f32>(0.0)), 1.0);
    // on an HDR camera tone mapping is a pass of its own and none of this applies
    @if(TONEMAP_IN_SHADER) {
        out = tone_mapping(out, view.color_grading);
        // the tone curve darkens the paper the page is cleared to (which is not tone mapped),
        // so a blank block would read as grey card: lift colours near the paper back to it
        let pp = tone_mapping(vec4<f32>(PAPER, 1.0), view.color_grading);
        let near = 1.0 - clamp(distance(col, PAPER) / 0.45, 0.0, 1.0);
        out = vec4<f32>(out.xyz * mix(vec3<f32>(1.0), PAPER / max(pp.xyz, vec3<f32>(1e-3)), near), 1.0);
    }
    return out;
}
