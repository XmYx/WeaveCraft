//! The trainable splat model, the camera of a training image, and the maths both the CPU
//! reference and the GPU trainer follow: projection, tile binning, front-to-back compositing and
//! their gradients (as in the 3D Gaussian Splatting paper, Kerbl et al. 2023, written from the
//! published equations).

/// Floats per splat in the parameter array: position (3), log scale (3), rotation quaternion
/// (w, x, y, z; 4), colour (3), opacity logit (1).
pub const STRIDE: usize = 14;
pub const P_POS: usize = 0;
pub const P_SCALE: usize = 3;
pub const P_ROT: usize = 6;
pub const P_COLOR: usize = 10;
pub const P_OPACITY: usize = 13;
/// Pixels per tile side.
pub const TILE: u32 = 16;
/// Added to the projected covariance (pixels²), as in the renderer.
pub const LOW_PASS: f32 = 0.3;
/// Nearest depth a splat may have to be drawn.
pub const NEAR: f32 = 0.01;
/// Compositing stops once less than this much light passes.
pub const T_MIN: f32 = 1e-4;

/// A pinhole camera in the computer-vision convention: a world point `p` is at `rot · p + t` in
/// the camera, x right, y down, z forward; pixels are `(fx·x/z + cx, fy·y/z + cy)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrainCamera {
    pub rot: [[f32; 3]; 3],
    pub t: [f32; 3],
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
    pub width: u32,
    pub height: u32,
}

impl TrainCamera {
    pub fn to_camera(&self, p: [f32; 3]) -> [f32; 3] {
        let r = &self.rot;
        std::array::from_fn(|i| r[i][0] * p[0] + r[i][1] * p[1] + r[i][2] * p[2] + self.t[i])
    }

    /// The camera's centre in the world.
    pub fn center(&self) -> [f32; 3] {
        let r = &self.rot;
        std::array::from_fn(|i| -(r[0][i] * self.t[0] + r[1][i] * self.t[1] + r[2][i] * self.t[2]))
    }

    pub fn tiles(&self) -> (u32, u32) {
        (self.width.div_ceil(TILE), self.height.div_ceil(TILE))
    }

    /// A camera at `eye` looking at `target` (world up is -y in this convention's images, so
    /// `up` is the world direction that appears at the top).
    pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3], width: u32, height: u32, fov_deg: f32) -> TrainCamera {
        let f = normalize(sub(target, eye));
        let r = normalize(cross(f, up));
        let d = cross(f, r);
        let rot = [r, d, f];
        let t = std::array::from_fn(|i| -(rot[i][0] * eye[0] + rot[i][1] * eye[1] + rot[i][2] * eye[2]));
        let fy = height as f32 * 0.5 / (fov_deg.clamp(1.0, 170.0).to_radians() * 0.5).tan();
        TrainCamera { rot, t, fx: fy, fy, cx: width as f32 * 0.5, cy: height as f32 * 0.5, width, height }
    }
}

pub fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn normalize(a: [f32; 3]) -> [f32; 3] {
    let n = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if n.is_finite() && n > 1e-20 { a.map(|v| v / n) } else { [0.0, 0.0, 1.0] }
}

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

pub fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-4, 1.0 - 1e-4);
    (p / (1.0 - p)).ln()
}

/// One splat on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Proj {
    pub mean: [f32; 2],
    /// Inverse 2D covariance (a, b, c) of [[a, b], [b, c]].
    pub conic: [f32; 3],
    pub radius: f32,
    pub depth: f32,
    pub opacity: f32,
    pub color: [f32; 3],
    /// Tile rectangle (x0, y0, x1, y1), inclusive; empty when x0 > x1.
    pub tiles: [u32; 4],
}

impl Proj {
    pub fn tile_count(&self) -> u32 {
        if self.tiles[0] > self.tiles[2] || self.tiles[1] > self.tiles[3] {
            0
        } else {
            (self.tiles[2] - self.tiles[0] + 1) * (self.tiles[3] - self.tiles[1] + 1)
        }
    }
}

/// Everything the backward pass needs from the forward projection of one splat.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjCache {
    pub pc: [f32; 3],
    pub q: [f32; 4],
    pub qn: f32,
    pub s: [f32; 3],
    pub r: [[f32; 3]; 3],
    pub sigma: [[f32; 3]; 3],
}

fn finite(v: f32) -> bool {
    v.is_finite()
}

