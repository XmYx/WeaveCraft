//! Multi-view geometry: homographies, essential matrices, triangulation, resection (PnP) and
//! similarity alignment, with deterministic RANSAC (Hartley and Zisserman, *Multiple View
//! Geometry*, 2nd ed.; Umeyama 1991).
//!
//! Points called *normalised* are ideal (undistorted) image coordinates `(x/z, y/z)` from
//! [`crate::camera::Intrinsics::normalize`].

use nalgebra::{DMatrix, DVector, Matrix3, Matrix3x4, SymmetricEigen, Vector2, Vector3};

use crate::camera::{Pose, rotation};

/// A small deterministic random-number generator (SplitMix64), so solves repeat exactly.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next_u64() % n as u64) as usize }
    }

    /// `k` distinct indices in `0..n` (fewer when `n < k`).
    pub fn sample(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::with_capacity(k);
        let mut guard = 0;
        while out.len() < k.min(n) && guard < 64 * k + 64 {
            guard += 1;
            let i = self.below(n);
            if !out.contains(&i) {
                out.push(i);
            }
        }
        out
    }
}

/// The unit vector minimising `|A x|`, from the normal matrix `AᵀA` (smallest eigenvector).
pub fn null_vector(ata: DMatrix<f64>) -> Option<DVector<f64>> {
    if ata.nrows() == 0 || ata.nrows() != ata.ncols() || !ata.iter().all(|v| v.is_finite()) {
        return None;
    }
    let eig = SymmetricEigen::new(ata);
    let (mut best, mut bi) = (f64::INFINITY, 0usize);
    for (i, v) in eig.eigenvalues.iter().enumerate() {
        if *v < best {
            best = *v;
            bi = i;
        }
    }
    let v = eig.eigenvectors.column(bi).into_owned();
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Accumulates rows of a homogeneous linear system into `AᵀA`.
struct Normal(DMatrix<f64>);

impl Normal {
    fn new(n: usize) -> Normal {
        Normal(DMatrix::zeros(n, n))
    }

    fn row(&mut self, r: &[f64]) {
        let n = self.0.nrows();
        for i in 0..n.min(r.len()) {
            if r[i] == 0.0 {
                continue;
            }
            for j in 0..n.min(r.len()) {
                self.0[(i, j)] += r[i] * r[j];
            }
        }
    }
}

/// Hartley normalisation: a similarity moving the points' centroid to the origin and their mean
/// distance to √2.
fn conditioner(p: &[(f64, f64)]) -> Matrix3<f64> {
    let n = p.len().max(1) as f64;
    let (mx, my) = p.iter().fold((0.0, 0.0), |a, q| (a.0 + q.0 / n, a.1 + q.1 / n));
    let d = p.iter().map(|q| ((q.0 - mx).powi(2) + (q.1 - my).powi(2)).sqrt()).sum::<f64>() / n;
    let s = if d > 1e-12 { std::f64::consts::SQRT_2 / d } else { 1.0 };
    Matrix3::new(s, 0.0, -s * mx, 0.0, s, -s * my, 0.0, 0.0, 1.0)
}

fn apply3(m: &Matrix3<f64>, p: (f64, f64)) -> Option<(f64, f64)> {
    let v = m * Vector3::new(p.0, p.1, 1.0);
    if v.z.abs() < 1e-12 {
        return None;
    }
    let r = (v.x / v.z, v.y / v.z);
    (r.0.is_finite() && r.1.is_finite()).then_some(r)
}

/// `h` applied to a point, or `None` at infinity.
pub fn apply_h(h: &Matrix3<f64>, x: f64, y: f64) -> Option<(f64, f64)> {
    apply3(h, (x, y))
}

/// The homography taking `src` to `dst` (at least four pairs), by normalised DLT.
pub fn homography_dlt(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<Matrix3<f64>> {
    let n = src.len().min(dst.len());
    if n < 4 {
        return None;
    }
    let (ts, td) = (conditioner(&src[..n]), conditioner(&dst[..n]));
    let mut a = Normal::new(9);
    for k in 0..n {
        let (x, y) = apply3(&ts, src[k])?;
        let (u, v) = apply3(&td, dst[k])?;
        a.row(&[-x, -y, -1.0, 0.0, 0.0, 0.0, u * x, u * y, u]);
        a.row(&[0.0, 0.0, 0.0, -x, -y, -1.0, v * x, v * y, v]);
    }
    let h = null_vector(a.0)?;
    let hn = Matrix3::new(h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8]);
    let inv = td.try_inverse()?;
    let m = inv * hn * ts;
    let s = m[(2, 2)];
    let m = if s.abs() > 1e-12 { m / s } else { m / m.norm().max(1e-12) };
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// A homography fitted robustly: RANSAC over four-point samples, then a refit on the inliers
/// (those within `threshold` pixels). Returns the homography and the inlier flags.
pub fn homography_ransac(src: &[(f64, f64)], dst: &[(f64, f64)], threshold: f64, iterations: usize, seed: u64) -> Option<(Matrix3<f64>, Vec<bool>)> {
    let n = src.len().min(dst.len());
    if n < 4 {
        return None;
    }
    let mut rng = Rng::new(seed);
    let t2 = threshold * threshold;
    let score = |h: &Matrix3<f64>| -> Vec<bool> {
        (0..n).map(|k| apply_h(h, src[k].0, src[k].1).is_some_and(|(x, y)| (x - dst[k].0).powi(2) + (y - dst[k].1).powi(2) < t2)).collect()
    };
    let mut best: Option<(Matrix3<f64>, Vec<bool>, usize)> = None;
    for _ in 0..iterations.clamp(1, 10_000) {
        let idx = rng.sample(n, 4);
        let s: Vec<_> = idx.iter().map(|&i| src[i]).collect();
        let d: Vec<_> = idx.iter().map(|&i| dst[i]).collect();
        let Some(h) = homography_dlt(&s, &d) else { continue };
        let inl = score(&h);
        let c = inl.iter().filter(|b| **b).count();
        if best.as_ref().is_none_or(|b| c > b.2) {
            best = Some((h, inl, c));
            if c == n {
                break;
            }
        }
    }
    let (h, inl, c) = best?;
    if c < 4 {
        return None;
    }
    let s: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| src[k]).collect();
    let d: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| dst[k]).collect();
    let refit = homography_dlt(&s, &d).unwrap_or(h);
    let inl = score(&refit);
    Some((refit, inl))
}

