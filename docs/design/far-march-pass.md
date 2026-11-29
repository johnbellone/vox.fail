# The far-march pass: data, uniform and shader contract (vox-cti.19)

Builds on [tree64.md](tree64.md) (the buffer and `cast_view`) and the spike in
`crates/vox-world/src/far_march.rs`. Decided with the opus oracle review (okf
`decisions/far-field-svo-and-raymarch`).

## Main world

- `FarTreeData` (resource, `crates/vox-world/src/far_tree.rs`): `words: Arc<Vec<u32>>` (the
  `Tree64::to_words()` buffer), `colours: Arc<Vec<[f32; 4]>>`, `generation: u64`, `roots: usize`.
  Rebuilt by a system when `WorldClient::far.version()` changed or the camera's root changed,
  and at most once a second; skipped (and cleared) when the march is off.
  The tree is built with `Tree64::build(camera_cell_in_half_metre_cells, reach_cells, y_roots,
  |key| far.get(key), cap_bytes)`, reach = `Detail::march_m / 0.5`, cap = `Detail::tree_mb` MB.
- **Colours** (`colours[2 * id + face]`, `id` a SERVER block id, face 0 = top, 1 = side; alpha =
  glow strength): the average of the block's tile in linear colour, from the same tile files the
  atlas is built from (`blocks.rs::tile_average`). Server ids map to the client's local ids with
  `WorldClient::local`. Ids past the table read as grey in the shader.
- `FarMarch` (the camera marker) gains no data; the per-frame inputs are a camera component
  `FarMarchParams` (`ShaderType`, `Component`, extracted with `UniformComponentPlugin`), filled
  in `PostUpdate` after transform propagation by `fill_params`.

## `FarMarchParams` (one uniform, all 16-byte members)

```
cam:        vec4<i32>   xyz = cam_root (root key of the camera), w = max_steps
cam_in_root:vec4<f32>   xyz = camera inside that root (metres, 0..512), w = t_min
march:      vec4<f32>   x = max_t, y = footprint (metres per metre), z = near, w = exposure
chunk:      vec4<i32>   xyz = cam_chunk (absolute 8 m chunk of the view centre), w = exclude (0/1)
limits:     vec4<i32>   x = radius2 (r*r, r = view radius in chunks), yzw unused
fwd:        vec4<f32>   xyz = camera forward in world space (unit)
sun:        vec4<f32>   xyz = towards the key light (unit)
sun_colour: vec4<f32>   rgb = light colour * illuminance (lux), a unused
ambient:    vec4<f32>   rgb = ambient radiance, a unused
fog_colour: vec4<f32>   Bevy DistanceFog.color (linear rgba)
fog_dir:    vec4<f32>   DistanceFog.directional_light_color rgba; (the exponent is fog_params.w)
fog_params: vec4<f32>   x = falloff mode (0 off, 1 linear, 2 exponential, 3 exponential squared,
                        4 atmospheric), y = a, z = b, w = directional_light_exponent
                        (linear: start, end; exp/exp2: density in y; atmospheric: extinction rgb in
                        fog_ext, inscattering in fog_ins)
fog_ext:    vec4<f32>   atmospheric extinction rgb
fog_ins:    vec4<f32>   atmospheric inscattering rgb
```
`march.z` (near) is `clip_from_view[3][2]` of the camera's infinite reverse-Z projection (read from
the view uniform in the shader instead of trusting this value when they differ: the shader uses
the view uniform; this field is for tests).

Fog (`fog_params.x`) mirrors `bevy_pbr`'s `apply_fog` (bevy_pbr-0.20.1/src/render/fog.wesl):
modes linear, exponential, exponential squared, atmospheric, plus the directional (sun) term
`pow(max(dot(ray, sun), 0), exponent)`. The pass shades a hit: `albedo * (sun_colour * max(N.L, 0)
/ PI + ambient) * exposure`, plus `albedo * glow`, then applies the fog by the hit's distance.
`N` is the hit face's normal from `Hit.axis` and `Hit.sign`.

## Render world

- `FarTreeData` is extracted (`ExtractResource`, cheap: `Arc`), uploaded to a `RawBufferVec<u32>`
  and a `RawBufferVec<[f32; 4]>` (`BufferUsages::STORAGE`) only when `generation` changes
  (`PrepareResources`).
- Bind group 0: binding 0 the `ViewUniform` (dynamic offset), binding 1 `FarMarchParams` (dynamic
  offset), binding 2 the tree words (storage, read-only), binding 3 the colours (storage,
  read-only). The pass draws only when the tree has been uploaded.
- The pipeline and pass are the spike's (`far_march_pass`), unchanged: colour and depth `Load`,
  depth `Greater`, MSAA from the view, `frag_depth` written.
- Cameras with an LDR target (no `Hdr`) keep the mesh rings (the pass is not registered for them).

## The shader (`assets/shaders/far_march.wgsl`, plain WGSL, no imports)

A line-by-line port of `Tree64::cast_view` (f32, root-local, stack of 6, loop cap 512, exclusion
with virtual frames), reading the buffer as `array<u32>` per the word layout in tree64.md. Hits
write `frag_depth = clip_from_view[3][2] / dot(hit_rel, fwd)`; misses `discard`.