/// The rotation matrix of a unit quaternion (w, x, y, z).
pub fn quat_mat(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [w, x, y, z] = q;
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// Projects splat `p` (its 14 parameters) through `cam`; `None` when it is behind the camera,
/// degenerate or off screen.
pub fn project(p: &[f32], cam: &TrainCamera) -> Option<(Proj, ProjCache)> {
    let g = |k: usize| p.get(k).copied().unwrap_or(0.0);
    let pos = [g(P_POS), g(P_POS + 1), g(P_POS + 2)];
    let pc = cam.to_camera(pos);
    let z = pc[2];
    if !(finite(z) && z > NEAR) {
        return None;
    }
    let raw = [g(P_ROT), g(P_ROT + 1), g(P_ROT + 2), g(P_ROT + 3)];
    let qn = (raw.iter().map(|v| v * v).sum::<f32>()).sqrt();
    if !(finite(qn) && qn > 1e-12) {
        return None;
    }
    let q = raw.map(|v| v / qn);
    let s = [g(P_SCALE).clamp(-30.0, 10.0).exp(), g(P_SCALE + 1).clamp(-30.0, 10.0).exp(), g(P_SCALE + 2).clamp(-30.0, 10.0).exp()];
    let r = quat_mat(q);
    // Σ = R S Sᵀ Rᵀ
    let m: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| r[i][j] * s[j]));
    let sigma: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| m[i][k] * m[j][k]).sum()));
    // T = J W
    let (fx, fy) = (cam.fx, cam.fy);
    let j = [[fx / z, 0.0, -fx * pc[0] / (z * z)], [0.0, fy / z, -fy * pc[1] / (z * z)]];
    let w = &cam.rot;
    let t: [[f32; 3]; 2] = std::array::from_fn(|a| std::array::from_fn(|c| (0..3).map(|k| j[a][k] * w[k][c]).sum()));
    let ts: [[f32; 3]; 2] = std::array::from_fn(|a| std::array::from_fn(|c| (0..3).map(|k| t[a][k] * sigma[k][c]).sum()));
    let c2 = |a: usize, b: usize| (0..3).map(|k| ts[a][k] * t[b][k]).sum::<f32>();
    let cov = [c2(0, 0) + LOW_PASS, c2(0, 1), c2(1, 1) + LOW_PASS];
    let det = cov[0] * cov[2] - cov[1] * cov[1];
    if !(finite(det) && det > 1e-12) {
        return None;
    }
    let conic = [cov[2] / det, -cov[1] / det, cov[0] / det];
    let mid = 0.5 * (cov[0] + cov[2]);
    let lambda = mid + (mid * mid - det).max(0.0).sqrt();
    let radius = (3.0 * lambda.sqrt()).ceil();
    let mean = [fx * pc[0] / z + cam.cx, fy * pc[1] / z + cam.cy];
    if !(finite(radius) && finite(mean[0]) && finite(mean[1])) {
        return None;
    }
    let (tx, ty) = cam.tiles();
    let ts_ = TILE as f32;
    let x0 = ((mean[0] - radius) / ts_).floor();
    let x1 = ((mean[0] + radius) / ts_).floor();
    let y0 = ((mean[1] - radius) / ts_).floor();
    let y1 = ((mean[1] + radius) / ts_).floor();
    if x1 < 0.0 || y1 < 0.0 || x0 >= tx as f32 || y0 >= ty as f32 {
        return None;
    }
    let tiles = [x0.max(0.0) as u32, y0.max(0.0) as u32, (x1 as u32).min(tx - 1), (y1 as u32).min(ty - 1)];
    let color = [g(P_COLOR), g(P_COLOR + 1), g(P_COLOR + 2)];
    let proj = Proj { mean, conic, radius, depth: z, opacity: sigmoid(g(P_OPACITY)), color, tiles };
    Some((proj, ProjCache { pc, q, qn, s, r, sigma }))
}

/// The 16-bit depth key: log depth between `NEAR` and `far`, so near splats get the precision.
pub fn depth_key(z: f32, far: f32) -> u32 {
    let far = far.max(NEAR * 2.0);
    let t = ((z / NEAR).ln() / (far / NEAR).ln()).clamp(0.0, 1.0);
    ((t * 65535.0) as u32).min(65535)
}

/// The alpha splat `p` adds at pixel centre `(px, py)` and the Gaussian's value, or `None` when
/// it adds nothing (exactly the rule the GPU follows).
pub fn alpha_at(p: &Proj, px: f32, py: f32) -> Option<(f32, f32, [f32; 2])> {
    let d = [px - p.mean[0], py - p.mean[1]];
    let power = -0.5 * (p.conic[0] * d[0] * d[0] + p.conic[2] * d[1] * d[1]) - p.conic[1] * d[0] * d[1];
    if power > 0.0 {
        return None;
    }
    let gauss = power.exp();
    let alpha = (p.opacity * gauss).min(0.99);
    if alpha < 1.0 / 255.0 {
        return None;
    }
    Some((alpha, gauss, d))
}

/// Gradients of one splat's projected values.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProjGrad {
    pub mean: [f32; 2],
    pub conic: [f32; 3],
    pub opacity: f32,
    pub color: [f32; 3],
}

