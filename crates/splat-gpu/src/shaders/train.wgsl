// Training on the GPU. Every kernel shares one bind group (eight storage buffers, the portable
// minimum) and one uniform block. The maths is the CPU reference's (train/model.rs, train/cpu.rs)
// line for line; the CPU tests check the two agree.

struct U {
    rot0: vec4<f32>,
    rot1: vec4<f32>,
    rot2: vec4<f32>,
    // fx, fy, cx, cy
    intr: vec4<f32>,
    // width, height, tiles across, tiles down
    img: vec4<u32>,
    // splats, flags, image index, seed
    misc: vec4<u32>,
    // far depth, 1 / (pixels * 3), pixels per unit of normalised device coordinates, noise scale
    misc2: vec4<f32>,
    // splat capacity, duplicate capacity, extra parameters, tiles
    lay0: vec4<u32>,
    // aux: total at, ranges at, target at, sky width
    lay1: vec4<u32>,
    // state: v at, stats at; extras: m at, v at
    lay2: vec4<u32>,
    // grads: extras at, splats at; extras: background at, vignette at
    lay3: vec4<u32>,
    // extras: sky at, exposure at; sky height
    lay4: vec4<u32>,
    lr: array<vec4<f32>, 4>,
    // learning rates: background, vignette, sky, exposure
    lrx: vec4<f32>,
    // beta1, beta2, epsilon, 1 - beta1^t
    adam: vec4<f32>,
    // 1 - beta2^t
    adam2: vec4<f32>,
};

const STRIDE: u32 = 14u;
const PSTRIDE: u32 = 16u;
const GSTRIDE: u32 = 9u;
const TILE: u32 = 16u;
const LOW_PASS: f32 = 0.3;
const NEAR: f32 = 0.01;
const T_MIN: f32 = 1e-4;
const BATCH: u32 = 128u;
const SKY_MAP: u32 = 1u;
const LEARN_BG: u32 = 2u;
const EXPOSURE: u32 = 4u;
const VIGNETTE: u32 = 8u;
const NOISE: u32 = 16u;

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read_write> params: array<f32>;
@group(0) @binding(2) var<storage, read_write> state: array<f32>;
@group(0) @binding(3) var<storage, read_write> proj: array<f32>;
@group(0) @binding(4) var<storage, read_write> aux: array<u32>;
@group(0) @binding(5) var<storage, read_write> keys: array<u32>;
@group(0) @binding(6) var<storage, read_write> vals: array<u32>;
@group(0) @binding(7) var<storage, read_write> grads: array<atomic<u32>>;
@group(0) @binding(8) var<storage, read_write> extras: array<f32>;

fn finite(v: f32) -> bool {
    return v == v && abs(v) <= 3.4e38;
}

fn sigmoid(x: f32) -> f32 {
    return 1.0 / (1.0 + exp(-x));
}

fn flat_id(wid: vec3<u32>, nwg: vec3<u32>, lid: u32, size: u32) -> u32 {
    return (wid.x + wid.y * nwg.x) * size + lid;
}

fn global_add(i: u32, v: f32) {
    if v == 0.0 || !finite(v) {
        return;
    }
    var old = atomicLoad(&grads[i]);
    loop {
        let r = atomicCompareExchangeWeak(&grads[i], old, bitcast<u32>(bitcast<f32>(old) + v));
        if r.exchanged {
            break;
        }
        old = r.old_value;
    }
}

