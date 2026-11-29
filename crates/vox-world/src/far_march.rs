//! The far-march pass: draws the far field by walking its 64-tree in the fragment shader
//! (`assets/shaders/far_march.wgsl`; the contract is `docs/design/far-march-pass.md`).
//!
//! The pass runs after the opaque meshes and before the transparent ones. It loads the depth
//! they wrote and tests with reverse-Z `Greater`, so the plane shows wherever no mesh is
//! nearer. Only cameras that carry [`FarMarch`] get it, and [`FarMarchPlugin`] adds that marker
//! only when [`should_march`] says so. The main world fills [`FarMarchParams`] each frame, and
//! the tree ([`FarTreeData`], `far_tree.rs`) is uploaded here when its generation changes. While
//! the march draws the far field, the mesh rings are switched off ([`FarDraw`]).

use bevy::{
    app::{App, Plugin, PostUpdate, Update},
    asset::{AssetServer, Handle},
    camera::{Camera, Exposure, Hdr, MainPassResolutionOverride, Projection, Viewport},
    color::{ColorToComponents, LinearRgba},
    core_pipeline::{
        core_3d::{CORE_3D_DEPTH_FORMAT, main_opaque_pass_3d, main_transparent_pass_3d},
        schedule::{Core3d, Core3dSystems},
    },
    ecs::{
        component::Component,
        entity::Entity,
        query::{Has, With},
        resource::Resource,
        schedule::IntoScheduleConfigs,
        system::{Commands, Query, Res, ResMut},
    },
    light::{DirectionalLight, GlobalAmbientLight},
    math::{IVec4, Vec3, Vec4},
    pbr::{DistanceFog, FogFalloff},
    render::{
        GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
        camera::ExtractedCamera,
        diagnostic::RecordDiagnostics,
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        extract_resource::ExtractResourcePlugin,
        render_resource::{
            binding_types::{storage_buffer_read_only_sized, uniform_buffer},
            *,
        },
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        uniform::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin},
        view::{
            ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform,
            ViewUniformOffset, ViewUniforms,
        },
    },
    shader::Shader,
    transform::{TransformSystems, components::GlobalTransform},
    utils::default,
};

use crate::KeyLight;
use crate::WorldCamera;
use crate::client::{FarDraw, WorldClient};
use crate::detail::Detail;
use crate::far_tree::{FarTreeData, FarTreePlugin};

/// A root is 512 m: the far tree's grid cell (`far_tree.rs`, `docs/design/tree64.md`).
const ROOT_M: f64 = 512.0;
/// The tree buffer's header, in words (`far_march.wgsl`, `HEADER_WORDS`). A tree with fewer
/// words than this holds no grid, so it draws nothing.
const TREE_HEADER_WORDS: usize = 12;

/// Marks a camera that gets the far-march plane. The main world adds it (with
/// [`FarMarchParams`]) to the world camera when [`should_march`] holds; the render world sees it
/// through `ExtractComponentPlugin`.
#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct FarMarch;

/// The per-frame inputs of the pass, one uniform (`FarMarchParams` in `far_march.wgsl`; the
/// order and meanings are in `docs/design/far-march-pass.md`). [`fill_far_params`] writes it in
/// `PostUpdate`; a camera without the march holds the default (all zero).
#[derive(Component, Clone, Copy, Debug, Default, ShaderType, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct FarMarchParams {
    /// xyz: the camera's root key; w: most steps per ray
    pub cam: IVec4,
    /// xyz: the camera inside its root, metres (0..512); w: t_min (0: the exclusion hands over)
    pub cam_in_root: Vec4,
    /// x: max_t (metres); y: footprint (metres per metre); z: near; w: exposure
    pub march: Vec4,
    /// xyz: the view centre's chunk key (8 m chunks); w: 1 when the near chunks are excluded
    pub chunk: IVec4,
    /// x: radius squared, in chunks
    pub limits: IVec4,
    /// xyz: camera forward (unit, world)
    pub fwd: Vec4,
    /// xyz: towards the key light (unit); w unused
    pub sun: Vec4,
    /// rgb: the key light's colour times its illuminance
    pub sun_colour: Vec4,
    /// rgb: ambient light, colour times brightness
    pub ambient: Vec4,
    /// `DistanceFog.color` (linear rgba)
    pub fog_colour: Vec4,
    /// `DistanceFog.directional_light_color` (linear rgba); the exponent is `fog_params.w`
    pub fog_dir: Vec4,
    /// x: fog mode (0 off, 1 linear, 2 exponential, 3 exponential squared, 4 atmospheric);
    /// y, z: the falloff's numbers; w: the directional light exponent
    pub fog_params: Vec4,
    /// atmospheric extinction (rgb)
    pub fog_ext: Vec4,
    /// atmospheric inscattering (rgb)
    pub fog_ins: Vec4,
}