/// The essential matrix from eight or more normalised correspondences (`b`ᵀ E `a` = 0), with
/// the two equal singular values enforced.
pub fn essential_8pt(a: &[Vector2<f64>], b: &[Vector2<f64>]) -> Option<Matrix3<f64>> {
    let n = a.len().min(b.len());
    if n < 8 {
        return None;
    }
    let pa: Vec<(f64, f64)> = a[..n].iter().map(|p| (p.x, p.y)).collect();
    let pb: Vec<(f64, f64)> = b[..n].iter().map(|p| (p.x, p.y)).collect();
    let (ta, tb) = (conditioner(&pa), conditioner(&pb));
    let mut m = Normal::new(9);
    for k in 0..n {
        let (x1, y1) = apply3(&ta, pa[k])?;
        let (x2, y2) = apply3(&tb, pb[k])?;
        m.row(&[x2 * x1, x2 * y1, x2, y2 * x1, y2 * y1, y2, x1, y1, 1.0]);
    }
    let f = null_vector(m.0)?;
    let fm = Matrix3::new(f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8]);
    let e = tb.transpose() * fm * ta;
    let svd = e.svd(true, true);
    let (u, vt) = (svd.u?, svd.v_t?);
    let s = (svd.singular_values[0] + svd.singular_values[1]) * 0.5;
    let e = u * Matrix3::from_diagonal(&Vector3::new(s, s, 0.0)) * vt;
    let norm = e.norm();
    (norm > 1e-12 && norm.is_finite()).then(|| e / norm)
}

/// The Sampson distance of a correspondence to an essential (or fundamental) matrix.
pub fn sampson(e: &Matrix3<f64>, a: &Vector2<f64>, b: &Vector2<f64>) -> f64 {
    let x1 = Vector3::new(a.x, a.y, 1.0);
    let x2 = Vector3::new(b.x, b.y, 1.0);
    let ex1 = e * x1;
    let etx2 = e.transpose() * x2;
    let num = x2.dot(&ex1);
    let den = ex1.x * ex1.x + ex1.y * ex1.y + etx2.x * etx2.x + etx2.y * etx2.y;
    if den > 1e-30 { num * num / den } else { f64::INFINITY }
}