fn quat_mat(q: vec4<f32>) -> mat3x3<f32> {
    let w = q.x;
    let x = q.y;
    let y = q.z;
    let z = q.w;
    // columns of R (WGSL matrices are column-major)
    return mat3x3<f32>(
        vec3<f32>(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3<f32>(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3<f32>(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)),
    );
}

fn outer(a: vec3<f32>, b: vec3<f32>) -> mat3x3<f32> {
    // [row r][column c] = a[r] * b[c]
    return mat3x3<f32>(a * b.x, a * b.y, a * b.z);
}

fn cam_rot() -> mat3x3<f32> {
    // rows of the camera rotation, as columns of its transpose
    return transpose(mat3x3<f32>(u.rot0.xyz, u.rot1.xyz, u.rot2.xyz));
}

struct Fwd {
    ok: bool,
    pc: vec3<f32>,
    q: vec4<f32>,
    qn: f32,
    s: vec3<f32>,
    r: mat3x3<f32>,
    sigma: mat3x3<f32>,
    mean: vec2<f32>,
    conic: vec3<f32>,
    radius: f32,
    rect: vec4<u32>,
};

fn param(i: u32, k: u32) -> f32 {
    return params[i * STRIDE + k];
}

fn project_one(i: u32) -> Fwd {
    var f: Fwd;
    f.ok = false;
    let pos = vec3<f32>(param(i, 0u), param(i, 1u), param(i, 2u));
    let w = cam_rot();
    f.pc = w * pos + vec3<f32>(u.rot0.w, u.rot1.w, u.rot2.w);
    let z = f.pc.z;
    if !(finite(z) && z > NEAR) {
        return f;
    }
    let raw = vec4<f32>(param(i, 6u), param(i, 7u), param(i, 8u), param(i, 9u));
    f.qn = sqrt(dot(raw, raw));
    if !(finite(f.qn) && f.qn > 1e-12) {
        return f;
    }
    f.q = raw / f.qn;
    f.s = exp(clamp(vec3<f32>(param(i, 3u), param(i, 4u), param(i, 5u)), vec3<f32>(-30.0), vec3<f32>(10.0)));
    f.r = quat_mat(f.q);
    let m = f.r * mat3x3<f32>(vec3<f32>(f.s.x, 0.0, 0.0), vec3<f32>(0.0, f.s.y, 0.0), vec3<f32>(0.0, 0.0, f.s.z));
    f.sigma = m * transpose(m);
    let fx = u.intr.x;
    let fy = u.intr.y;
    // J as a 3x2 WGSL matrix (two columns = J's rows); T = J W, with rows t0, t1
    let j0 = vec3<f32>(fx / z, 0.0, -fx * f.pc.x / (z * z));
    let j1 = vec3<f32>(0.0, fy / z, -fy * f.pc.y / (z * z));
    let t0 = j0 * w;
    let t1 = j1 * w;
    let st0 = f.sigma * t0;
    let st1 = f.sigma * t1;
    let a = dot(t0, st0) + LOW_PASS;
    let b = dot(t0, st1);
    let c = dot(t1, st1) + LOW_PASS;
    let det = a * c - b * b;
    if !(finite(det) && det > 1e-12) {
        return f;
    }
    f.conic = vec3<f32>(c / det, -b / det, a / det);
    let mid = 0.5 * (a + c);
    let lambda = mid + sqrt(max(mid * mid - det, 0.0));
    f.radius = ceil(3.0 * sqrt(lambda));
    f.mean = vec2<f32>(fx * f.pc.x / z + u.intr.z, fy * f.pc.y / z + u.intr.w);
    if !(finite(f.radius) && finite(f.mean.x) && finite(f.mean.y)) {
        return f;
    }
    let ts = f32(TILE);
    let x0 = floor((f.mean.x - f.radius) / ts);
    let x1 = floor((f.mean.x + f.radius) / ts);
    let y0 = floor((f.mean.y - f.radius) / ts);
    let y1 = floor((f.mean.y + f.radius) / ts);
    if x1 < 0.0 || y1 < 0.0 || x0 >= f32(u.img.z) || y0 >= f32(u.img.w) {
        return f;
    }
    f.rect = vec4<u32>(u32(max(x0, 0.0)), u32(max(y0, 0.0)), min(u32(x1), u.img.z - 1u), min(u32(y1), u.img.w - 1u));
    f.ok = true;
    return f;
}

fn depth_key(z: f32) -> u32 {
    let far = max(u.misc2.x, NEAR * 2.0);
    let t = clamp(log(z / NEAR) / log(far / NEAR), 0.0, 1.0);
    return min(u32(t * 65535.0), 65535u);
}

// --- 1. projection: screen values, tile rectangle and tile count per splat; clears its gradients

@compute @workgroup_size(256)
fn project(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = flat_id(wid, nwg, lid, 256u);
    if i >= u.misc.x {
        return;
    }
    for (var k = 0u; k < GSTRIDE; k = k + 1u) {
        atomicStore(&grads[u.lay3.y + i * GSTRIDE + k], 0u);
    }
    let f = project_one(i);
    let base = i * PSTRIDE;
    if !f.ok {
        aux[i] = 0u;
        proj[base + 12u] = bitcast<f32>(1u);
        proj[base + 13u] = 0.0;
        proj[base + 14u] = 0.0;
        proj[base + 15u] = 0.0;
        return;
    }
    proj[base] = f.mean.x;
    proj[base + 1u] = f.mean.y;
    proj[base + 2u] = f.conic.x;
    proj[base + 3u] = f.conic.y;
    proj[base + 4u] = f.conic.z;
    proj[base + 5u] = sigmoid(param(i, 13u));
    proj[base + 6u] = param(i, 10u);
    proj[base + 7u] = param(i, 11u);
    proj[base + 8u] = param(i, 12u);
    proj[base + 9u] = f.pc.z;
    proj[base + 10u] = f.radius;
    proj[base + 11u] = 0.0;
    proj[base + 12u] = bitcast<f32>(f.rect.x);
    proj[base + 13u] = bitcast<f32>(f.rect.y);
    proj[base + 14u] = bitcast<f32>(f.rect.z);
    proj[base + 15u] = bitcast<f32>(f.rect.w);
    aux[i] = (f.rect.z - f.rect.x + 1u) * (f.rect.w - f.rect.y + 1u);
}

fn rect_of(i: u32) -> vec4<u32> {
    let base = i * PSTRIDE;
    return vec4<u32>(bitcast<u32>(proj[base + 12u]), bitcast<u32>(proj[base + 13u]), bitcast<u32>(proj[base + 14u]), bitcast<u32>(proj[base + 15u]));
}

fn rect_count(r: vec4<u32>) -> u32 {
    if r.x > r.z || r.y > r.w {
        return 0u;
    }
    return (r.z - r.x + 1u) * (r.w - r.y + 1u);
}

// --- 2. after the scan turned the counts into offsets: the total

@compute @workgroup_size(1)
fn total() {
    let n = u.misc.x;
    if n == 0u {
        aux[u.lay1.x] = 0u;
        return;
    }
    aux[u.lay1.x] = aux[n - 1u] + rect_count(rect_of(n - 1u));
}

// --- 3. one (tile, depth) key per tile a splat touches

@compute @workgroup_size(256)
fn emit(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = flat_id(wid, nwg, lid, 256u);
    if i >= u.misc.x {
        return;
    }
    let r = rect_of(i);
    if rect_count(r) == 0u {
        return;
    }
    let dk = depth_key(proj[i * PSTRIDE + 9u]);
    var at = aux[i];
    for (var y = r.y; y <= r.w; y = y + 1u) {
        for (var x = r.x; x <= r.z; x = x + 1u) {
            if at < u.lay0.y {
                keys[at] = ((y * u.img.z + x) << 16u) | dk;
                vals[at] = i;
            }
            at = at + 1u;
        }
    }
}

// --- 4. each tile's range in the sorted list

@compute @workgroup_size(256)
fn clear_ranges(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let t = flat_id(wid, nwg, lid, 256u);
    if t >= u.lay0.w {
        return;
    }
    aux[u.lay1.y + 2u * t] = 0u;
    aux[u.lay1.y + 2u * t + 1u] = 0u;
}

fn sorted_count() -> u32 {
    return min(aux[u.lay1.x], u.lay0.y);
}

@compute @workgroup_size(256)
fn ranges(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = flat_id(wid, nwg, lid, 256u);
    let n = sorted_count();
    if i >= n {
        return;
    }
    let t = keys[i] >> 16u;
    if t >= u.lay0.w {
        return;
    }
    if i == 0u || (keys[i - 1u] >> 16u) != t {
        aux[u.lay1.y + 2u * t] = i;
    }
    if i + 1u == n || (keys[i + 1u] >> 16u) != t {
        aux[u.lay1.y + 2u * t + 1u] = i + 1u;
    }
}

// --- 5. per tile: composite front to back, the loss, and back to front again for the gradients

var<workgroup> b_mean: array<vec2<f32>, 128>;
var<workgroup> b_conic: array<vec4<f32>, 128>;
var<workgroup> b_color: array<vec4<f32>, 128>;
var<workgroup> b_id: array<u32, 128>;
var<workgroup> b_grad: array<atomic<u32>, 1152>;
var<workgroup> x_grad: array<atomic<u32>, 16>;
var<workgroup> w_start: u32;
var<workgroup> w_end: u32;

fn shared_add(i: u32, v: f32) {
    if v == 0.0 || !finite(v) {
        return;
    }
    var old = atomicLoad(&b_grad[i]);
    loop {
        let r = atomicCompareExchangeWeak(&b_grad[i], old, bitcast<u32>(bitcast<f32>(old) + v));
        if r.exchanged {
            break;
        }
        old = r.old_value;
    }
}

fn x_add(i: u32, v: f32) {
    if v == 0.0 || !finite(v) {
        return;
    }
    var old = atomicLoad(&x_grad[i]);
    loop {
        let r = atomicCompareExchangeWeak(&x_grad[i], old, bitcast<u32>(bitcast<f32>(old) + v));
        if r.exchanged {
            break;
        }
        old = r.old_value;
    }
}

fn load_batch(slot: u32, entry: u32) {
    let id = vals[entry];
    let base = id * PSTRIDE;
    b_id[slot] = id;
    b_mean[slot] = vec2<f32>(proj[base], proj[base + 1u]);
    b_conic[slot] = vec4<f32>(proj[base + 2u], proj[base + 3u], proj[base + 4u], proj[base + 5u]);
    b_color[slot] = vec4<f32>(proj[base + 6u], proj[base + 7u], proj[base + 8u], 0.0);
}

struct Hit {
    alpha: f32,
    gauss: f32,
    d: vec2<f32>,
};

fn hit(slot: u32, p: vec2<f32>) -> Hit {
    var h: Hit;
    h.alpha = 0.0;
    let d = p - b_mean[slot];
    let c = b_conic[slot];
    let power = -0.5 * (c.x * d.x * d.x + c.z * d.y * d.y) - c.y * d.x * d.y;
    if power > 0.0 {
        return h;
    }
    h.gauss = exp(power);
    h.d = d;
    let a = min(c.w * h.gauss, 0.99);
    if a >= 1.0 / 255.0 {
        h.alpha = a;
    }
    return h;
}

fn sky_texel(px: f32, py: f32) -> u32 {
    // the view ray in the world: Rᵀ K⁻¹ (px, py, 1)
    let ray_c = vec3<f32>((px - u.intr.z) / u.intr.x, (py - u.intr.w) / u.intr.y, 1.0);
    let w = cam_rot();
    let d = normalize(transpose(w) * ray_c);
    let lon = atan2(d.x, d.z);
    let lat = asin(clamp(-d.y, -1.0, 1.0));
    let sw = u.lay1.w;
    let sh = u.lay4.z;
    let x = min(u32((lon / 6.2831853 + 0.5) * f32(sw)), sw - 1u);
    let y = min(u32((0.5 - lat / 3.1415927) * f32(sh)), sh - 1u);
    return y * sw + x;
}

@compute @workgroup_size(16, 16)
fn raster(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_id) lid3: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let tile = wid.x + wid.y * nwg.x;
    if tile >= u.lay0.w {
        return;
    }
    let tx = tile % u.img.z;
    let ty = tile / u.img.z;
    let pxi = tx * TILE + lid3.x;
    let pyi = ty * TILE + lid3.y;
    let inside = pxi < u.img.x && pyi < u.img.y;
    let p = vec2<f32>(f32(pxi) + 0.5, f32(pyi) + 0.5);
    if lid == 0u {
        let s0 = aux[u.lay1.y + 2u * tile];
        w_start = s0;
        w_end = max(s0, min(aux[u.lay1.y + 2u * tile + 1u], sorted_count()));
    }
    if lid < 16u {
        atomicStore(&x_grad[lid], 0u);
    }
    // the tile's range, the same for every thread (barriers below depend on it)
    let start = workgroupUniformLoad(&w_start);
    let end = workgroupUniformLoad(&w_end);
    // forward
    var t = 1.0;
    var col = vec3<f32>(0.0);
    var used = 0u;
    var done = !inside;
    for (var b0 = start; b0 < end; b0 = b0 + BATCH) {
        workgroupBarrier();
        if lid < BATCH && b0 + lid < end {
            load_batch(lid, b0 + lid);
        }
        workgroupBarrier();
        let cnt = min(BATCH, end - b0);
        for (var j = 0u; j < cnt; j = j + 1u) {
            if done {
                break;
            }
            let h = hit(j, p);
            if h.alpha <= 0.0 {
                continue;
            }
            let next = t * (1.0 - h.alpha);
            if next < T_MIN {
                done = true;
                break;
            }
            col = col + b_color[j].xyz * h.alpha * t;
            t = next;
            used = b0 + j - start + 1u;
        }
    }
    // background, exposure, vignetting and the loss
    var bg = vec3<f32>(extras[u.lay3.z], extras[u.lay3.z + 1u], extras[u.lay3.z + 2u]);
    var texel = 0u;
    let flags = u.misc.y;
    if (flags & SKY_MAP) != 0u {
        texel = sky_texel(p.x, p.y);
        let sb = u.lay4.x + texel * 3u;
        bg = vec3<f32>(extras[sb], extras[sb + 1u], extras[sb + 2u]);
    }
    let c_fin = col + t * bg;
    var gain = vec3<f32>(1.0);
    var bias = vec3<f32>(0.0);
    let eb = u.lay4.y + u.misc.z * 6u;
    if (flags & EXPOSURE) != 0u {
        gain = vec3<f32>(1.0) + vec3<f32>(extras[eb], extras[eb + 1u], extras[eb + 2u]);
        bias = vec3<f32>(extras[eb + 3u], extras[eb + 4u], extras[eb + 5u]);
    }
    var vig = 1.0;
    var r2 = 0.0;
    if (flags & VIGNETTE) != 0u {
        let dc = (p - u.intr.zw);
        r2 = dot(dc, dc) / max(dot(u.intr.zw, u.intr.zw), 1.0);
        vig = 1.0 + extras[u.lay3.w] * r2 + extras[u.lay3.w + 1u] * r2 * r2;
    }
    let exposed = gain * c_fin + bias;
    let out = vig * exposed;
    var dl = vec3<f32>(0.0);
    var dout = vec3<f32>(0.0);
    if inside {
        let want = unpack4x8unorm(aux[u.lay1.z + pyi * u.img.x + pxi]);
        let diff = out - want.xyz;
        let weight = want.w;
        dout = weight * sign(diff) * u.misc2.y;
        dl = dout * vig * gain;
        // the loss (slot 0), then extras' gradients
        x_add(0u, weight * (abs(diff.x) + abs(diff.y) + abs(diff.z)) * u.misc2.y);
        if (flags & EXPOSURE) != 0u {
            x_add(1u, dout.x * vig * c_fin.x);
            x_add(2u, dout.y * vig * c_fin.y);
            x_add(3u, dout.z * vig * c_fin.z);
            x_add(4u, dout.x * vig);
            x_add(5u, dout.y * vig);
            x_add(6u, dout.z * vig);
        }
        if (flags & VIGNETTE) != 0u {
            let e = dot(dout, exposed);
            x_add(7u, e * r2);
            x_add(8u, e * r2 * r2);
        }
        if (flags & SKY_MAP) != 0u {
            let sb = u.lay3.x + u.lay4.x + texel * 3u;
            global_add(sb, t * dl.x);
            global_add(sb + 1u, t * dl.y);
            global_add(sb + 2u, t * dl.z);
        } else if (flags & LEARN_BG) != 0u {
            x_add(9u, t * dl.x);
            x_add(10u, t * dl.y);
            x_add(11u, t * dl.z);
        }
    }
    // backward, batch by batch from the back
    let t_final = t;
    let bg_dot = dot(bg, dl);
    var tb = t_final;
    var accum = vec3<f32>(0.0);
    var last_alpha = 0.0;
    var last_color = vec3<f32>(0.0);
    let batches = (end - start + BATCH - 1u) / BATCH;
    for (var bi = batches; bi > 0u; bi = bi - 1u) {
        let b0 = start + (bi - 1u) * BATCH;
        workgroupBarrier();
        if lid < BATCH && b0 + lid < end {
            load_batch(lid, b0 + lid);
        }
        for (var k = lid; k < BATCH * GSTRIDE; k = k + 256u) {
            atomicStore(&b_grad[k], 0u);
        }
        workgroupBarrier();
        let cnt = min(BATCH, end - b0);
        if inside {
            for (var jj = cnt; jj > 0u; jj = jj - 1u) {
                let j = jj - 1u;
                if b0 + j - start >= used {
                    continue;
                }
                let h = hit(j, p);
                if h.alpha <= 0.0 {
                    continue;
                }
                let a = h.alpha;
                tb = tb / (1.0 - a);
                let c = b_color[j].xyz;
                let g = j * GSTRIDE;
                shared_add(g + 6u, a * tb * dl.x);
                shared_add(g + 7u, a * tb * dl.y);
                shared_add(g + 8u, a * tb * dl.z);
                accum = last_alpha * last_color + (1.0 - last_alpha) * accum;
                var dalpha = dot((c - accum) * tb, dl);
                dalpha = dalpha - t_final / (1.0 - a) * bg_dot;
                last_alpha = a;
                last_color = c;
                let op = b_conic[j].w;
                if op * h.gauss >= 0.99 {
                    continue;
                }
                shared_add(g + 5u, h.gauss * dalpha);
                let dp = a * dalpha;
                let cn = b_conic[j];
                shared_add(g, dp * (cn.x * h.d.x + cn.y * h.d.y));
                shared_add(g + 1u, dp * (cn.z * h.d.y + cn.y * h.d.x));
                shared_add(g + 2u, -0.5 * h.d.x * h.d.x * dp);
                shared_add(g + 3u, -h.d.x * h.d.y * dp);
                shared_add(g + 4u, -0.5 * h.d.y * h.d.y * dp);
            }
        }
        workgroupBarrier();
        if lid < cnt {
            let id = b_id[lid];
            for (var q = 0u; q < GSTRIDE; q = q + 1u) {
                global_add(u.lay3.y + id * GSTRIDE + q, bitcast<f32>(atomicLoad(&b_grad[lid * GSTRIDE + q])));
            }
        }
    }
    workgroupBarrier();
    if lid < 12u {
        // slot 0 is the loss (grads[0]); slots 1..11 go to the extras' gradients
        let v = bitcast<f32>(atomicLoad(&x_grad[lid]));
        if lid == 0u {
            global_add(0u, v);
        } else if lid <= 6u {
            global_add(u.lay3.x + u.lay4.y + u.misc.z * 6u + lid - 1u, v);
        } else if lid <= 8u {
            global_add(u.lay3.x + u.lay3.w + lid - 7u, v);
        } else {
            global_add(u.lay3.x + u.lay3.z + lid - 9u, v);
        }
    }
}