/// Whether a camera draws the far march: the detail asks for the march and the far field, and the
/// camera renders HDR. The LDR path keeps the mesh rings.
pub fn should_march(detail: Detail, has_hdr: bool) -> bool {
    detail.march && detail.far && has_hdr
}

/// A camera position (metres) split into its root (a 512 m cube) and its place in that root. The
/// root is the floor of the position over 512; the place is in [0, 512), or 512.0 when rounding
/// to f32 lands on the edge. The split is done in f64, so a position 12 km out keeps its
/// millimetres in the f32 part.
pub fn split_camera(pos_m: [f64; 3]) -> ([i32; 3], [f32; 3]) {
    let split = pos_m.map(|p| {
        let r = (p / ROOT_M).floor();
        (r as i32, (p - r * ROOT_M) as f32)
    });
    (split.map(|s| s.0), split.map(|s| s.1))
}

/// Metres per metre of distance that `px` pixels subtend, the march's refinement limit: a node
/// smaller than this is not split further. `fov_y` is the vertical field of view in radians,
/// `height_px` the viewport's height. Zero when the inputs make no sense (the shader then does
/// not refine).
pub fn footprint(fov_y: f32, height_px: f32, px: f32) -> f32 {
    let fov_ok = fov_y.is_finite() && fov_y > 0.0 && fov_y < std::f32::consts::PI;
    if !(fov_ok && height_px > 0.0 && px > 0.0) {
        return 0.0;
    }
    px * 2.0 * (fov_y * 0.5).tan() / height_px
}

/// The fog as the shader reads it: `(fog_params, fog_ext, fog_ins)`, mapped as bevy_pbr's
/// `prepare_fog` maps it. `fog_params` is (mode, a, b, directional exponent): linear is (start,
/// end), exponential and exponential squared the density, atmospheric the extinction and
/// inscattering in `fog_ext` and `fog_ins`.
pub fn fog_params_from(fog: &DistanceFog) -> (Vec4, Vec4, Vec4) {
    let exponent = fog.directional_light_exponent;
    match fog.falloff {
        FogFalloff::Linear { start, end } => {
            (Vec4::new(1.0, start, end, exponent), Vec4::ZERO, Vec4::ZERO)
        }
        FogFalloff::Exponential { density } => {
            (Vec4::new(2.0, density, 0.0, exponent), Vec4::ZERO, Vec4::ZERO)
        }
        FogFalloff::ExponentialSquared { density } => {
            (Vec4::new(3.0, density, 0.0, exponent), Vec4::ZERO, Vec4::ZERO)
        }
        FogFalloff::Atmospheric { extinction, inscattering } => (
            Vec4::new(4.0, 0.0, 0.0, exponent),
            extinction.extend(0.0),
            inscattering.extend(0.0),
        ),
    }
}

/// The colour's rgb in linear space, scaled by `scale`.
fn linear_rgb(colour: impl Into<LinearRgba>, scale: f32) -> Vec3 {
    let c: LinearRgba = colour.into();
    Vec3::new(c.red, c.green, c.blue) * scale
}

/// What [`fill_far_params`] reads from a camera, and the params it writes.
type FarFillCamera = (
    &'static GlobalTransform,
    &'static Camera,
    &'static Projection,
    Option<&'static Exposure>,
    Option<&'static DistanceFog>,
    &'static mut FarMarchParams,
);

