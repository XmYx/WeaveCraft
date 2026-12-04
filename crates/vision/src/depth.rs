//! Dense depth from a solved shot by plane-sweep stereo (Collins 1996; with zero-mean windowed
//! costs and a best-two-of-N occlusion rule), and the point cloud it gives.
//!
//! A reference frame is compared with its solved neighbours: for each of `planes` depths
//! (spaced evenly in inverse depth between `near` and `far`), every reference pixel is pushed
//! to that depth, projected into each neighbour and compared; the depth with the lowest
//! aggregated cost wins, refined to sub-plane precision by a parabola. Pixels whose best cost is
//! not clearly better than the rest are marked unknown.

use nalgebra::Vector3;

use crate::camera::{Intrinsics, Pose};
use crate::image::{Gray, Rgba};
use crate::limits::MAX_DEPTH_PLANES;

/// A view taking part in the sweep.
#[derive(Clone, Copy, Debug)]
pub struct SweepView<'a> {
    pub image: &'a Gray,
    pub camera: Intrinsics,
    pub pose: Pose,
}

/// Settings for [`sweep`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepParams {
    pub near: f64,
    pub far: f64,
    pub planes: usize,
    /// Half-side of the cost window.
    pub window: usize,
    /// How much better the best cost must be than the median for a pixel to count (0..1).
    pub confidence: f32,
}

impl Default for SweepParams {
    fn default() -> SweepParams {
        SweepParams { near: 1.0, far: 100.0, planes: 64, window: 2, confidence: 0.15 }
    }
}

/// Depth along the camera's Z axis per reference pixel (0 where unknown).
#[derive(Clone, Debug, PartialEq)]
pub struct DepthMap {
    pub width: usize,
    pub height: usize,
    pub depth: Vec<f32>,
}

/// Why a sweep could not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthError {
    NoNeighbours,
    BadRange,
    TooLarge,
}

impl std::fmt::Display for DepthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DepthError::NoNeighbours => "dense depth needs at least one other solved frame",
            DepthError::BadRange => "the depth range must be positive with near closer than far",
            DepthError::TooLarge => "the frame is too large for the number of depth planes; lower the resolution or the plane count",
        })
    }
}