// --- 6. per splat: chain the screen gradients back to the parameters, then one Adam step

fn lr_of(k: u32) -> f32 {
    return u.lr[k / 4u][k % 4u];
}

fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn unit(v: u32) -> f32 {
    return f32(hash(v) >> 8u) / 16777216.0;
}

@compute @workgroup_size(256)
fn optimize(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = flat_id(wid, nwg, lid, 256u);
    if i >= u.misc.x {
        return;
    }
    var g: array<f32, 14>;
    for (var k = 0u; k < STRIDE; k = k + 1u) {
        g[k] = 0.0;
    }
    let gb = u.lay3.y + i * GSTRIDE;
    let gm = vec2<f32>(bitcast<f32>(atomicLoad(&grads[gb])), bitcast<f32>(atomicLoad(&grads[gb + 1u])));
    let gc = vec3<f32>(bitcast<f32>(atomicLoad(&grads[gb + 2u])), bitcast<f32>(atomicLoad(&grads[gb + 3u])), bitcast<f32>(atomicLoad(&grads[gb + 4u])));
    let gop = bitcast<f32>(atomicLoad(&grads[gb + 5u]));
    let gcol = vec3<f32>(bitcast<f32>(atomicLoad(&grads[gb + 6u])), bitcast<f32>(atomicLoad(&grads[gb + 7u])), bitcast<f32>(atomicLoad(&grads[gb + 8u])));
    let f = project_one(i);
    if f.ok && rect_count(f.rect) > 0u {
        let z = f.pc.z;
        let fx = u.intr.x;
        let fy = u.intr.y;
        g[10] = gcol.x;
        g[11] = gcol.y;
        g[12] = gcol.z;
        let op = sigmoid(param(i, 13u));
        g[13] = gop * op * (1.0 - op);
        // conic → 2D covariance (matrices as [[a, b], [b, c]])
        let kk = mat2x2<f32>(vec2<f32>(f.conic.x, f.conic.y), vec2<f32>(f.conic.y, f.conic.z));
        let gk = mat2x2<f32>(vec2<f32>(gc.x, 0.5 * gc.y), vec2<f32>(0.5 * gc.y, gc.z));
        // WGSL has no unary minus on matrices
        let g2 = (kk * gk * kk) * -1.0;
        let w = cam_rot();
        let j0 = vec3<f32>(fx / z, 0.0, -fx * f.pc.x / (z * z));
        let j1 = vec3<f32>(0.0, fy / z, -fy * f.pc.y / (z * z));
        let t0 = j0 * w;
        let t1 = j1 * w;
        // dL/dΣ = Tᵀ G T, as a sum of outer products
        let gsig = g2[0][0] * outer(t0, t0) + g2[0][1] * outer(t0, t1) + g2[1][0] * outer(t1, t0) + g2[1][1] * outer(t1, t1);
        // dL/dT = 2 G T Σ (rows)
        let ts0 = f.sigma * t0;
        let ts1 = f.sigma * t1;
        let gt0 = 2.0 * (g2[0][0] * ts0 + g2[1][0] * ts1);
        let gt1 = 2.0 * (g2[0][1] * ts0 + g2[1][1] * ts1);
        // dL/dJ = dL/dT Wᵀ
        let gj0 = w * gt0;
        let gj1 = w * gt1;
        var gpc = vec3<f32>(0.0);
        gpc.x = gpc.x + gm.x * fx / z;
        gpc.y = gpc.y + gm.y * fy / z;
        gpc.z = gpc.z - gm.x * fx * f.pc.x / (z * z) - gm.y * fy * f.pc.y / (z * z);
        gpc.z = gpc.z + gj0.x * (-fx / (z * z));
        gpc.x = gpc.x + gj0.z * (-fx / (z * z));
        gpc.z = gpc.z + gj0.z * (2.0 * fx * f.pc.x / (z * z * z));
        gpc.z = gpc.z + gj1.y * (-fy / (z * z));
        gpc.y = gpc.y + gj1.z * (-fy / (z * z));
        gpc.z = gpc.z + gj1.z * (2.0 * fy * f.pc.y / (z * z * z));
        let gpos = transpose(w) * gpc;
        g[0] = gpos.x;
        g[1] = gpos.y;
        g[2] = gpos.z;
        // Σ = M Mᵀ, M = R S
        let m = f.r * mat3x3<f32>(vec3<f32>(f.s.x, 0.0, 0.0), vec3<f32>(0.0, f.s.y, 0.0), vec3<f32>(0.0, 0.0, f.s.z));
        let gmm = 2.0 * (gsig * m);
        for (var c = 0u; c < 3u; c = c + 1u) {
            let raw = param(i, 3u + c);
            if raw >= -30.0 && raw <= 10.0 {
                g[3u + c] = dot(f.r[c], gmm[c]) * f.s[c];
            }
        }
        // gr[row][col] = gmm[row][col] * s[col]; WGSL matrices are indexed [col][row]
        let gr = mat3x3<f32>(gmm[0] * f.s.x, gmm[1] * f.s.y, gmm[2] * f.s.z);
        let qw = f.q.x;
        let qx = f.q.y;
        let qy = f.q.z;
        let qz = f.q.w;
        // G(r, c) = gr[c][r]
        let g00 = gr[0][0];
        let g01 = gr[1][0];
        let g02 = gr[2][0];
        let g10 = gr[0][1];
        let g11 = gr[1][1];
        let g12 = gr[2][1];
        let g20 = gr[0][2];
        let g21 = gr[1][2];
        let g22 = gr[2][2];
        let gq = vec4<f32>(
            2.0 * (-qz * g01 + qy * g02 + qz * g10 - qx * g12 - qy * g20 + qx * g21),
            2.0 * (qy * g01 + qz * g02 + qy * g10 - 2.0 * qx * g11 - qw * g12 + qz * g20 + qw * g21 - 2.0 * qx * g22),
            2.0 * (-2.0 * qy * g00 + qx * g01 + qw * g02 + qx * g10 + qz * g12 - qw * g20 + qz * g21 - 2.0 * qy * g22),
            2.0 * (-2.0 * qz * g00 - qw * g01 + qx * g02 + qw * g10 - 2.0 * qz * g11 + qy * g12 + qx * g20 + qy * g21),
        );
        let graw = (gq - f.q * dot(f.q, gq)) / f.qn;
        g[6] = graw.x;
        g[7] = graw.y;
        g[8] = graw.z;
        g[9] = graw.w;
        // densification statistics: the screen-space gradient, in normalised device units
        let sb = u.lay2.y + i * 2u;
        state[sb] = state[sb] + length(gm) * u.misc2.z;
        state[sb + 1u] = state[sb + 1u] + 1.0;
    }
    // Adam
    let b1 = u.adam.x;
    let b2 = u.adam.y;
    let eps = u.adam.z;
    for (var k = 0u; k < STRIDE; k = k + 1u) {
        var gk = g[k];
        if !finite(gk) {
            gk = 0.0;
        }
        let at = i * STRIDE + k;
        let m = b1 * state[at] + (1.0 - b1) * gk;
        let v = b2 * state[u.lay2.x + at] + (1.0 - b2) * gk * gk;
        state[at] = m;
        state[u.lay2.x + at] = v;
        let mh = m / max(u.adam.w, 1e-12);
        let vh = v / max(u.adam2.x, 1e-12);
        params[at] = params[at] - lr_of(k) * mh / (sqrt(vh) + eps);
    }
    if (u.misc.y & NOISE) != 0u {
        // exploration noise for nearly transparent splats (the MCMC strategy)
        let op = sigmoid(param(i, 13u));
        let amount = u.misc2.w / (1.0 + exp(100.0 * (op - 0.005)));
        let s = exp(clamp(vec3<f32>(param(i, 3u), param(i, 4u), param(i, 5u)), vec3<f32>(-30.0), vec3<f32>(10.0)));
        let seed = hash(i ^ hash(u.misc.w));
        for (var c = 0u; c < 3u; c = c + 1u) {
            // a rough Gaussian from two uniforms
            let n = (unit(seed + c * 2u) + unit(seed + c * 2u + 1u) - 1.0) * 2.45;
            params[i * STRIDE + c] = params[i * STRIDE + c] + n * s[c] * amount;
        }
    }
}