/// Writes the march's inputs into each camera's [`FarMarchParams`], in `PostUpdate` after the
/// transforms, so the camera's place is this frame's. The params stay zero unless the march is on
/// (the detail's `march` and `far`).
fn fill_far_params(
    detail: Option<Res<Detail>>,
    w: Res<WorldClient>,
    ambient: Option<Res<GlobalAmbientLight>>,
    suns: Query<(&DirectionalLight, &GlobalTransform), With<KeyLight>>,
    mut cams: Query<FarFillCamera, With<FarMarch>>,
) {
    let d = Detail::of(detail.as_deref());
    let on = d.march && d.far;
    // The key light: towards it is the opposite of the light's travel direction. No key light
    // means no sun.
    let (sun, sun_colour) = match suns.iter().next() {
        Some((light, tf)) => {
            let towards = -tf.forward().as_vec3();
            (towards.extend(0.0), linear_rgb(light.color, light.illuminance).extend(0.0))
        }
        None => (Vec3::Y.extend(0.0), Vec4::ZERO),
    };
    let ambient_rgb = ambient.map_or(Vec4::ZERO, |a| linear_rgb(a.color, a.brightness).extend(0.0));
    // The view's chunk and radius, as the rings use them (`WorldClient::view_now`).
    let view = w.view_now();
    let [cx, cy, cz] = view.centre.0;
    let r = u32::from(view.radius);
    let radius2 = (r * r).min(i32::MAX as u32) as i32;
    let steps = d.march_steps.min(i32::MAX as u32) as i32;

    for (tf, cam, projection, exposure, fog, mut params) in &mut cams {
        if !on {
            *params = FarMarchParams::default();
            continue;
        }
        let pos = tf.translation().as_dvec3();
        let (root, inside) = split_camera(pos.to_array());
        let (fov, near) = match projection {
            Projection::Perspective(p) => (p.fov, p.near),
            _ => (0.0, 0.0),
        };
        let height = cam
            .physical_viewport_size()
            .or_else(|| cam.physical_target_size())
            .map_or(0.0, |s| s.y as f32);
        // The exposure as bevy's view uniform takes it (`ExtractedCamera::exposure`).
        let exposure = exposure.map_or_else(|| Exposure::default().exposure(), Exposure::exposure);
        let (fog_params, fog_ext, fog_ins) =
            fog.map_or((Vec4::ZERO, Vec4::ZERO, Vec4::ZERO), fog_params_from);

        *params = FarMarchParams {
            cam: IVec4::new(root[0], root[1], root[2], steps),
            cam_in_root: Vec4::new(inside[0], inside[1], inside[2], 0.0),
            march: Vec4::new(
                d.march_m,
                footprint(fov, height, d.footprint_px),
                near,
                exposure,
            ),
            chunk: IVec4::new(cx, cy, cz, 1),
            limits: IVec4::new(radius2, 0, 0, 0),
            fwd: tf.forward().as_vec3().extend(0.0),
            sun,
            sun_colour,
            ambient: ambient_rgb,
            fog_colour: fog.map_or(Vec4::ZERO, |f| LinearRgba::from(f.color).to_vec4()),
            fog_dir: fog.map_or(Vec4::ZERO, |f| {
                LinearRgba::from(f.directional_light_color).to_vec4()
            }),
            fog_params,
            fog_ext,
            fog_ins,
        };
    }
}

/// Adds the march's camera marker and params while [`should_march`] holds for the world camera,
/// and takes them away when it stops holding.
fn toggle_far_march(
    mut commands: Commands,
    detail: Option<Res<Detail>>,
    cams: Query<(Entity, Has<FarMarch>, Has<Hdr>), With<WorldCamera>>,
) {
    let d = Detail::of(detail.as_deref());
    for (cam, has, hdr) in &cams {
        let want = should_march(d, hdr);
        if want && !has {
            commands.entity(cam).insert((FarMarch, FarMarchParams::default()));
        } else if !want && has {
            commands.entity(cam).remove::<(FarMarch, FarMarchParams)>();
        }
    }
}

/// Switches the mesh rings off while the march draws the far field: the march is on, a camera
/// carries [`FarMarch`], and the tree has roots. Otherwise the rings are drawn.
fn far_draw_switch(
    detail: Option<Res<Detail>>,
    data: Res<FarTreeData>,
    marched: Query<(), (With<WorldCamera>, With<FarMarch>)>,
    mut draw: ResMut<FarDraw>,
) {
    let d = Detail::of(detail.as_deref());
    let off = d.march
        && d.far
        && !marched.is_empty()
        && data.roots > 0
        && data.words.len() > TREE_HEADER_WORDS;
    if draw.rings_off != off {
        draw.rings_off = off;
    }
}

/// Adds the pass, its inputs and the tree. Without a [`FarMarch`] camera it draws nothing.
pub struct FarMarchPlugin;