/// A robust essential matrix: RANSAC over eight-point samples with a Sampson threshold in
/// normalised units, then a refit on the inliers.
pub fn essential_ransac(a: &[Vector2<f64>], b: &[Vector2<f64>], threshold: f64, iterations: usize, seed: u64) -> Option<(Matrix3<f64>, Vec<bool>)> {
    let n = a.len().min(b.len());
    if n < 8 {
        return None;
    }
    let mut rng = Rng::new(seed);
    let t2 = threshold * threshold;
    let score = |e: &Matrix3<f64>| -> Vec<bool> { (0..n).map(|k| sampson(e, &a[k], &b[k]) < t2).collect() };
    let mut best: Option<(Matrix3<f64>, Vec<bool>, usize)> = None;
    for _ in 0..iterations.clamp(1, 10_000) {
        let idx = rng.sample(n, 8);
        let sa: Vec<_> = idx.iter().map(|&i| a[i]).collect();
        let sb: Vec<_> = idx.iter().map(|&i| b[i]).collect();
        let Some(e) = essential_8pt(&sa, &sb) else { continue };
        let inl = score(&e);
        let c = inl.iter().filter(|x| **x).count();
        if best.as_ref().is_none_or(|bst| c > bst.2) {
            best = Some((e, inl, c));
        }
    }
    let (e, inl, c) = best?;
    if c < 8 {
        return None;
    }
    let sa: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| a[k]).collect();
    let sb: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| b[k]).collect();
    let refit = essential_8pt(&sa, &sb).unwrap_or(e);
    let inl2 = score(&refit);
    if inl2.iter().filter(|x| **x).count() >= c { Some((refit, inl2)) } else { Some((e, inl)) }
}

/// The relative pose of view `b` with view `a` at the identity, from an essential matrix: the
/// one of the four decompositions that puts the most inlier points in front of both cameras.
/// Returns the pose (with a unit baseline) and that count.
pub fn decompose_essential(e: &Matrix3<f64>, a: &[Vector2<f64>], b: &[Vector2<f64>], inliers: &[bool]) -> Option<(Pose, usize)> {
    let svd = e.svd(true, true);
    let (mut u, mut vt) = (svd.u?, svd.v_t?);
    if u.determinant() < 0.0 {
        u = -u;
    }
    if vt.determinant() < 0.0 {
        vt = -vt;
    }
    let w = Matrix3::new(0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0);
    let t = u.column(2).into_owned();
    let cands = [(u * w * vt, t), (u * w * vt, -t), (u * w.transpose() * vt, t), (u * w.transpose() * vt, -t)];
    let mut best: Option<(Pose, usize)> = None;
    for (r, t) in cands {
        let pb = Pose { r, t };
        let pa = Pose::identity();
        let mut count = 0;
        for k in 0..a.len().min(b.len()) {
            if !inliers.get(k).copied().unwrap_or(true) {
                continue;
            }
            if let Some(x) = triangulate(&[(pa, a[k]), (pb, b[k])])
                && pa.apply(&x).z > 0.0
                && pb.apply(&x).z > 0.0
            {
                count += 1;
            }
        }
        if best.as_ref().is_none_or(|b| count > b.1) {
            best = Some((pb, count));
        }
    }
    best
}

/// The 3×4 projection matrix `[R | t]` of a pose.
fn projection(p: &Pose) -> Matrix3x4<f64> {
    let mut m = Matrix3x4::zeros();
    m.fixed_view_mut::<3, 3>(0, 0).copy_from(&p.r);
    m.fixed_view_mut::<3, 1>(0, 3).copy_from(&p.t);
    m
}

