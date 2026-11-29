// The far-march pass: each fragment walks the 64-tree (docs/design/tree64.md) along its view ray
// and shades the first solid block it meets. The walk is a line-by-line port of
// `Tree64::cast_view` (crates/vox-core/src/tree64.rs): f32, root-local, a stack of six frames,
// a loop bound of 512, exclusion with virtual frames. Design: docs/design/far-march-pass.md.
//
// Plain WGSL with no imports, so naga can check it on its own (crates/vox-world/src/far_march.rs
// parses it in its tests). The View struct is a copy of bevy_render's view.wesl, field for field:
// binding 0 holds Bevy's ViewUniform, so the layout must match it exactly.
//
// Names that WGSL reserves (block, target, filter, half, step, sign, ...) are avoided on purpose.

struct ColorGrading {
    balance: mat3x3<f32>,
    saturation: vec3<f32>,
    contrast: vec3<f32>,
    gamma: vec3<f32>,
    gain: vec3<f32>,
    lift: vec3<f32>,
    midtone_range: vec2<f32>,
    exposure: f32,
    hue: f32,
    post_saturation: f32,
}

struct View {
    clip_from_world: mat4x4<f32>,
    unjittered_clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    world_from_view: mat4x4<f32>,
    view_from_world: mat4x4<f32>,
    clip_from_view: mat4x4<f32>,
    view_from_clip: mat4x4<f32>,
    world_position: vec3<f32>,
    exposure: f32,
    // viewport(x_origin, y_origin, width, height)
    viewport: vec4<f32>,
    main_pass_viewport: vec4<f32>,
    // 6 world-space half spaces (normal: vec3, distance: f32) ordered left, right, top, bottom, near, far.
    frustum: array<vec4<f32>, 6>,
    lod_view_world_position: vec3<f32>,
    color_grading: ColorGrading,
    mip_bias: f32,
    frame_count: u32,
};