impl Plugin for FarMarchPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            ExtractComponentPlugin::<FarMarch>::default(),
            ExtractComponentPlugin::<FarMarchParams>::default(),
            UniformComponentPlugin::<FarMarchParams>::default(),
            ExtractResourcePlugin::<FarTreeData>::default(),
            FarTreePlugin,
        ))
        .init_resource::<FarDraw>()
        .add_systems(
            Update,
            (
                toggle_far_march,
                far_draw_switch.after(crate::client::receive),
            ),
        )
        .add_systems(
            PostUpdate,
            fill_far_params.after(TransformSystems::Propagate),
        );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<SpecializedRenderPipelines<FarMarchPipeline>>()
            .init_gpu_resource::<FarTreeGpu>()
            .add_systems(RenderStartup, init_far_march_pipeline)
            .add_systems(
                Render,
                (
                    prepare_far_march_pipelines.in_set(RenderSystems::Prepare),
                    upload_far_tree.in_set(RenderSystems::PrepareResources),
                    prepare_far_march_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                ),
            )
            // Between the opaque and transparent passes: after the opaque pass has cleared and
            // filled depth, before transparent objects blend over the result.
            .add_systems(
                Core3d,
                far_march_pass
                    .in_set(Core3dSystems::MainPass)
                    .after(main_opaque_pass_3d)
                    .before(main_transparent_pass_3d),
            );
    }
}

/// The far tree on the GPU: the words and the colours, as storage buffers. Uploaded by
/// [`upload_far_tree`] when the main world's generation changes.
#[derive(Resource)]
struct FarTreeGpu {
    words: RawBufferVec<u32>,
    colours: RawBufferVec<[f32; 4]>,
    /// the generation last uploaded (None: nothing yet)
    generation: Option<u64>,
}

impl Default for FarTreeGpu {
    fn default() -> Self {
        let mut words = RawBufferVec::new(BufferUsages::STORAGE);
        words.set_label(Some("far_march_tree_words"));
        let mut colours = RawBufferVec::new(BufferUsages::STORAGE);
        colours.set_label(Some("far_march_tree_colours"));
        Self { words, colours, generation: None }
    }
}

/// Uploads the tree when its generation differs from the one on the GPU. An empty tree still
/// uploads one zero element: a zero-size storage binding is invalid, and the shader discards on
/// the bad magic.
fn upload_far_tree(
    data: Option<Res<FarTreeData>>,
    mut gpu: ResMut<FarTreeGpu>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let Some(data) = data else {
        return;
    };
    if gpu.generation == Some(data.generation) {
        return;
    }
    let gpu = &mut *gpu;
    let words = gpu.words.values_mut();
    words.clear();
    if data.words.is_empty() {
        words.push(0);
    } else {
        words.extend_from_slice(&data.words);
    }
    gpu.words.write_buffer(&render_device, &render_queue);
    // (drop the copy: the GPU holds the tree, and the Vec would keep its capacity)
    *gpu.words.values_mut() = Vec::new();

    let colours = gpu.colours.values_mut();
    colours.clear();
    if data.colours.is_empty() {
        colours.push([0.0; 4]);
    } else {
        colours.extend_from_slice(&data.colours);
    }
    gpu.colours.write_buffer(&render_device, &render_queue);
    *gpu.colours.values_mut() = Vec::new();

    gpu.generation = Some(data.generation);
}

#[derive(Resource)]
struct FarMarchPipeline {
    bind_group_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
}

fn init_far_march_pipeline(mut commands: Commands, asset_server: Res<AssetServer>) {
    let shader = asset_server.load("shaders/far_march.wgsl");
    commands.insert_resource(FarMarchPipeline {
        // Group 0, bindings 0 to 3 in this order (the shader's declarations match).
        bind_group_layout: BindGroupLayoutDescriptor::new(
            "far_march_bind_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    uniform_buffer::<ViewUniform>(true),
                    uniform_buffer::<FarMarchParams>(true),
                    storage_buffer_read_only_sized(false, None),
                    storage_buffer_read_only_sized(false, None),
                ),
            ),
        ),
        shader,
    });
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct FarMarchPipelineKey {
    target_format: TextureFormat,
    samples: u32,
    depth_format: TextureFormat,
}