/// The world point seen at normalised positions from two or more poses (linear, DLT).
pub fn triangulate(views: &[(Pose, Vector2<f64>)]) -> Option<Vector3<f64>> {
    if views.len() < 2 {
        return None;
    }
    let mut a = Normal::new(4);
    for (pose, x) in views.iter().take(4096) {
        let p = projection(pose);
        let r0: Vec<f64> = (0..4).map(|j| x.x * p[(2, j)] - p[(0, j)]).collect();
        let r1: Vec<f64> = (0..4).map(|j| x.y * p[(2, j)] - p[(1, j)]).collect();
        a.row(&r0);
        a.row(&r1);
    }
    let v = null_vector(a.0)?;
    if v[3].abs() < 1e-12 {
        return None;
    }
    let x = Vector3::new(v[0] / v[3], v[1] / v[3], v[2] / v[3]);
    x.iter().all(|c| c.is_finite()).then_some(x)
}

/// The largest angle (radians) between the viewing rays of a point from the given camera centres.
pub fn parallax(point: &Vector3<f64>, centers: &[Vector3<f64>]) -> f64 {
    let mut best = 0.0f64;
    let rays: Vec<Vector3<f64>> = centers.iter().take(64).filter_map(|c| (point - c).try_normalize(1e-12)).collect();
    for i in 0..rays.len() {
        for j in i + 1..rays.len() {
            best = best.max(rays[i].dot(&rays[j]).clamp(-1.0, 1.0).acos());
        }
    }
    best
}

/// The squared reprojection error of a world point in normalised units.
pub fn residual2(pose: &Pose, x: &Vector3<f64>, obs: &Vector2<f64>) -> f64 {
    let c = pose.apply(x);
    if c.z <= 1e-9 {
        return f64::INFINITY;
    }
    (c.x / c.z - obs.x).powi(2) + (c.y / c.z - obs.y).powi(2)
}

/// A camera pose from world points and their normalised images (six or more, not all on one
/// plane), by DLT with the rotation orthonormalised.
pub fn pnp_dlt(world: &[Vector3<f64>], image: &[Vector2<f64>]) -> Option<Pose> {
    let n = world.len().min(image.len());
    if n < 6 {
        return None;
    }
    // condition the world points
    let c = world[..n].iter().fold(Vector3::zeros(), |a, p| a + p) / n as f64;
    let s = world[..n].iter().map(|p| (p - c).norm()).sum::<f64>() / n as f64;
    let s = if s > 1e-12 { 1.0 / s } else { 1.0 };
    let mut a = Normal::new(12);
    for k in 0..n {
        let p = (world[k] - c) * s;
        let (u, v) = (image[k].x, image[k].y);
        a.row(&[p.x, p.y, p.z, 1.0, 0.0, 0.0, 0.0, 0.0, -u * p.x, -u * p.y, -u * p.z, -u]);
        a.row(&[0.0, 0.0, 0.0, 0.0, p.x, p.y, p.z, 1.0, -v * p.x, -v * p.y, -v * p.z, -v]);
    }
    let m = null_vector(a.0)?;
    let mm = Matrix3::new(m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]);
    let tt = Vector3::new(m[3], m[7], m[11]);
    let svd = mm.svd(true, true);
    let (u, vt) = (svd.u?, svd.v_t?);
    let scale = svd.singular_values.mean();
    if scale.abs() < 1e-12 {
        return None;
    }
    let mut r = u * vt;
    let mut t = tt / scale;
    if r.determinant() < 0.0 {
        r = -r;
        t = -t;
    }
    // undo the conditioning: Xc = R (s (Xw - c)) + t = (sR) Xw + ... ; the DLT's R absorbed s
    let t = t - r * c * s;
    let r_world = r;
    let t_world = t / s;
    let pose = Pose { r: r_world, t: t_world };
    // the scene must be in front of the camera
    let front = world[..n].iter().filter(|p| pose.apply(p).z > 0.0).count();
    let pose = if front * 2 < n { Pose { r: r_world, t: -t_world } } else { pose };
    pose.is_finite().then_some(pose)
}