/// Plane-sweep stereo of `reference` against `others`.
pub fn sweep(reference: &SweepView<'_>, others: &[SweepView<'_>], prm: &SweepParams) -> Result<DepthMap, DepthError> {
    if others.is_empty() {
        return Err(DepthError::NoNeighbours);
    }
    if !(prm.near > 0.0 && prm.far > prm.near && prm.far.is_finite()) {
        return Err(DepthError::BadRange);
    }
    let planes = prm.planes.clamp(2, MAX_DEPTH_PLANES);
    let (w, h) = (reference.image.width, reference.image.height);
    if w * h * planes > 64_000_000 {
        return Err(DepthError::TooLarge);
    }
    let r = prm.window.clamp(1, 8) as i64;
    let inv_near = 1.0 / prm.near;
    let inv_far = 1.0 / prm.far;
    let depth_of = |k: f64| 1.0 / (inv_far + (inv_near - inv_far) * k / (planes - 1) as f64);
    let rays: Vec<Vector3<f64>> = (0..w * h).map(|i| reference.camera.unproject((i % w) as f64, (i / w) as f64)).collect();
    let ref_to_world = reference.pose.inverse();
    // zero-mean reference so brightness offsets between frames do not matter
    let ref_mean = box_mean(reference.image, r);
    let mut cost = vec![f32::INFINITY; w * h * planes];
    let mut diff = vec![0.0f32; w * h];
    let mut per_view: Vec<Vec<f32>> = vec![vec![0.0; w * h]; others.len()];
    for k in 0..planes {
        let d = depth_of(k as f64);
        for (vi, o) in others.iter().enumerate() {
            let mut warped = Gray::new(w, h);
            let mut valid = vec![false; w * h];
            for i in 0..w * h {
                let xw = ref_to_world.apply(&(rays[i] * d));
                if let Some((u, v)) = o.camera.project(&o.pose.apply(&xw))
                    && o.image.inside(u, v, 0.0)
                {
                    warped.data[i] = o.image.sample(u, v);
                    valid[i] = true;
                }
            }
            let wm = box_mean(&warped, r);
            for i in 0..w * h {
                diff[i] = if valid[i] { ((reference.image.data[i] - ref_mean.data[i]) - (warped.data[i] - wm.data[i])).abs() } else { 1.0 };
            }
            let agg = box_mean(&Gray::from_vec(w, h, &diff), r);
            per_view[vi].copy_from_slice(&agg.data);
        }
        // the best two views vote, so a neighbour that cannot see a point does not spoil it
        for i in 0..w * h {
            let mut best = [f32::INFINITY; 2];
            for pv in &per_view {
                let c = pv[i];
                if c < best[0] {
                    best = [c, best[0]];
                } else if c < best[1] {
                    best[1] = c;
                }
            }
            cost[i * planes + k] = if best[1].is_finite() { (best[0] + best[1]) * 0.5 } else { best[0] };
        }
    }
    let mut out = DepthMap { width: w, height: h, depth: vec![0.0; w * h] };
    for i in 0..w * h {
        let c = &cost[i * planes..(i + 1) * planes];
        let (mut bk, mut bc) = (0usize, f32::INFINITY);
        for (k, v) in c.iter().enumerate() {
            if *v < bc {
                bc = *v;
                bk = k;
            }
        }
        let mut sorted: Vec<f32> = c.to_vec();
        let mid = sorted.len() / 2;
        sorted.select_nth_unstable_by(mid, f32::total_cmp);
        let median = sorted[mid];
        if !bc.is_finite() || median <= 0.0 || bc > median * (1.0 - prm.confidence.clamp(0.0, 0.99)) {
            continue;
        }
        let mut kf = bk as f64;
        if bk > 0 && bk + 1 < planes {
            let (l, m, rr) = (f64::from(c[bk - 1]), f64::from(c[bk]), f64::from(c[bk + 1]));
            let den = l - 2.0 * m + rr;
            if den > 1e-12 {
                kf += (0.5 * (l - rr) / den).clamp(-0.5, 0.5);
            }
        }
        let d = depth_of(kf);
        if d.is_finite() {
            out.depth[i] = d as f32;
        }
    }
    Ok(out)
}

/// The mean over a `(2r+1)²` window (edges clamped), by an integral image.
fn box_mean(img: &Gray, r: i64) -> Gray {
    let (w, h) = (img.width, img.height);
    let mut integral = vec![0.0f64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0.0;
        for x in 0..w {
            row += f64::from(img.data[y * w + x]);
            integral[(y + 1) * (w + 1) + x + 1] = integral[y * (w + 1) + x + 1] + row;
        }
    }
    let mut out = Gray::new(w, h);
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let (x0, y0) = ((x - r).max(0) as usize, (y - r).max(0) as usize);
            let (x1, y1) = (((x + r + 1) as usize).min(w), ((y + r + 1) as usize).min(h));
            let s = integral[y1 * (w + 1) + x1] - integral[y0 * (w + 1) + x1] - integral[y1 * (w + 1) + x0] + integral[y0 * (w + 1) + x0];
            let n = ((x1 - x0) * (y1 - y0)).max(1) as f64;
            out.data[y as usize * w + x as usize] = (s / n) as f32;
        }
    }
    out
}

