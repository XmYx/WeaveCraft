// Drawing: one instanced quad per splat, read through the sorted order (or straight, for the
// sort-free stochastic mode). The fragment evaluates the Gaussian at the pixel centre exactly as
// the CPU reference does, over the same pixel box. Appended to common.wgsl.

@group(0) @binding(5) var<storage, read> order: array<u32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) center: vec2<f32>,
    @location(1) @interpolate(flat) conic: vec3<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) bbox: vec4<f32>,
    @location(4) @interpolate(flat) id: u32,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    var out: VsOut;
    out.center = vec2<f32>(0.0);
    out.conic = vec3<f32>(0.0);
    out.color = vec4<f32>(0.0);
    out.bbox = vec4<f32>(0.0);
    out.id = 0u;
    // outside the clip volume: the quad is dropped
    out.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    var idx = ii;
    if (params.misc.z & 2u) == 0u {
        idx = order[ii];
    }
    if idx >= params.misc.x {
        return out;
    }
    let p = project(load_splat(idx));
    if !p.visible {
        return out;
    }
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 2.0 - 1.0;
    let px = p.xy + corner * (p.radius + 1.0);
    let w = params.size.x;
    let h = params.size.y;
    // depth for the stochastic mode's depth test: monotonic in z and inside 0..1
    let d = p.depth / (p.depth + 1.0);
    out.pos = vec4<f32>(px.x / w * 2.0 - 1.0, 1.0 - px.y / h * 2.0, d, 1.0);
    out.center = p.xy;
    out.conic = p.conic;
    out.color = vec4<f32>(p.color, p.opacity);
    out.bbox = vec4<f32>(floor(p.xy.x - p.radius), floor(p.xy.y - p.radius), ceil(p.xy.x + p.radius), ceil(p.xy.y + p.radius));
    out.id = idx;
    return out;
}

fn alpha_at(v: VsOut) -> f32 {
    let px = floor(v.pos.xy);
    if px.x < v.bbox.x || px.y < v.bbox.y || px.x > v.bbox.z || px.y > v.bbox.w {
        return 0.0;
    }
    let d = px + vec2<f32>(0.5) - v.center;
    let power = -0.5 * (v.conic.x * d.x * d.x + v.conic.z * d.y * d.y) - v.conic.y * d.x * d.y;
    if power > 0.0 {
        return 0.0;
    }
    let alpha = min(v.color.w * exp(power), 0.99);
    if alpha < 1.0 / 255.0 {
        return 0.0;
    }
    return alpha;
}

@fragment
fn fs_sorted(v: VsOut) -> @location(0) vec4<f32> {
    let alpha = alpha_at(v);
    if alpha <= 0.0 {
        discard;
    }
    return vec4<f32>(v.color.xyz, alpha);
}

fn hash(v: u32) -> u32 {
    // PCG output permutation
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

@fragment
fn fs_stochastic(v: VsOut) -> @location(0) vec4<f32> {
    let alpha = alpha_at(v);
    let px = vec2<u32>(floor(v.pos.xy));
    let pixel = px.y * u32(params.size.x) + px.x;
    let r = hash(pixel ^ hash(v.id ^ hash(params.misc.w)));
    let u = f32(r >> 8u) / 16777216.0;
    // kept with probability alpha; the nearest kept splat wins the depth test, which in
    // expectation is exactly front-to-back blending
    if u >= alpha {
        discard;
    }
    return vec4<f32>(v.color.xyz, 1.0);
}