/// Chains a splat's projected-value gradients back to its 14 parameters, adding into `out`.
pub fn project_backward(p: &[f32], cam: &TrainCamera, proj: &Proj, cache: &ProjCache, g: &ProjGrad, out: &mut [f32]) {
    let ProjCache { pc, q, qn, s, r, sigma } = *cache;
    let z = pc[2];
    let (fx, fy) = (cam.fx, cam.fy);
    let mut add = |k: usize, v: f32| {
        if let Some(o) = out.get_mut(k)
            && v.is_finite()
        {
            *o += v;
        }
    };
    // colour and opacity
    for (c, gc) in g.color.iter().enumerate() {
        add(P_COLOR + c, *gc);
    }
    let op = proj.opacity;
    add(P_OPACITY, g.opacity * op * (1.0 - op));
    // conic = inverse of the 2D covariance [[A, B], [B, C]]
    let k = [[g.conic[0], 0.5 * g.conic[1]], [0.5 * g.conic[1], g.conic[2]]];
    let kk = [[proj.conic[0], proj.conic[1]], [proj.conic[1], proj.conic[2]]];
    let gs: [[f32; 2]; 2] =
        std::array::from_fn(|a| std::array::from_fn(|b| -(0..2).map(|i| (0..2).map(|j| kk[a][i] * k[i][j] * kk[j][b]).sum::<f32>()).sum::<f32>()));
    // gradient of the symmetric 2x2 covariance, as a symmetric matrix
    let g2 = gs;
    // T = J W
    let j = [[fx / z, 0.0, -fx * pc[0] / (z * z)], [0.0, fy / z, -fy * pc[1] / (z * z)]];
    let w = &cam.rot;
    let t: [[f32; 3]; 2] = std::array::from_fn(|a| std::array::from_fn(|c| (0..3).map(|m| j[a][m] * w[m][c]).sum()));
    // dL/dΣ = Tᵀ G T
    let gsig: [[f32; 3]; 3] =
        std::array::from_fn(|a| std::array::from_fn(|b| (0..2).map(|i| (0..2).map(|jj| t[i][a] * g2[i][jj] * t[jj][b]).sum::<f32>()).sum()));
    // dL/dT = 2 G T Σ
    let gt: [[f32; 3]; 2] =
        std::array::from_fn(|a| std::array::from_fn(|c| 2.0 * (0..2).map(|i| g2[a][i] * (0..3).map(|m| t[i][m] * sigma[m][c]).sum::<f32>()).sum::<f32>()));
    // dL/dJ = dL/dT Wᵀ
    let gj: [[f32; 3]; 2] = std::array::from_fn(|a| std::array::from_fn(|m| (0..3).map(|c| gt[a][c] * w[m][c]).sum()));
    // camera-space position: from J and from the 2D mean
    let mut gpc = [0.0f32; 3];
    gpc[0] += g.mean[0] * fx / z;
    gpc[1] += g.mean[1] * fy / z;
    gpc[2] += -g.mean[0] * fx * pc[0] / (z * z) - g.mean[1] * fy * pc[1] / (z * z);
    gpc[2] += gj[0][0] * (-fx / (z * z));
    gpc[0] += gj[0][2] * (-fx / (z * z));
    gpc[2] += gj[0][2] * (2.0 * fx * pc[0] / (z * z * z));
    gpc[2] += gj[1][1] * (-fy / (z * z));
    gpc[1] += gj[1][2] * (-fy / (z * z));
    gpc[2] += gj[1][2] * (2.0 * fy * pc[1] / (z * z * z));
    // world position: p_c = W p + t
    for c in 0..3 {
        add(P_POS + c, w.iter().zip(gpc).map(|(row, g)| row[c] * g).sum());
    }
    // Σ = M Mᵀ, M = R S
    let m: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|jj| r[i][jj] * s[jj]));
    let gm: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|jj| 2.0 * (0..3).map(|k2| gsig[i][k2] * m[k2][jj]).sum::<f32>()));
    for i in 0..3 {
        let gs_i: f32 = (0..3).map(|k2| r[k2][i] * gm[k2][i]).sum();
        let raw = p.get(P_SCALE + i).copied().unwrap_or(0.0);
        // the clamp in `project` stops the gradient
        if (-30.0..=10.0).contains(&raw) {
            add(P_SCALE + i, gs_i * s[i]);
        }
    }
    let gr: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|jj| gm[i][jj] * s[jj]));
    let [qw, qx, qy, qz] = q;
    let gq = [
        2.0 * (-qz * gr[0][1] + qy * gr[0][2] + qz * gr[1][0] - qx * gr[1][2] - qy * gr[2][0] + qx * gr[2][1]),
        2.0 * (qy * gr[0][1] + qz * gr[0][2] + qy * gr[1][0] - 2.0 * qx * gr[1][1] - qw * gr[1][2] + qz * gr[2][0] + qw * gr[2][1] - 2.0 * qx * gr[2][2]),
        2.0 * (-2.0 * qy * gr[0][0] + qx * gr[0][1] + qw * gr[0][2] + qx * gr[1][0] + qz * gr[1][2] - qw * gr[2][0] + qz * gr[2][1] - 2.0 * qy * gr[2][2]),
        2.0 * (-2.0 * qz * gr[0][0] - qw * gr[0][1] + qx * gr[0][2] + qw * gr[1][0] - 2.0 * qz * gr[1][1] + qy * gr[1][2] + qx * gr[2][0] + qy * gr[2][1]),
    ];
    // through the normalisation q = raw / |raw|
    let dot: f32 = (0..4).map(|i| q[i] * gq[i]).sum();
    for i in 0..4 {
        add(P_ROT + i, (gq[i] - q[i] * dot) / qn);
    }
}