// One uniform, all 16-byte members, in the order docs/design/far-march-pass.md gives.
struct FarMarchParams {
    // xyz = cam_root (root key of the camera), w = max_steps
    cam: vec4<i32>,
    // xyz = camera inside that root (metres, 0..512), w = t_min
    cam_in_root: vec4<f32>,
    // x = max_t, y = footprint (metres per metre), z = near (tests only), w = exposure
    march: vec4<f32>,
    // xyz = cam_chunk (absolute 8 m chunk of the view centre), w = exclude (0 or 1)
    chunk: vec4<i32>,
    // x = radius2 (r * r, r = view radius in chunks), yzw unused
    limits: vec4<i32>,
    fwd: vec4<f32>,
    sun: vec4<f32>,
    sun_colour: vec4<f32>,
    ambient: vec4<f32>,
    fog_colour: vec4<f32>,
    fog_dir: vec4<f32>,
    // x = mode (0 off, 1 linear, 2 exponential, 3 exponential squared, 4 atmospheric),
    // y = a, z = b, w = directional light exponent
    fog_params: vec4<f32>,
    fog_ext: vec4<f32>,
    fog_ins: vec4<f32>,
    // xyz = towards the second fog light (the first fill light), w unused
    fog_light2_dir: vec4<f32>,
    // rgb = that light's colour times its illuminance
    fog_light2_colour: vec4<f32>,
    // xyz = towards the third fog light (the rim light), w unused
    fog_light3_dir: vec4<f32>,
    // rgb = that light's colour times its illuminance
    fog_light3_colour: vec4<f32>,
    // rgb = the sky half of the hemisphere ambient (used for normals pointing up)
    ambient_sky: vec4<f32>,
    // rgb = the ground half of the hemisphere ambient (used for normals pointing down)
    ambient_ground: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: FarMarchParams;
@group(0) @binding(2) var<storage, read> tree: array<u32>;
@group(0) @binding(3) var<storage, read> colours: array<vec4<f32>>;
// The opaque pass's depth, read and never written: each sample's mesh distance decides where the
// plane shows. Multisampled, as the pass only runs on a multisampled camera (far_march.rs).
@group(0) @binding(4) var depth_tex: texture_depth_multisampled_2d;

// A root is 512 m; the root-local walk works in metres inside one root.
const ROOT_F: f32 = 512.0;
// The smallest |d| component (the CPU's MIN_DIR): a zero component becomes this, with its sign.
const MIN_DIR: f32 = 1e-12;
const F32_MAX: f32 = 3.4028234e38;
const PI: f32 = 3.14159265358979;
// The most frames a walk keeps: the root and levels 1 to 4.
const MAX_FRAMES: u32 = 6u;
// Grey for block ids past the colour table, and no glow.
const GREY: vec4<f32> = vec4<f32>(0.5, 0.5, 0.5, 0.0);

// The tree buffer (docs/design/tree64.md, "The buffer"): word 0 magic, 1 version, 2..4 the grid
// size in roots, 5..7 the grid's first root key (i32 bits), 8 nodes_at, 9 leaves_at, 10 total
// words, 11 node count. The root grid starts at word 12; NO_ROOT marks an empty root.
const TREE_MAGIC: u32 = 0x36345452u;
const HEADER_WORDS: u32 = 12u;
const NO_ROOT: u32 = 0xFFFFFFFFu;

struct Header {
    dims: vec3<u32>,
    origin: vec3<i32>,
    nodes_at: u32,
    leaves_at: u32,
    total: u32,
    node_count: u32,
    // dims.x * dims.y * dims.z; 0 when the buffer is not a tree (wrong magic, or a bad grid).
    ncells: u32,
}

// A node or a virtual frame in the walk (CPU: ViewFrame). Masks are two u32 halves. A virtual
// frame has both halves all ones and `virt` set to its block (never 0); a stored node has
// `virt` 0. `face` is (axis, sign) of the face the cell was entered through.
struct Frame {
    level: u32,
    mask_lo: u32,
    mask_hi: u32,
    base: u32,
    virt: u32,
    lo: vec3<f32>,
    side: f32,
    at: vec3<i32>,
    face: vec2<i32>,
}

// What a child of a frame is (CPU: Seen).
const SEEN_AIR: u32 = 0u;
const SEEN_HIT: u32 = 1u;
const SEEN_PUSH: u32 = 2u;

struct Seen {
    kind: u32,
    t: f32,
    blk: u32,
    face: vec2<i32>,
    frame: Frame,
}

// The walk's walk state (CPU: ViewWalk).
struct Walk {
    stack: array<Frame, MAX_FRAMES>,
    depth: u32,
    t: f32,
    gat: vec3<i32>,
    gface: vec2<i32>,
    steps: u32,
}

// The ray's constants and the current root (CPU: Marcher). `o` changes when the walk enters a
// root; `go` is the camera from the grid's first root.
struct March {
    d: vec3<f32>,
    o: vec3<f32>,
    go: vec3<f32>,
    gn: vec3<i32>,
    root: vec3<i32>,
    hdr: Header,
    t_min: f32,
    footprint: f32,
    exclude: bool,
    cam_chunk: vec3<i32>,
    radius2: f32,
}

// The first solid thing along the ray (CPU: Hit, without level and steps).
struct Found {
    hit: bool,
    t: f32,
    blk: u32,
    face: vec2<i32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
};

struct FragmentOutput {
    @location(0) color: vec4<f32>,
    // The samples the colour goes to: a sample a mesh holds nearer keeps the mesh's colour.
    @builtin(sample_mask) mask: u32,
};

// One triangle that covers the screen (the skybox's trick): vertices at (-1,-1), (3,-1), (-1,3).
// It sits at z = 0. The pass's depth test is `Always` and it writes no depth, so the fragment
// decides by itself which samples it covers (the sample mask).
@vertex
fn far_march_vertex(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    let clip_position = vec2(
        f32(vertex_index & 1u),
        f32((vertex_index >> 1u) & 1u),
    ) * 4.0 - vec2(1.0);

    return VertexOutput(vec4(clip_position, 0.0, 1.0));
}

// MIRRORED in far_march.rs tests (wgsl_bit_set and wgsl_below): the same formulas, checked there
// against u64 arithmetic for every bit. Keep the two in step.
//
// A 64-bit child mask is two u32 halves: bit b is in `lo` when b < 32, else bit b - 32 of `hi`.
// Shifts never reach 32: the amount is clamped to 31 and the half is chosen with select.
//   bit_set:  word = b < 32 ? lo : hi;  k = min(b < 32 ? b : b - 32, 31);  bit = (word >> k) & 1
//   below:    keep_lo = b >= 32 ? 0xFFFFFFFF : (1 << min(b, 31)) - 1
//             keep_hi = b >= 32 ? (1 << min(b - 32, 31)) - 1 : 0
//             count   = popcount(lo & keep_lo) + popcount(hi & keep_hi)
fn mask_bit_set(lo: u32, hi: u32, b: u32) -> bool {
    let in_lo = b < 32u;
    let word = select(hi, lo, in_lo);
    let k = min(select(b - 32u, b, in_lo), 31u);
    return ((word >> k) & 1u) == 1u;
}

// The number of set bits strictly below bit b of the 64-bit mask (lo, hi).
fn mask_below(lo: u32, hi: u32, b: u32) -> u32 {
    let keep_lo = select((1u << min(b, 31u)) - 1u, 0xFFFFFFFFu, b >= 32u);
    let keep_hi = select(0u, (1u << min(b - 32u, 31u)) - 1u, b >= 32u);
    return countOneBits(lo & keep_lo) + countOneBits(hi & keep_hi);
}

fn is_zero_mask(f: Frame) -> bool {
    return f.mask_lo == 0u && f.mask_hi == 0u;
}

fn no_frame() -> Frame {
    return Frame(0u, 0u, 0u, 0u, 0u, vec3<f32>(0.0), 0.0, vec3<i32>(0), vec2<i32>(0));
}

fn air_seen() -> Seen {
    return Seen(SEEN_AIR, 0.0, 0u, vec2<i32>(0), no_frame());
}

fn hit_seen(t: f32, blk: u32, face: vec2<i32>) -> Seen {
    return Seen(SEEN_HIT, t, blk, face, no_frame());
}

fn push_seen(f: Frame) -> Seen {
    return Seen(SEEN_PUSH, 0.0, 0u, vec2<i32>(0), f);
}

// Reads and checks the header. A buffer that is not a tree, or whose grid is empty or too big,
// comes back with `ncells` 0 and the caller discards the fragment.
fn read_header() -> Header {
    let empty = Header(vec3<u32>(0u), vec3<i32>(0), 0u, 0u, 0u, 0u, 0u);
    let len = arrayLength(&tree);
    if len < HEADER_WORDS || tree[0] != TREE_MAGIC {
        return empty;
    }
    // The grid holds at most 16 roots a side and 4096 in all (docs/design/tree64.md).
    let dims = vec3<u32>(tree[2], tree[3], tree[4]);
    if dims.x == 0u || dims.y == 0u || dims.z == 0u
        || dims.x > 16u || dims.y > 16u || dims.z > 16u {
        return empty;
    }
    let ncells = dims.x * dims.y * dims.z;
    let total = tree[10];
    if ncells > 4096u || HEADER_WORDS + ncells > len || total > len {
        return empty;
    }
    return Header(
        dims,
        vec3<i32>(bitcast<i32>(tree[5]), bitcast<i32>(tree[6]), bitcast<i32>(tree[7])),
        tree[8],
        tree[9],
        total,
        tree[11],
        ncells,
    );
}

// Node `n` as [mask_lo, mask_hi, base, block]. A node out of range reads as all zeros, which the
// walk takes as air (CPU: `nodes.get(n)` is None).
fn load_node(h: Header, n: u32) -> vec4<u32> {
    if n >= h.node_count {
        return vec4<u32>(0u);
    }
    let w = h.nodes_at + 4u * n;
    if w + 3u >= h.total {
        return vec4<u32>(0u);
    }
    return vec4<u32>(tree[w], tree[w + 1u], tree[w + 2u], tree[w + 3u]);
}

// The block of half-word `hw` of the leaves (two u16 per word, low half first). Past the end
// reads as 0, which the walk takes as air.
fn leaf_block(h: Header, hw: u32) -> u32 {
    let w = h.leaves_at + hw / 2u;
    if w >= h.total {
        return 0u;
    }
    return (tree[w] >> (16u * (hw % 2u))) & 0xFFFFu;
}

// The step of the ray on each axis: +1 or -1, never 0 (the direction has no zero component).
fn step_of(d: vec3<f32>) -> vec3<i32> {
    return select(vec3<i32>(-1), vec3<i32>(1), d > vec3<f32>(0.0));
}

// The t at which the ray leaves cube `at` of a lattice (side cs, lowest corner lo) on each axis,
// seen from o (CPU: Marcher::lattice).
fn lattice_tmax(m: March, o: vec3<f32>, lo: vec3<f32>, cs: f32, at: vec3<i32>) -> vec3<f32> {
    let stp = step_of(m.d);
    let pos = vec3<f32>(at + select(vec3<i32>(0), vec3<i32>(1), stp > vec3<i32>(0)));
    let edge = lo + pos * cs;
    return (edge - o) / m.d;
}

// The cell of a lattice (n cells a side) that holds the ray at t. On an axis the ray moves
// down through exactly a boundary, it is in the cell below (CPU: Marcher::index).
fn cell_at(m: March, o: vec3<f32>, lo: vec3<f32>, cs: f32, t: f32, n: vec3<f32>) -> vec3<i32> {
    let u = (o + m.d * t - lo) / cs;
    let c = select(floor(u), ceil(u) - 1.0, m.d < vec3<f32>(0.0));
    return vec3<i32>(clamp(c, vec3<f32>(0.0), n - 1.0));
}

// The face the ray came into cell `at` through: the axis whose entry plane is the latest,
// ties going to the lower axis (CPU: Marcher::entry_face). Returns (axis, sign).
fn entry_face(m: March, o: vec3<f32>, lo: vec3<f32>, cs: f32, at: vec3<i32>) -> vec2<i32> {
    let stp = step_of(m.d);
    let tmax = lattice_tmax(m, o, lo, cs, at);
    let near = tmax - vec3<f32>(cs) / abs(m.d);
    var axis = 0;
    if near.y > near[axis] {
        axis = 1;
    }
    if near.z > near[axis] {
        axis = 2;
    }
    return vec2<i32>(axis, -stp[axis]);
}

// The squared gap, in chunks, from the camera's chunk on one axis to the chunks a cube covers
// there (CPU: Marcher::touches). Cells are 0.5 m and chunks 16 cells, so the box's chunks come
// from its first and last cell; `>> 4` is floor division by 16.
fn chunk_gap2(root: i32, lo: f32, side: f32, cam: i32) -> f32 {
    let first = root * 1024 + i32(round(lo * 2.0));
    let span = i32(round(side * 2.0));
    let k_lo = first >> 4u;
    let k_hi = (first + span - 1) >> 4u;
    var gap = 0;
    if cam < k_lo {
        gap = k_lo - cam;
    } else if cam > k_hi {
        gap = cam - k_hi;
    }
    let g = f32(gap);
    return g * g;
}

// Whether the cube (lo, side, in the current root) touches the exclusion sphere.
fn touches(m: March, lo: vec3<f32>, side: f32) -> bool {
    if !m.exclude {
        return false;
    }
    let gap2 = chunk_gap2(m.root.x, lo.x, side, m.cam_chunk.x)
        + chunk_gap2(m.root.y, lo.y, side, m.cam_chunk.y)
        + chunk_gap2(m.root.z, lo.z, side, m.cam_chunk.z);
    return gap2 <= m.radius2;
}

// The frame `f` with the cell the ray is in at t, and that cell's entry face (CPU: start).
fn start(m: March, f: Frame, t: f32) -> Frame {
    let cs = f.side / 4.0;
    let at = cell_at(m, m.o, f.lo, cs, t, vec3<f32>(4.0));
    var g = f;
    g.at = at;
    g.face = entry_face(m, m.o, f.lo, cs, at);
    return g;
}

// What a node (its mask, base and cube in c, its representative block) is to the ray at t
// (CPU: Marcher::enter).
fn enter(m: March, c: Frame, blk: u32, t: f32) -> Seen {
    if is_zero_mask(c) && blk == 0u {
        return air_seen();
    }
    let touch = touches(m, c.lo, c.side);
    // A level-3 node is one chunk, so touching the sphere means inside it.
    if c.level == 3u && touch {
        return air_seen();
    }
    if is_zero_mask(c) {
        if touch || t < m.t_min {
            var f = c;
            f.mask_lo = 0xFFFFFFFFu;
            f.mask_hi = 0xFFFFFFFFu;
            f.base = 0u;
            f.virt = blk;
            return push_seen(start(m, f, t));
        }
        return hit_seen(t, blk, c.face);
    }
    // A sparse node (block 0) is never taken whole by the footprint: the walk goes down.
    if c.level > 0u && m.footprint > 0.0 && blk != 0u && !touch && t >= m.t_min
        && c.side <= t * m.footprint {
        return hit_seen(t, blk, c.face);
    }
    return push_seen(start(m, c, t));
}

// What the child at the frame's current cell is, for the ray at t (CPU: Marcher::examine).
fn examine(m: March, f: Frame, t: f32) -> Seen {
    let bit = u32(f.at.x + 4 * f.at.y + 16 * f.at.z);
    if !mask_bit_set(f.mask_lo, f.mask_hi, bit) {
        return air_seen();
    }
    let below = mask_below(f.mask_lo, f.mask_hi, bit);
    if f.level == 4u {
        // The below-th cell is the u16 at half-word 2 * base + below (a virtual frame: its block).
        var blk = f.virt;
        if f.virt == 0u {
            blk = leaf_block(m.hdr, 2u * f.base + below);
        }
        if blk == 0u || t < m.t_min {
            return air_seen();
        }
        return hit_seen(t, blk, f.face);
    }
    let cs = f.side / 4.0;
    let child_lo = f.lo + vec3<f32>(f.at) * cs;
    let child = Frame(f.level + 1u, 0u, 0u, 0u, 0u, child_lo, cs, vec3<i32>(0), f.face);
    if f.virt != 0u {
        return enter(m, child, f.virt, t);
    }
    let node = f.base + below;
    if node < f.base {
        return air_seen();
    }
    let nw = load_node(m.hdr, node);
    var stored = child;
    stored.mask_lo = nw.x;
    stored.mask_hi = nw.y;
    stored.base = nw.z;
    return enter(m, stored, nw.w, t);
}

// Steps the walk to its next cell: the top frame's next cell, or past the frame's edge the
// parent's (the frame is popped). At the grid, the next root. False when the ray leaves the grid
// (CPU: Marcher::advance). Each pass either returns or pops one frame, so the loop ends.
fn advance(m: March, w: ptr<function, Walk>) -> bool {
    for (var k = 0u; k < 8u; k++) {
        if (*w).depth == 0u {
            let tmax = lattice_tmax(m, m.go, vec3<f32>(0.0), ROOT_F, (*w).gat);
            let stp = step_of(m.d);
            let a = first_min(tmax);
            let next = (*w).gat[a] + stp[a];
            if next < 0 || next >= m.gn[a] {
                return false;
            }
            (*w).t = max((*w).t, tmax[a]);
            (*w).gat[a] = next;
            (*w).gface = vec2<i32>(i32(a), -stp[a]);
            return true;
        }
        let top_i = (*w).depth - 1u;
        var top = (*w).stack[top_i];
        let tmax = lattice_tmax(m, m.o, top.lo, top.side / 4.0, top.at);
        let stp = step_of(m.d);
        let a = first_min(tmax);
        let next = top.at[a] + stp[a];
        if next >= 0 && next < 4 {
            (*w).t = max((*w).t, tmax[a]);
            top.at[a] = next;
            top.face = vec2<i32>(i32(a), -stp[a]);
            (*w).stack[top_i] = top;
            return true;
        }
        // The ray leaves this node, so its parent's current cell is done too.
        (*w).depth -= 1u;
    }
    return false;
}

// The index of the least of three values (the lowest axis on a tie).
fn first_min(v: vec3<f32>) -> u32 {
    var best = 0u;
    if v.y < v[best] {
        best = 1u;
    }
    if v.z < v[best] {
        best = 2u;
    }
    return best;
}

// The t range over which a ray is inside the box [lo, hi). Returns (t0, t1); t0 > t1 is a miss.
fn slab(o: vec3<f32>, d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> vec2<f32> {
    let ta = (lo - o) / d;
    let tb = (hi - o) / d;
    let t0 = max(max(min(ta.x, tb.x), min(ta.y, tb.y)), min(ta.z, tb.z));
    let t1 = min(min(max(ta.x, tb.x), max(ta.y, tb.y)), max(ta.z, tb.z));
    return vec2<f32>(t0, t1);
}

// False for an infinity or a NaN. (WGSL has no isFinite in naga 30; NaN fails every comparison.)
fn is_finite(x: f32) -> bool {
    return abs(x) <= F32_MAX;
}

// The unit direction the walk runs along: scaled by its largest component first, then each zero
// component becomes MIN_DIR with its sign (CPU: unit_dir). The caller has checked it is finite.
fn unit_dir(v: vec3<f32>) -> vec3<f32> {
    let s = v / max(max(abs(v.x), abs(v.y)), abs(v.z));
    let u = s / sqrt(dot(s, s));
    return vec3<f32>(fix_component(u.x), fix_component(u.y), fix_component(u.z));
}

fn fix_component(u: f32) -> f32 {
    if abs(u) >= MIN_DIR {
        return u;
    }
    // The sign bit, not `u < 0`, so a negative zero keeps its sign as copysign does.
    let negative = (bitcast<u32>(u) & 0x80000000u) != 0u;
    return select(MIN_DIR, -MIN_DIR, negative);
}

// The first solid block along dir from the camera (CPU: Tree64::cast_view). Camera and limits
// come from `params`; the loop runs at most 512 times whatever max_steps says.
fn cast_view(hdr: Header, dir: vec3<f32>, max_t: f32) -> Found {
    let miss = Found(false, 0.0, 0u, vec2<i32>(0));
    if !(is_finite(dir.x) && is_finite(dir.y) && is_finite(dir.z)) {
        return miss;
    }
    let big = max(max(abs(dir.x), abs(dir.y)), abs(dir.z));
    if !(big > 0.0) {
        return miss;
    }

    if !(max_t >= 0.0) || !is_finite(max_t) {
        return miss;
    }
    let cam_root = params.cam.xyz;
    let cam_in_root = params.cam_in_root.xyz;
    let t_min_raw = params.cam_in_root.w;
    let fp_raw = params.march.y;
    // The camera's offset from the grid's first root, plus its place in its own root.
    let go = vec3<f32>(cam_root - hdr.origin) * ROOT_F + cam_in_root;
    let gn = vec3<i32>(hdr.dims);

    var m: March;
    m.d = unit_dir(dir);
    m.o = vec3<f32>(0.0);
    m.go = go;
    m.gn = gn;
    m.root = vec3<i32>(0);
    m.hdr = hdr;
    m.t_min = select(0.0, t_min_raw, is_finite(t_min_raw) && t_min_raw > 0.0);
    m.footprint = select(0.0, fp_raw, is_finite(fp_raw) && fp_raw > 0.0);
    m.exclude = params.chunk.w != 0;
    m.cam_chunk = params.chunk.xyz;
    m.radius2 = f32(params.limits.x);

    let max_steps = u32(clamp(params.cam.w, 0, 512));

    let g = slab(go, m.d, vec3<f32>(0.0), vec3<f32>(hdr.dims) * ROOT_F);
    if !(g.x <= g.y) {
        return miss;
    }
    let t_start = max(g.x, 0.0);
    if t_start > min(g.y, max_t) {
        return miss;
    }

    var w: Walk;
    w.depth = 0u;
    w.t = t_start;
    w.gat = cell_at(m, go, vec3<f32>(0.0), ROOT_F, t_start, vec3<f32>(gn));
    w.gface = entry_face(m, go, vec3<f32>(0.0), ROOT_F, w.gat);
    w.steps = 0u;

    for (var it = 0u; it < 512u; it++) {
        if w.t > max_t {
            return miss;
        }
        w.steps += 1u;
        if w.steps > max_steps {
            return miss;
        }
        var seen: Seen;
        if w.depth == 0u {
            // A grid cell: its root, if the tree has one.
            let idx = u32(w.gat.x) + hdr.dims.x * (u32(w.gat.y) + hdr.dims.y * u32(w.gat.z));
            let root = tree[HEADER_WORDS + idx];
            let nd = load_node(hdr, root);
            m.root = hdr.origin + w.gat;
            m.o = vec3<f32>(cam_root - m.root) * ROOT_F + cam_in_root;
            let root_frame = Frame(0u, nd.x, nd.y, nd.z, 0u, vec3<f32>(0.0), ROOT_F, vec3<i32>(0), w.gface);
            seen = enter(m, root_frame, nd.w, w.t);
        } else {
            seen = examine(m, w.stack[w.depth - 1u], w.t);
        }
        if seen.kind == SEEN_HIT {
            return Found(true, seen.t, seen.blk, seen.face);
        }
        if seen.kind == SEEN_PUSH {
            if w.depth == MAX_FRAMES {
                return miss;
            }
            w.stack[w.depth] = seen.frame;
            w.depth += 1u;
        } else if !advance(m, &w) {
            return miss;
        }
    }
    return miss;
}

// Scatter and fog, as bevy_pbr's apply_fog (pbr_functions.wesl) with no shadows. `dist` is the
// hit's distance in metres and `ray` the unit direction from the camera.
// One light's share of the directional fog, as bevy_pbr's apply_fog takes it: the view ray's cosine
// towards the light, raised to the exponent, times the light's colour. A light with no colour adds
// nothing, so an unused slot is harmless.
fn fog_scatter(ray: vec3<f32>, towards: vec3<f32>, colour: vec3<f32>) -> vec3<f32> {
    return pow(max(dot(ray, towards), 0.0), params.fog_params.w) * colour;
}

fn far_fog(col: vec3<f32>, dist: f32, ray: vec3<f32>) -> vec3<f32> {
    var scattering = vec3<f32>(0.0);
    if params.fog_dir.a > 0.0 {
        // The key light (the sun), then the fill and rim lights; the sum is scaled by exposure.
        scattering = fog_scatter(ray, params.sun.xyz, params.sun_colour.rgb)
            + fog_scatter(ray, params.fog_light2_dir.xyz, params.fog_light2_colour.rgb)
            + fog_scatter(ray, params.fog_light3_dir.xyz, params.fog_light3_colour.rgb);
        scattering = scattering * params.march.w;
    }
    let base = params.fog_colour;
    var fog_rgb = base.rgb;
    if params.fog_dir.a > 0.0 {
        fog_rgb = base.rgb + scattering * params.fog_dir.rgb * params.fog_dir.a;
    }
    let mode = i32(round(params.fog_params.x));
    if mode == 1 {
        let start_d = params.fog_params.y;
        let end_d = params.fog_params.z;
        let a = base.a * (1.0 - clamp((end_d - dist) / (end_d - start_d), 0.0, 1.0));
        return mix(col, fog_rgb, a);
    } else if mode == 2 {
        let a = base.a * (1.0 - 1.0 / exp(dist * params.fog_params.y));
        return mix(col, fog_rgb, a);
    } else if mode == 3 {
        let dd = dist * params.fog_params.y;
        let a = base.a * (1.0 - 1.0 / exp(dd * dd));
        return mix(col, fog_rgb, a);
    } else if mode == 4 {
        let extinction = 1.0 - 1.0 / exp(dist * params.fog_ext.rgb);
        let inscattering = 1.0 - 1.0 / exp(dist * params.fog_ins.rgb);
        return col * (1.0 - extinction * base.a) + fog_rgb * inscattering * base.a;
    }
    return col;
}

// The distance (metres along the ray) of a mesh whose reverse-Z depth is `depth`. Its view depth
// is near / depth, and the ray reaches that depth at t = z / cos_to_fwd. A cleared sample (depth
// 0) holds no mesh and is F32_MAX away. MIRRORED in far_march.rs (mesh_distance): keep them in step.
fn mesh_distance(depth: f32, near: f32, cos_to_fwd: f32) -> f32 {
    if !(depth > 0.0 && cos_to_fwd > 0.0 && near > 0.0) {
        return F32_MAX;
    }
    return min(near / (depth * cos_to_fwd), F32_MAX);
}

fn sample_mesh_distance(pixel: vec2<i32>, s: u32, cos_to_fwd: f32) -> f32 {
    return mesh_distance(textureLoad(depth_tex, pixel, i32(s)), view.clip_from_view[3][2], cos_to_fwd);
}

@fragment
fn far_march_fragment(in: VertexOutput) -> FragmentOutput {
    let hdr = read_header();
    if hdr.ncells == 0u {
        discard;
    }

    // Pixel position to a point on the near plane, then to a world direction from the camera.
    let uv = (in.position.xy - view.main_pass_viewport.xy) / view.main_pass_viewport.zw;
    let ndc = uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0);
    let near_point = view.view_from_clip * vec4(ndc, 1.0, 1.0);
    let view_dir = normalize(near_point.xyz / near_point.w);
    let dir = normalize((view.world_from_view * vec4(view_dir, 0.0)).xyz);

    // The mesh distances of the pixel's samples. The march stops at the farthest of them: past
    // that no sample takes the plane. A pixel whose meshes all stand nearer than t_min (where the
    // exclusion hands over, so no hit is closer) is drawn by nothing, and is dropped before the walk.
    let cos_to_fwd = dot(dir, params.fwd.xyz);
    let pixel = vec2<i32>(in.position.xy);
    let nsamp = min(textureNumSamples(depth_tex), 32u);
    var reach = 0.0;
    for (var s = 0u; s < nsamp; s++) {
        reach = max(reach, sample_mesh_distance(pixel, s, cos_to_fwd));
    }
    let t_min_raw = params.cam_in_root.w;
    let t_min = select(0.0, t_min_raw, is_finite(t_min_raw) && t_min_raw > 0.0);
    if !(reach > t_min) {
        discard;
    }

    let found = cast_view(hdr, dir, min(params.march.x, reach));
    if !found.hit {
        discard;
    }

    // The face's normal: the axis it entered through, signed.
    var normal = vec3<f32>(0.0);
    normal[found.face.x] = f32(found.face.y);
    // Top faces (+Y) take the first colour of the block's pair, sides the second.
    let top = found.face.x == 1 && found.face.y > 0;
    let ci = 2u * found.blk + select(1u, 0u, top);
    var albedo = GREY.rgb;
    var glow = GREY.a;
    if ci < arrayLength(&colours) {
        let c = colours[ci];
        albedo = c.rgb;
        glow = c.a;
    }

    // Key, fill and rim light, each a Lambert term. The slots point towards the light, as the
    // fog's do, so N.L takes them as they are.
    let sun_term = params.sun_colour.rgb * (max(dot(normal, params.sun.xyz), 0.0) / PI);
    let fill_rim = (params.fog_light2_colour.rgb * max(dot(normal, params.fog_light2_dir.xyz), 0.0)
        + params.fog_light3_colour.rgb * max(dot(normal, params.fog_light3_dir.xyz), 0.0)) / PI;
    // The hemisphere ambient: sky for normals pointing up, ground for normals pointing down.
    let hemi = mix(params.ambient_ground.rgb, params.ambient_sky.rgb, normal.y * 0.5 + 0.5);
    let lit = (sun_term + fill_rim + hemi) * params.march.w;
    var col = albedo * lit + albedo * glow;
    col = far_fog(col, found.t, dir);

    // The depth check drops points nearer than the near plane, as the rasteriser would clip them.
    // With infinite reverse-Z, clip_from_view[3][2] is the near distance and the view-space depth
    // is dot(hit_rel, fwd).
    let hit_rel = found.t * dir;
    let depth = view.clip_from_view[3][2] / dot(hit_rel, params.fwd.xyz);
    if !(depth > 0.0 && depth <= 1.0) {
        discard;
    }

    // The plane takes a sample only where the hit is nearer than the mesh there.
    var mask = 0u;
    for (var s = 0u; s < nsamp; s++) {
        if found.t < sample_mesh_distance(pixel, s, cos_to_fwd) {
            mask = mask | (1u << s);
        }
    }
    if mask == 0u {
        discard;
    }

    return FragmentOutput(vec4<f32>(col, 1.0), mask);
}