impl SpecializedRenderPipeline for FarMarchPipeline {
    type Key = FarMarchPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("far_march_pipeline".into()),
            layout: vec![self.bind_group_layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                entry_point: Some("far_march_vertex".into()),
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: key.depth_format,
                // The shader writes its own depth. Reverse-Z: a larger value is nearer, so
                // the plane is drawn only where it is nearer than what is already there.
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Greater),
                stencil: StencilState {
                    front: StencilFaceState::IGNORE,
                    back: StencilFaceState::IGNORE,
                    read_mask: 0,
                    write_mask: 0,
                },
                bias: DepthBiasState {
                    constant: 0,
                    slope_scale: 0.0,
                    clamp: 0.0,
                },
            }),
            multisample: MultisampleState {
                count: key.samples,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                entry_point: Some("far_march_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

#[derive(Component)]
struct FarMarchPipelineId(CachedRenderPipelineId);

fn prepare_far_march_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<FarMarchPipeline>>,
    pipeline: Res<FarMarchPipeline>,
    views: Query<(Entity, &ExtractedView, &Msaa), With<FarMarch>>,
) {
    for (entity, view, msaa) in &views {
        let pipeline_id = pipelines.specialize(
            &pipeline_cache,
            &pipeline,
            FarMarchPipelineKey {
                target_format: view.target_format,
                samples: msaa.samples(),
                depth_format: CORE_3D_DEPTH_FORMAT,
            },
        );
        commands
            .entity(entity)
            .insert(FarMarchPipelineId(pipeline_id));
    }
}

#[derive(Component)]
struct FarMarchBindGroup(BindGroup);

/// Builds the bind group for each view with [`FarMarch`]. A binding that is not there yet (the
/// tree not uploaded, say) leaves the view without one, so the pass skips it.
// Eight inputs, one per binding and resource the group needs: a parameter struct would only
// move them about.
#[allow(clippy::too_many_arguments)]
fn prepare_far_march_bind_groups(
    mut commands: Commands,
    pipeline: Res<FarMarchPipeline>,
    view_uniforms: Res<ViewUniforms>,
    params: Res<ComponentUniforms<FarMarchParams>>,
    tree: Res<FarTreeGpu>,
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    views: Query<Entity, With<FarMarch>>,
) {
    for entity in &views {
        let (Some(view_binding), Some(params_binding), Some(words), Some(colours)) = (
            view_uniforms.uniforms.binding(),
            params.binding(),
            tree.words.binding(),
            tree.colours.binding(),
        ) else {
            commands.entity(entity).remove::<FarMarchBindGroup>();
            continue;
        };
        let bind_group = render_device.create_bind_group(
            "far_march_bind_group",
            &pipeline_cache.get_bind_group_layout(&pipeline.bind_group_layout),
            &BindGroupEntries::sequential((view_binding, params_binding, words, colours)),
        );
        commands
            .entity(entity)
            .insert(FarMarchBindGroup(bind_group));
    }
}

/// What the pass reads from a view: its targets, its uniform offset, and what was prepared
/// for it (only views with [`FarMarch`] have the last two).
type FarMarchViewData = (
    &'static ViewTarget,
    &'static ViewDepthStencilTexture,
    &'static ViewUniformOffset,
    &'static DynamicUniformIndex<FarMarchParams>,
    &'static FarMarchPipelineId,
    &'static FarMarchBindGroup,
    Option<&'static MainPassResolutionOverride>,
    &'static ExtractedCamera,
);

/// Draws the plane over a view that has the pipeline and bind group prepared. The depth
/// attachment is loaded, not cleared: the opaque pass before this one has written the meshes.
fn far_march_pass(
    view: ViewQuery<FarMarchViewData>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (
        target,
        depth,
        view_uniform_offset,
        params_index,
        pipeline_id,
        bind_group,
        resolution_override,
        camera,
    ) = view.into_inner();

    let Some(pipeline) = pipeline_cache.get_render_pipeline(pipeline_id.0) else {
        return;
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let color_attachments = [Some(target.get_color_attachment())];
    let depth_stencil_attachment = Some(depth.get_attachment(StoreOp::Store));

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("far_march_pass"),
        color_attachments: &color_attachments,
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, "far_march_pass");

    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        render_pass.set_camera_viewport(&viewport);
    }

    render_pass.set_render_pipeline(pipeline);
    // Binding 0 (the view) and binding 1 (the params) are dynamic, in that order.
    render_pass.set_bind_group(
        0,
        &bind_group.0,
        &[view_uniform_offset.offset, params_index.index()],
    );
    render_pass.draw(0..3, 0..1);

    pass_span.end(&mut render_pass);
}

