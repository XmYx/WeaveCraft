// Point operators, one point per thread (crate::points). Positions are packed three floats a
// point; `a`, `b` and `out_attr` hold one float a point. Mirrors the CPU code in points.rs.

struct U {
    mode: u32,
    op: u32,
    n: u32,
    flags: u32,
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    k: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> pos: array<f32>;
@group(0) @binding(2) var<storage, read> a: array<f32>;
@group(0) @binding(3) var<storage, read> b: array<f32>;
@group(0) @binding(4) var<storage, read_write> out_pos: array<f32>;
@group(0) @binding(5) var<storage, read_write> out_attr: array<f32>;

fn binary(op: u32, x: f32, y: f32) -> f32 {
    switch op {
        case 0u: { return x + y; }
        case 1u: { return x - y; }
        case 2u: { return x * y; }
        case 3u: { return select(0.0, x / y, abs(y) > 1e-12); }
        case 4u: { return min(x, y); }
        case 5u: { return max(x, y); }
        case 6u: { return sign(x) * pow(abs(x), clamp(y, -64.0, 64.0)); }
        case 7u: {
            let m = abs(y);
            return select(0.0, x - m * floor(x / m), m > 1e-12);
        }
        case 8u: { return (x + y) * 0.5; }
        case 9u: { return select(0.0, 1.0, x >= y); }
        default: { return abs(x - y); }
    }
}

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    let i = gid.x + gid.y * groups.x * 256u;
    if i >= u.n {
        return;
    }
    let p = vec3<f32>(pos[i * 3u], pos[i * 3u + 1u], pos[i * 3u + 2u]);
    let av = a[i];
    let bv = select(b[i], u.k.x, (u.flags & 1u) != 0u);
    if u.mode == 0u {
        out_attr[i] = binary(u.op, av, bv);
        return;
    }
    var q = p;
    if u.mode == 1u {
        let s = select(1.0, av, (u.flags & 2u) != 0u);
        let r = p * s;
        q = vec3<f32>(dot(u.m0.xyz, r) + u.m0.w, dot(u.m1.xyz, r) + u.m1.w, dot(u.m2.xyz, r) + u.m2.w);
    } else {
        var dir = vec3<f32>(0.0, 1.0, 0.0);
        switch u.op {
            case 0u: { dir = vec3<f32>(1.0, 0.0, 0.0); }
            case 1u: { dir = vec3<f32>(0.0, 1.0, 0.0); }
            case 2u: { dir = vec3<f32>(0.0, 0.0, 1.0); }
            default: {
                let len = length(p);
                dir = select(vec3<f32>(0.0, 1.0, 0.0), p / len, len > 1e-6);
            }
        }
        q = p + dir * (av * u.k.x);
    }
    out_pos[i * 3u] = q.x;
    out_pos[i * 3u + 1u] = q.y;
    out_pos[i * 3u + 2u] = q.z;
}