/// Refines a pose against world points and their normalised images by Levenberg–Marquardt on
/// a rotation increment and the translation, with a Huber loss of width `huber`.
pub fn refine_pose(mut pose: Pose, world: &[Vector3<f64>], image: &[Vector2<f64>], iterations: usize, huber: f64) -> Pose {
    let n = world.len().min(image.len());
    if n < 3 {
        return pose;
    }
    let cost = |p: &Pose| -> f64 { (0..n).map(|k| robust(residual2(p, &world[k], &image[k]), huber)).sum() };
    let mut lambda = 1e-3;
    let mut current = cost(&pose);
    for _ in 0..iterations.min(100) {
        let mut jtj = nalgebra::Matrix6::<f64>::zeros();
        let mut jtr = nalgebra::Vector6::<f64>::zeros();
        for k in 0..n {
            let Some((r, j)) = pose_jacobian(&pose, &world[k], &image[k]) else { continue };
            let w = huber_weight(r.norm_squared(), huber);
            jtj += j.transpose() * j * w;
            jtr += j.transpose() * r * w;
        }
        let mut improved = false;
        for _ in 0..8 {
            let mut a = jtj;
            for d in 0..6 {
                a[(d, d)] += lambda * (1.0 + a[(d, d)]);
            }
            let Some(delta) = a.cholesky().map(|c| c.solve(&(-jtr))) else {
                lambda *= 10.0;
                continue;
            };
            let cand = update_pose(&pose, &delta);
            let c = cost(&cand);
            if c < current {
                pose = cand;
                current = c;
                lambda = (lambda * 0.3).max(1e-9);
                improved = true;
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            break;
        }
    }
    pose
}

/// A pose moved by a 6-vector: a rotation increment (applied on the left) and a translation step.
pub fn update_pose(p: &Pose, d: &nalgebra::Vector6<f64>) -> Pose {
    let dr = rotation(Vector3::new(d[0], d[1], d[2]));
    Pose { r: dr * p.r, t: dr * p.t + Vector3::new(d[3], d[4], d[5]) }
}

/// The normalised residual of one observation and its analytic Jacobian with respect to the
/// increment of [`update_pose`].
pub fn pose_jacobian(p: &Pose, x: &Vector3<f64>, obs: &Vector2<f64>) -> Option<(Vector2<f64>, nalgebra::Matrix2x6<f64>)> {
    let c = p.apply(x);
    if c.z <= 1e-9 {
        return None;
    }
    let iz = 1.0 / c.z;
    let r = Vector2::new(c.x * iz - obs.x, c.y * iz - obs.y);
    // d(proj)/d(c)
    let dp = nalgebra::Matrix2x3::new(iz, 0.0, -c.x * iz * iz, 0.0, iz, -c.y * iz * iz);
    // c' = exp(w) c + dt  →  dc/dw = -[c]x, dc/dt = I
    let skew = Matrix3::new(0.0, c.z, -c.y, -c.z, 0.0, c.x, c.y, -c.x, 0.0);
    let mut j = nalgebra::Matrix2x6::zeros();
    j.fixed_view_mut::<2, 3>(0, 0).copy_from(&(dp * skew));
    j.fixed_view_mut::<2, 3>(0, 3).copy_from(&dp);
    (r.iter().all(|v| v.is_finite()) && j.iter().all(|v| v.is_finite())).then_some((r, j))
}

/// The Huber loss of a squared residual.
pub fn robust(r2: f64, huber: f64) -> f64 {
    if !r2.is_finite() {
        return huber * huber * 1e3;
    }
    let r = r2.sqrt();
    if r <= huber { r2 } else { 2.0 * huber * r - huber * huber }
}

/// The iteratively-reweighted least-squares weight of the Huber loss.
pub fn huber_weight(r2: f64, huber: f64) -> f64 {
    let r = r2.sqrt();
    if !r.is_finite() {
        0.0
    } else if r <= huber {
        1.0
    } else {
        huber / r
    }
}

/// A camera pose from world points on one plane and their normalised images (four or more),
/// through the plane-to-image homography.
pub fn pnp_planar(world: &[Vector3<f64>], image: &[Vector2<f64>]) -> Option<Pose> {
    let n = world.len().min(image.len());
    if n < 4 {
        return None;
    }
    // a frame on the plane: origin at the centroid, axes from the covariance
    let c = world[..n].iter().fold(Vector3::zeros(), |a, p| a + p) / n as f64;
    let mut cov = Matrix3::zeros();
    for p in &world[..n] {
        let d = p - c;
        cov += d * d.transpose();
    }
    let eig = SymmetricEigen::new(cov);
    let mut order = [0usize, 1, 2];
    order.sort_by(|a, b| eig.eigenvalues[*b].total_cmp(&eig.eigenvalues[*a]));
    let e1 = eig.eigenvectors.column(order[0]).into_owned();
    let e2 = eig.eigenvectors.column(order[1]).into_owned();
    let e3 = e1.cross(&e2);
    let src: Vec<(f64, f64)> = world[..n].iter().map(|p| ((p - c).dot(&e1), (p - c).dot(&e2))).collect();
    let dst: Vec<(f64, f64)> = image[..n].iter().map(|p| (p.x, p.y)).collect();
    let h = homography_dlt(&src, &dst)?;
    let (h1, h2, h3) = (h.column(0).into_owned(), h.column(1).into_owned(), h.column(2).into_owned());
    let l = 2.0 / (h1.norm() + h2.norm()).max(1e-12);
    let mut best: Option<(Pose, usize)> = None;
    for sign in [1.0, -1.0] {
        let (r1, r2, t) = (h1 * l * sign, h2 * l * sign, h3 * l * sign);
        let r3 = r1.cross(&r2);
        let m = Matrix3::from_columns(&[r1, r2, r3]);
        let svd = m.svd(true, true);
        let (Some(u), Some(vt)) = (svd.u, svd.v_t) else { continue };
        let mut rp = u * vt;
        if rp.determinant() < 0.0 {
            rp = u * Matrix3::from_diagonal(&Vector3::new(1.0, 1.0, -1.0)) * vt;
        }
        // plane frame → camera: Xc = rp [a b 0] + t; world → plane: a = e1·(X-c), b = e2·(X-c), 0 = e3·(X-c)
        let b = Matrix3::from_rows(&[e1.transpose(), e2.transpose(), e3.transpose()]);
        let r = rp * b;
        let pose = Pose { r, t: t - r * c };
        let front = world[..n].iter().filter(|p| pose.apply(p).z > 0.0).count();
        if best.as_ref().is_none_or(|bb| front > bb.1) {
            best = Some((pose, front));
        }
    }
    best.map(|b| b.0).filter(Pose::is_finite)
}

/// True when the points lie close to one plane (relative to their spread).
pub fn is_planar(world: &[Vector3<f64>]) -> bool {
    let n = world.len();
    if n < 4 {
        return true;
    }
    let c = world.iter().fold(Vector3::zeros(), |a, p| a + p) / n as f64;
    let mut cov = Matrix3::zeros();
    for p in world {
        let d = p - c;
        cov += d * d.transpose();
    }
    let mut ev: Vec<f64> = SymmetricEigen::new(cov).eigenvalues.iter().copied().collect();
    ev.sort_by(f64::total_cmp);
    ev[0] < 1e-4 * ev[2].max(1e-300)
}

/// A robust resection: RANSAC over minimal DLT (or planar) samples and an optional starting
/// guess, then refinement on the inliers (within `threshold` in normalised units).
pub fn pnp_ransac(
    world: &[Vector3<f64>],
    image: &[Vector2<f64>],
    threshold: f64,
    iterations: usize,
    seed: u64,
    guess: Option<Pose>,
) -> Option<(Pose, Vec<bool>)> {
    let n = world.len().min(image.len());
    if n < 4 {
        return None;
    }
    let planar = is_planar(&world[..n]);
    let need = if planar { 4 } else { 6 };
    let t2 = threshold * threshold;
    let score = |p: &Pose| -> (Vec<bool>, usize) {
        let inl: Vec<bool> = (0..n).map(|k| residual2(p, &world[k], &image[k]) < t2).collect();
        let c = inl.iter().filter(|b| **b).count();
        (inl, c)
    };
    let mut best: Option<(Pose, Vec<bool>, usize)> = None;
    if let Some(g) = guess {
        let g = refine_pose(g, &world[..n], &image[..n], 10, threshold);
        let (inl, c) = score(&g);
        best = Some((g, inl, c));
    }
    let mut rng = Rng::new(seed);
    if n >= need {
        for _ in 0..iterations.clamp(1, 5000) {
            let idx = rng.sample(n, need);
            let w: Vec<_> = idx.iter().map(|&i| world[i]).collect();
            let im: Vec<_> = idx.iter().map(|&i| image[i]).collect();
            let cand = if planar { pnp_planar(&w, &im) } else { pnp_dlt(&w, &im) };
            let Some(p) = cand else { continue };
            let (inl, c) = score(&p);
            if best.as_ref().is_none_or(|b| c > b.2) {
                best = Some((p, inl, c));
                if c == n {
                    break;
                }
            }
        }
    }
    let (p, inl, c) = best?;
    if c < need.min(4) {
        return None;
    }
    let w: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| world[k]).collect();
    let im: Vec<_> = (0..n).filter(|&k| inl[k]).map(|k| image[k]).collect();
    let refined = refine_pose(p, &w, &im, 30, threshold);
    let (inl, _) = score(&refined);
    Some((refined, inl))
}