#[cfg(test)]
mod tests {
    const SOURCE: &str = include_str!("../../../assets/shaders/far_march.wgsl");

    fn parse() -> naga::Module {
        naga::front::wgsl::parse_str(SOURCE).unwrap_or_else(|e| {
            panic!(
                "far_march.wgsl does not parse:\n{}",
                e.emit_to_string(SOURCE)
            )
        })
    }

    /// The shader must parse and validate as WGSL, so a typo shows up in `cargo test`, not
    /// only when the client compiles the pipeline.
    #[test]
    fn far_march_wgsl_is_valid() {
        let module = parse();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("far_march.wgsl does not validate: {e:?}"));
    }

    /// Every loop is bounded: the walk's loop stops at 512 steps whatever `max_steps` says, as the
    /// CPU twin does (`MARCH_ITERATIONS`). An unbounded `loop {` or `while` must not appear.
    #[test]
    fn far_march_wgsl_bounds_its_loops() {
        assert!(
            SOURCE.contains("it < 512u"),
            "the walk loop must be bounded by `it < 512u`"
        );
        assert!(!SOURCE.contains("loop {"), "no unbounded `loop {{`");
        assert!(!SOURCE.contains("while"), "no `while` loops");
    }

    /// Group 0 holds the four bindings the Rust side builds: 0 the view, 1 the params, 2 the tree
    /// words, 3 the colours (docs/design/far-march-pass.md).
    #[test]
    fn far_march_wgsl_has_four_group0_bindings() {
        let module = parse();
        let mut bindings: Vec<u32> = module
            .global_variables
            .iter()
            .filter_map(|(_, g)| g.binding.as_ref())
            .filter(|b| b.group == 0)
            .map(|b| b.binding)
            .collect();
        bindings.sort_unstable();
        assert_eq!(bindings, vec![0, 1, 2, 3]);
    }

    /// MIRRORED from the WGSL `mask_bit_set` (far_march.wgsl): the same formula on u32 halves.
    fn wgsl_bit_set(lo: u32, hi: u32, b: u32) -> bool {
        let in_lo = b < 32;
        let word = if in_lo { lo } else { hi };
        let k = (if in_lo { b } else { b.wrapping_sub(32) }).min(31);
        ((word >> k) & 1) == 1
    }

    /// MIRRORED from the WGSL `mask_below` (far_march.wgsl): the same formula on u32 halves.
    fn wgsl_below(lo: u32, hi: u32, b: u32) -> u32 {
        let keep_lo = if b >= 32 {
            0xFFFF_FFFF
        } else {
            (1u32 << b.min(31)) - 1
        };
        let keep_hi = if b >= 32 {
            (1u32 << b.wrapping_sub(32).min(31)) - 1
        } else {
            0
        };
        (lo & keep_lo).count_ones() + (hi & keep_hi).count_ones()
    }

    /// The mirrored mask helpers agree with u64 arithmetic for every bit, on edge masks and on
    /// pseudo-random ones; and the WGSL text carries the same formulas.
    #[test]
    fn far_march_mask_helpers_match_u64() {
        assert!(SOURCE.contains("// MIRRORED in far_march.rs tests"));
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut masks = vec![0u64, u64::MAX, 1, 1 << 31, 1 << 32, 1 << 63];
        for _ in 0..2000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            masks.push(state);
        }
        for &mask in &masks {
            let (lo, hi) = (mask as u32, (mask >> 32) as u32);
            for b in 0..64u32 {
                let bit = (mask >> b) & 1 == 1;
                assert_eq!(wgsl_bit_set(lo, hi, b), bit, "bit {b} of {mask:#x}");
                let below = (mask & ((1u64 << b) - 1)).count_ones();
                assert_eq!(wgsl_below(lo, hi, b), below, "below {b} of {mask:#x}");
            }
        }
    }
}

#[cfg(test)]
mod params_tests {
    use super::*;
    use bevy::color::Color;

    fn fog(falloff: FogFalloff) -> DistanceFog {
        DistanceFog {
            color: Color::linear_rgb(0.1, 0.2, 0.3),
            directional_light_color: Color::linear_rgba(0.4, 0.5, 0.6, 0.5),
            directional_light_exponent: 6.0,
            falloff,
        }
    }

    /// The uniform is 14 vec4s, 224 bytes, as the shader declares it.
    #[test]
    fn params_uniform_is_224_bytes() {
        assert_eq!(FarMarchParams::min_size().get(), 224);
    }

