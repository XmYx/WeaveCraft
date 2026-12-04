// Shared by the projection and drawing shaders: the frame's parameters, the packed splats (in up
// to four chunk buffers) and the projection of one Gaussian to the screen. The maths matches the
// CPU reference renderer in weavecraft-nodes (`splat.rs`) step for step.

struct Params {
    // rows of the view's linear part, with the move in .w
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    // focal (px), cx, cy, camera distance
    cam: vec4<f32>,
    // width, height, background grey, low-pass added to the 2D covariance
    size: vec4<f32>,
    // splat count, splats per chunk, flags (1 = anti-aliased, 2 = unsorted draw), random seed
    misc: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> chunk0: array<u32>;
@group(0) @binding(2) var<storage, read> chunk1: array<u32>;
@group(0) @binding(3) var<storage, read> chunk2: array<u32>;
@group(0) @binding(4) var<storage, read> chunk3: array<u32>;

const WORDS: u32 = 8u;

fn splat_word(chunk: u32, at: u32) -> u32 {
    if chunk == 0u {
        return chunk0[at];
    } else if chunk == 1u {
        return chunk1[at];
    } else if chunk == 2u {
        return chunk2[at];
    }
    return chunk3[at];
}

struct Gaussian {
    pos: vec3<f32>,
    scale: vec3<f32>,
    opacity: f32,
    rot: vec4<f32>,
    color: vec3<f32>,
};

fn load_splat(i: u32) -> Gaussian {
    let per = max(params.misc.y, 1u);
    let chunk = i / per;
    let base = (i - chunk * per) * WORDS;
    var g: Gaussian;
    g.pos = vec3<f32>(bitcast<f32>(splat_word(chunk, base)), bitcast<f32>(splat_word(chunk, base + 1u)), bitcast<f32>(splat_word(chunk, base + 2u)));
    let s01 = unpack2x16float(splat_word(chunk, base + 3u));
    let s2o = unpack2x16float(splat_word(chunk, base + 4u));
    g.scale = vec3<f32>(s01.x, s01.y, s2o.x);
    g.opacity = s2o.y;
    let q01 = unpack2x16float(splat_word(chunk, base + 5u));
    let q23 = unpack2x16float(splat_word(chunk, base + 6u));
    g.rot = vec4<f32>(q01.x, q01.y, q23.x, q23.y);
    g.color = unpack4x8unorm(splat_word(chunk, base + 7u)).xyz;
    return g;
}

struct Projected {
    visible: bool,
    xy: vec2<f32>,
    conic: vec3<f32>,
    radius: f32,
    color: vec3<f32>,
    opacity: f32,
    depth: f32,
};

fn finite(v: f32) -> bool {
    // NaN fails every comparison; infinities are outside the f32 range test
    return v == v && abs(v) <= 3.4e38;
}

fn hidden() -> Projected {
    var p: Projected;
    p.visible = false;
    p.xy = vec2<f32>(0.0);
    p.conic = vec3<f32>(0.0);
    p.radius = 0.0;
    p.color = vec3<f32>(0.0);
    p.opacity = 0.0;
    p.depth = 0.0;
    return p;
}

fn project(g: Gaussian) -> Projected {
    let pv = vec3<f32>(
        dot(params.m0.xyz, g.pos) + params.m0.w,
        dot(params.m1.xyz, g.pos) + params.m1.w,
        dot(params.m2.xyz, g.pos) + params.m2.w,
    );
    let f = params.cam.x;
    let z = pv.z + params.cam.w;
    if !(finite(z) && z > 1e-3) {
        return hidden();
    }
    let x = params.cam.y + pv.x * f / z;
    let y = params.cam.z - pv.y * f / z;
    if !(finite(x) && finite(y)) {
        return hidden();
    }
    // rotation of the quaternion (w, x, y, z), normalised as the reference does
    var q = g.rot;
    let n = sqrt(dot(q, q));
    if finite(n) && n > 1e-12 {
        q = q / n;
    } else {
        q = vec4<f32>(1.0, 0.0, 0.0, 0.0);
    }
    let qw = q.x;
    let qx = q.y;
    let qy = q.z;
    let qz = q.w;
    let r0 = vec3<f32>(1.0 - 2.0 * (qy * qy + qz * qz), 2.0 * (qx * qy + qw * qz), 2.0 * (qx * qz - qw * qy));
    let r1 = vec3<f32>(2.0 * (qx * qy - qw * qz), 1.0 - 2.0 * (qx * qx + qz * qz), 2.0 * (qy * qz + qw * qx));
    let r2 = vec3<f32>(2.0 * (qx * qz + qw * qy), 2.0 * (qy * qz - qw * qx), 1.0 - 2.0 * (qx * qx + qy * qy));
    // r0..r2 are the columns of R; each turned by the view and stretched by its scale
    let s = min(abs(g.scale), vec3<f32>(1.0e3));
    let u0 = vec3<f32>(dot(params.m0.xyz, r0), dot(params.m1.xyz, r0), dot(params.m2.xyz, r0)) * s.x;
    let u1 = vec3<f32>(dot(params.m0.xyz, r1), dot(params.m1.xyz, r1), dot(params.m2.xyz, r1)) * s.y;
    let u2 = vec3<f32>(dot(params.m0.xyz, r2), dot(params.m1.xyz, r2), dot(params.m2.xyz, r2)) * s.z;
    // the projection's Jacobian rows (screen y points down)
    let j0 = vec3<f32>(f / z, 0.0, -f * pv.x / (z * z));
    let j1 = vec3<f32>(0.0, -f / z, f * pv.y / (z * z));
    let a0 = dot(j0, u0);
    let a1 = dot(j0, u1);
    let a2 = dot(j0, u2);
    let b0 = dot(j1, u0);
    let b1 = dot(j1, u1);
    let b2 = dot(j1, u2);
    let c00 = a0 * a0 + a1 * a1 + a2 * a2;
    let c01 = a0 * b0 + a1 * b1 + a2 * b2;
    let c11 = b0 * b0 + b1 * b1 + b2 * b2;
    let lp = params.size.w;
    let a = c00 + lp;
    let b = c01;
    let c = c11 + lp;
    let det = a * c - b * b;
    if !(finite(det) && det > 1e-12) {
        return hidden();
    }
    let mid = 0.5 * (a + c);
    let lambda = mid + sqrt(max(mid * mid - det, 0.0));
    let radius = min(3.0 * sqrt(lambda), 128.0);
    if !finite(radius) {
        return hidden();
    }
    var opacity = clamp(g.opacity, 0.0, 1.0);
    if (params.misc.z & 1u) != 0u {
        // anti-aliased splats: the low-pass widens the splat, so its opacity shrinks to keep the
        // splat's total weight
        opacity = opacity * sqrt(max(c00 * c11 - c01 * c01, 0.0) / det);
    }
    var p: Projected;
    p.visible = true;
    p.xy = vec2<f32>(x, y);
    p.conic = vec3<f32>(c / det, -b / det, a / det);
    p.radius = radius;
    p.color = g.color;
    p.opacity = opacity;
    p.depth = z;
    // off screen, or too faint to reach one 8-bit step: nothing to draw
    let w = params.size.x;
    let h = params.size.y;
    if x + radius + 1.0 < 0.0 || y + radius + 1.0 < 0.0 || x - radius - 1.0 > w || y - radius - 1.0 > h || opacity < 1.0 / 255.0 {
        p.visible = false;
    }
    return p;
}