/// The similarity `(s, R, t)` that best maps `src` onto `dst` (`dst ≈ s R src + t`), by
/// Umeyama's method; three or more non-collinear pairs.
pub fn umeyama(src: &[Vector3<f64>], dst: &[Vector3<f64>]) -> Option<(f64, Matrix3<f64>, Vector3<f64>)> {
    let n = src.len().min(dst.len());
    if n < 3 {
        return None;
    }
    let ms = src[..n].iter().fold(Vector3::zeros(), |a, p| a + p) / n as f64;
    let md = dst[..n].iter().fold(Vector3::zeros(), |a, p| a + p) / n as f64;
    let mut cov = Matrix3::zeros();
    let mut var = 0.0;
    for k in 0..n {
        let (a, b) = (src[k] - ms, dst[k] - md);
        cov += b * a.transpose();
        var += a.norm_squared();
    }
    cov /= n as f64;
    var /= n as f64;
    if var < 1e-300 {
        return None;
    }
    let svd = cov.svd(true, true);
    let (u, vt) = (svd.u?, svd.v_t?);
    let mut d = Vector3::new(1.0, 1.0, 1.0);
    if (u * vt).determinant() < 0.0 {
        d.z = -1.0;
    }
    let r = u * Matrix3::from_diagonal(&d) * vt;
    let s = svd.singular_values.dot(&d) / var;
    let t = md - r * ms * s;
    (s.is_finite() && s > 0.0 && t.iter().all(|v| v.is_finite())).then_some((s, r, t))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A scatter of points in front of the origin, deterministic.
    pub fn cloud(n: usize, seed: u64) -> Vec<Vector3<f64>> {
        let mut r = Rng::new(seed);
        let mut f = || (r.next_u64() % 10_000) as f64 / 10_000.0;
        (0..n).map(|_| Vector3::new(f() * 4.0 - 2.0, f() * 3.0 - 1.5, 4.0 + f() * 4.0)).collect()
    }

    fn project(p: &Pose, x: &Vector3<f64>) -> Vector2<f64> {
        let c = p.apply(x);
        Vector2::new(c.x / c.z, c.y / c.z)
    }

    #[test]
    fn a_homography_is_recovered_from_noisy_matches_with_outliers() {
        let h = Matrix3::new(1.1, 0.05, 12.0, -0.03, 0.95, -7.0, 0.0002, -0.0001, 1.0);
        let mut rng = Rng::new(3);
        let src: Vec<(f64, f64)> = (0..60).map(|_| ((rng.next_u64() % 600) as f64, (rng.next_u64() % 400) as f64)).collect();
        let mut dst: Vec<(f64, f64)> = src.iter().map(|p| apply_h(&h, p.0, p.1).unwrap_or((0.0, 0.0))).collect();
        for d in dst.iter_mut().take(10) {
            d.0 += 80.0;
        }
        let (fit, inl) = homography_ransac(&src, &dst, 1.0, 300, 1).unwrap_or((Matrix3::identity(), vec![]));
        assert_eq!(inl.iter().filter(|b| **b).count(), 50);
        let (x, y) = apply_h(&fit, 300.0, 200.0).unwrap_or((0.0, 0.0));
        let (tx, ty) = apply_h(&h, 300.0, 200.0).unwrap_or((1e9, 1e9));
        assert!((x - tx).abs() < 1e-6 && (y - ty).abs() < 1e-6);
    }

    #[test]
    fn two_views_give_back_their_relative_pose() {
        let pts = cloud(80, 1);
        let b = Pose::from_axis_angle(Vector3::new(0.02, -0.1, 0.03), Vector3::new(-0.8, 0.1, 0.05));
        let xa: Vec<_> = pts.iter().map(|p| project(&Pose::identity(), p)).collect();
        let xb: Vec<_> = pts.iter().map(|p| project(&b, p)).collect();
        let (e, inl) = essential_ransac(&xa, &xb, 1e-4, 200, 7).unwrap_or((Matrix3::zeros(), vec![]));
        assert!(inl.iter().all(|x| *x));
        let (pose, front) = decompose_essential(&e, &xa, &xb, &inl).unwrap_or((Pose::identity(), 0));
        assert_eq!(front, 80);
        assert!((pose.r - b.r).norm() < 1e-6, "{:?}", pose.r);
        let dir = b.t.normalize();
        assert!((pose.t.normalize() - dir).norm() < 1e-6);
    }

    #[test]
    fn triangulation_and_resection_invert_projection() {
        let pts = cloud(40, 2);
        let a = Pose::identity();
        let b = Pose::from_axis_angle(Vector3::new(0.0, 0.2, 0.0), Vector3::new(-1.0, 0.0, 0.2));
        for p in &pts {
            let x = triangulate(&[(a, project(&a, p)), (b, project(&b, p))]).unwrap_or_default();
            assert!((x - p).norm() < 1e-8);
        }
        let c = Pose::from_axis_angle(Vector3::new(0.1, -0.15, 0.05), Vector3::new(0.3, -0.2, 0.5));
        let img: Vec<_> = pts.iter().map(|p| project(&c, p)).collect();
        let dlt = pnp_dlt(&pts, &img).unwrap_or_default();
        assert!((dlt.r - c.r).norm() < 1e-6 && (dlt.t - c.t).norm() < 1e-6, "{dlt:?}");
        let mut noisy = img.clone();
        noisy[0].x += 0.3;
        let (p, inl) = pnp_ransac(&pts, &noisy, 1e-3, 100, 1, None).unwrap_or((Pose::identity(), vec![]));
        assert!(!inl[0] && inl[1..].iter().all(|x| *x));
        assert!((p.t - c.t).norm() < 1e-6);
    }

    #[test]
    fn planar_resection_works() {
        let plane: Vec<Vector3<f64>> = (0..25).map(|i| Vector3::new((i % 5) as f64 - 2.0, (i / 5) as f64 - 2.0, 6.0)).collect();
        let c = Pose::from_axis_angle(Vector3::new(0.2, 0.1, -0.1), Vector3::new(0.5, 0.2, 1.0));
        let img: Vec<_> = plane.iter().map(|p| project(&c, p)).collect();
        assert!(is_planar(&plane));
        let p = pnp_planar(&plane, &img).unwrap_or_default();
        let p = refine_pose(p, &plane, &img, 20, 1.0);
        assert!((p.r - c.r).norm() < 1e-6 && (p.t - c.t).norm() < 1e-6, "{p:?}");
    }

    #[test]
    fn umeyama_recovers_a_similarity() {
        let src = cloud(10, 5);
        let r = rotation(Vector3::new(0.3, 0.2, -0.4));
        let t = Vector3::new(1.0, -2.0, 0.5);
        let dst: Vec<_> = src.iter().map(|p| r * p * 2.5 + t).collect();
        let (s, rr, tt) = umeyama(&src, &dst).unwrap_or((0.0, Matrix3::zeros(), Vector3::zeros()));
        assert!((s - 2.5).abs() < 1e-9 && (rr - r).norm() < 1e-9 && (tt - t).norm() < 1e-9);
    }

    #[test]
    fn degenerate_inputs_give_none() {
        assert!(homography_dlt(&[(0.0, 0.0); 3], &[(0.0, 0.0); 3]).is_none());
        assert!(triangulate(&[(Pose::identity(), Vector2::zeros())]).is_none());
        assert!(umeyama(&[Vector3::zeros(); 3], &[Vector3::zeros(); 3]).is_none());
        assert!(null_vector(DMatrix::from_element(3, 3, f64::NAN)).is_none());
    }
}