    #[test]
    fn fog_linear_maps_to_mode_1_with_start_and_end() {
        let (p, e, i) = fog_params_from(&fog(FogFalloff::Linear { start: 10.0, end: 100.0 }));
        assert_eq!(p, Vec4::new(1.0, 10.0, 100.0, 6.0));
        assert_eq!(e, Vec4::ZERO);
        assert_eq!(i, Vec4::ZERO);
    }

    #[test]
    fn fog_exponential_maps_to_mode_2_with_density() {
        let (p, _, _) = fog_params_from(&fog(FogFalloff::Exponential { density: 0.01 }));
        assert_eq!(p, Vec4::new(2.0, 0.01, 0.0, 6.0));
    }

    #[test]
    fn fog_exponential_squared_maps_to_mode_3_with_density() {
        let (p, _, _) = fog_params_from(&fog(FogFalloff::ExponentialSquared { density: 0.02 }));
        assert_eq!(p, Vec4::new(3.0, 0.02, 0.0, 6.0));
    }

    #[test]
    fn fog_atmospheric_maps_to_mode_4_with_rgb_in_ext_and_ins() {
        let (p, e, i) = fog_params_from(&fog(FogFalloff::Atmospheric {
            extinction: Vec3::new(0.1, 0.2, 0.3),
            inscattering: Vec3::new(0.4, 0.5, 0.6),
        }));
        assert_eq!(p, Vec4::new(4.0, 0.0, 0.0, 6.0));
        assert_eq!(e, Vec4::new(0.1, 0.2, 0.3, 0.0));
        assert_eq!(i, Vec4::new(0.4, 0.5, 0.6, 0.0));
    }

    /// Inside one root the place is kept; across roots the key moves by one per 512 m.
    #[test]
    fn split_camera_handles_negative_and_large_positions() {
        assert_eq!(split_camera([0.0, 0.0, 0.0]), ([0, 0, 0], [0.0, 0.0, 0.0]));
        assert_eq!(split_camera([-1.0, 0.0, 511.5]), ([-1, 0, 0], [511.0, 0.0, 511.5]));
        assert_eq!(split_camera([-512.0, 512.0, 1.0]), ([-1, 1, 0], [0.0, 0.0, 1.0]));
        // 12 km east, 600 m up, 3.25 m south of the origin
        let (root, inside) = split_camera([12_000.0, 600.0, -3.25]);
        assert_eq!(root, [23, 1, -1]);
        assert_eq!(inside, [224.0, 88.0, 508.75]);
    }

    /// Split and join back give the position again, to f32 precision of the place.
    #[test]
    fn split_camera_round_trips() {
        for &p in &[-12_345.678_f64, -0.001, 0.0, 511.999, 512.0, 7_777.25, 59_999.5] {
            let (root, inside) = split_camera([p, 0.0, 0.0]);
            let back = f64::from(root[0]) * ROOT_M + f64::from(inside[0]);
            assert!((back - p).abs() < 1e-3, "{p} came back as {back}");
            assert!((0.0..=512.0).contains(&inside[0]), "place {} out of range", inside[0]);
        }
    }

    /// One pixel at fov 90 degrees is 2 / height metres per metre; px pixels scale it.
    #[test]
    fn footprint_is_pixel_angle_times_pixels() {
        let f = footprint(std::f32::consts::FRAC_PI_2, 1000.0, 2.0);
        assert!((f - 0.004).abs() < 1e-6, "got {f}");
    }

    #[test]
    fn footprint_is_zero_for_bad_inputs() {
        assert_eq!(footprint(std::f32::consts::FRAC_PI_2, 0.0, 2.0), 0.0);
        assert_eq!(footprint(0.0, 1000.0, 2.0), 0.0);
        assert_eq!(footprint(f32::NAN, 1000.0, 2.0), 0.0);
        assert_eq!(footprint(std::f32::consts::FRAC_PI_2, 1000.0, 0.0), 0.0);
    }

    #[test]
    fn march_needs_march_far_and_hdr() {
        let on = Detail { march: true, far: true, ..Detail::default() };
        assert!(should_march(on, true));
        assert!(!should_march(on, false), "an LDR camera keeps the rings");
        assert!(!should_march(Detail { march: false, ..on }, true));
        assert!(!should_march(Detail { far: false, ..on }, true));
    }
}