/// World-space points (and colours, when an image is given) of every known depth pixel.
pub fn to_points(depth: &DepthMap, camera: &Intrinsics, pose: &Pose, color: Option<&Rgba>) -> Vec<([f32; 3], [f32; 4])> {
    let to_world = pose.inverse();
    let mut out = Vec::new();
    for y in 0..depth.height {
        for x in 0..depth.width {
            let d = depth.depth[y * depth.width + x];
            if d <= 0.0 || !d.is_finite() {
                continue;
            }
            let p = to_world.apply(&(camera.unproject(x as f64, y as f64) * f64::from(d)));
            let c = color.map_or([0.7, 0.7, 0.7, 1.0], |im| {
                im.sample(x as f64 * im.width as f64 / depth.width as f64, y as f64 * im.height as f64 / depth.height as f64)
            });
            out.push(([p.x as f32, p.y as f32, p.z as f32], c));
        }
    }
    out
}

/// An ASCII PLY point cloud with 8-bit colours.
pub fn ply(points: &[([f32; 3], [f32; 4])]) -> String {
    use std::fmt::Write as _;
    let mut s = format!(
        "ply\nformat ascii 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n",
        points.len()
    );
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for (p, c) in points {
        let _ = writeln!(s, "{} {} {} {} {} {}", p[0], p[1], p[2], q(c[0]), q(c[1]), q(c[2]));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured wall at z = 5 with a box sticking out to z = 4, seen from a camera at `cx`.
    fn render(k: &Intrinsics, pose: &Pose) -> Gray {
        let to_world = pose.inverse();
        Gray::from_fn(k.width as usize, k.height as usize, |x, y| {
            let o = to_world.apply(&Vector3::zeros());
            let d = to_world.r * k.unproject(x as f64, y as f64);
            // nearest hit: the box face (z = 4, |x|,|y| < 0.6) or the wall (z = 5)
            let t_box = (4.0 - o.z) / d.z;
            let hb = o + d * t_box;
            let hit = if t_box > 0.0 && hb.x.abs() < 0.6 && hb.y.abs() < 0.6 { hb } else { o + d * ((5.0 - o.z) / d.z) };
            (0.5 + 0.25 * (hit.x * 9.0).sin() * (hit.y * 7.0).cos() + 0.2 * ((hit.x + hit.y) * 13.0).sin()) as f32
        })
    }

    #[test]
    fn a_box_in_front_of_a_wall_has_the_right_depths() {
        let k = Intrinsics::pinhole(96.0, 72.0, 90.0);
        let poses: Vec<Pose> = [-0.4, 0.0, 0.4].iter().map(|cx| Pose { r: nalgebra::Matrix3::identity(), t: Vector3::new(-cx, 0.0, 0.0) }).collect();
        let imgs: Vec<Gray> = poses.iter().map(|p| render(&k, p)).collect();
        let view = |i: usize| SweepView { image: &imgs[i], camera: k, pose: poses[i] };
        let d = sweep(&view(1), &[view(0), view(2)], &SweepParams { near: 3.0, far: 7.0, planes: 48, window: 2, confidence: 0.1 }).unwrap();
        let at = |x: usize, y: usize| d.depth[y * 96 + x];
        // the centre is the box face, the corner region the wall
        assert!((at(48, 36) - 4.0).abs() < 0.15, "{}", at(48, 36));
        assert!((at(12, 10) - 5.0).abs() < 0.2, "{}", at(12, 10));
        let pts = to_points(&d, &k, &poses[1], None);
        assert!(pts.len() > 96 * 72 / 2);
        assert!(ply(&pts[..3]).starts_with("ply\nformat ascii 1.0\nelement vertex 3\n"));
    }

    #[test]
    fn bad_sweeps_are_refused() {
        let g = Gray::new(10, 10);
        let v = SweepView { image: &g, camera: Intrinsics::pinhole(10.0, 10.0, 10.0), pose: Pose::identity() };
        assert_eq!(sweep(&v, &[], &SweepParams::default()), Err(DepthError::NoNeighbours));
        assert_eq!(sweep(&v, &[v], &SweepParams { near: 5.0, far: 1.0, ..SweepParams::default() }), Err(DepthError::BadRange));
        assert_eq!(sweep(&v, &[v], &SweepParams { near: f64::NAN, ..SweepParams::default() }), Err(DepthError::BadRange));
    }
}