// --- 7. Adam on the extra parameters (background, vignetting, sky, exposure)

@compute @workgroup_size(256)
fn optimize_extras(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let k = flat_id(wid, nwg, lid, 256u);
    if k >= u.lay0.z {
        return;
    }
    let gi = u.lay3.x + k;
    var g = bitcast<f32>(atomicLoad(&grads[gi]));
    atomicStore(&grads[gi], 0u);
    if !finite(g) {
        g = 0.0;
    }
    var lr = 0.0;
    if k >= u.lay3.z && k < u.lay3.z + 3u {
        lr = u.lrx.x;
    } else if k >= u.lay3.w && k < u.lay3.w + 2u {
        lr = u.lrx.y;
    } else if k >= u.lay4.x && k < u.lay4.y {
        lr = u.lrx.z;
    } else if k >= u.lay4.y {
        lr = u.lrx.w;
    }
    let b1 = u.adam.x;
    let b2 = u.adam.y;
    let m = b1 * extras[u.lay2.z + k] + (1.0 - b1) * g;
    let v = b2 * extras[u.lay2.w + k] + (1.0 - b2) * g * g;
    extras[u.lay2.z + k] = m;
    extras[u.lay2.w + k] = v;
    extras[k] = extras[k] - lr * (m / max(u.adam.w, 1e-12)) / (sqrt(v / max(u.adam2.x, 1e-12)) + u.adam.z);
}
