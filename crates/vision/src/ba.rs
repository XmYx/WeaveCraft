//! Bundle adjustment: camera poses, intrinsics and 3D points refined together so every point
//! reprojects onto its observations (Triggs, McLauchlan, Hartley and Fitzgibbon, *Bundle
//! Adjustment — A Modern Synthesis*, 2000).
//!
//! Levenberg–Marquardt with Marquardt's diagonal damping. The points are eliminated with the
//! Schur complement, so the dense system is only as large as the views and intrinsics; Jacobians
//! are central differences, so every lens model in [`weavecraft_core::lens`] is supported
//! without hand-written derivatives. A Huber loss limits the pull of bad tracks. Survey points
//! (known positions) and measured distances enter as extra residuals; rolling shutter is
//! modelled with a per-view linear and angular velocity, held fixed during a pass.

use nalgebra::{DMatrix, DVector, Matrix3, Vector2, Vector3, Vector6};

use crate::camera::{Intrinsics, Pose, rotation};
use crate::geom::{huber_weight, robust, update_pose};

/// One observation of a point in a view, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obs {
    pub view: usize,
    pub point: usize,
    pub x: f64,
    pub y: f64,
    /// Relative confidence (1 is normal).
    pub weight: f64,
}

/// Which intrinsics a camera may change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Free {
    pub focal: bool,
    pub principal: bool,
    pub aspect: bool,
    pub k1: bool,
    pub k2: bool,
}

impl Free {
    /// The parameter indices (focal, cx, cy, aspect, k1, k2) that are free.
    fn indices(&self) -> Vec<usize> {
        let mut v = Vec::new();
        if self.focal {
            v.push(0);
        }
        if self.principal {
            v.extend([1, 2]);
        }
        if self.aspect {
            v.push(3);
        }
        if self.k1 {
            v.push(4);
        }
        if self.k2 {
            v.push(5);
        }
        v
    }
}

fn get_param(k: &Intrinsics, i: usize) -> f64 {
    match i {
        0 => k.focal,
        1 => k.cx,
        2 => k.cy,
        3 => k.aspect,
        4 => k.lens.k1,
        _ => k.lens.k2,
    }
}

fn set_param(k: &mut Intrinsics, i: usize, v: f64) {
    match i {
        0 => k.focal = v,
        1 => k.cx = v,
        2 => k.cy = v,
        3 => k.aspect = v,
        4 => k.lens.k1 = v,
        _ => k.lens.k2 = v,
    }
}

/// Camera motion during one frame, for rolling shutter: angular velocity (radians per frame,
/// world axes) and the centre's velocity (world units per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub w: Vector3<f64>,
    pub v: Vector3<f64>,
}

/// One view: which camera took it and where it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub camera: usize,
    pub pose: Pose,
    /// Held still (the first view anchors the solve).
    pub fixed: bool,
    pub motion: Motion,
}

/// A surveyed point: its known position and how sure the survey is (world units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointPrior {
    pub point: usize,
    pub xyz: Vector3<f64>,
    pub sigma: f64,
}

/// A measured distance between two points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Distance {
    pub a: usize,
    pub b: usize,
    pub length: f64,
    pub sigma: f64,
}

/// A view held rigidly to another: its pose is its mount's offset after the lead view's pose
/// (the two eyes of a stereo pair, the faces of a 360° picture, a camera bolted to the main one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tie {
    pub view: usize,
    pub lead: usize,
    pub mount: usize,
}

/// How a tied camera sits on its lead: lead camera space to tied camera space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mount {
    pub offset: Pose,
    /// Known (measured) and held; otherwise solved.
    pub fixed: bool,
}

/// Everything bundle adjustment optimises.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Problem {
    pub cameras: Vec<Intrinsics>,
    /// What each camera may change (missing entries mean nothing).
    pub free: Vec<Free>,
    pub views: Vec<View>,
    pub points: Vec<Vector3<f64>>,
    pub obs: Vec<Obs>,
    pub priors: Vec<PointPrior>,
    pub distances: Vec<Distance>,
    /// Points held still (for example a survey taken as exact).
    pub fixed_points: Vec<bool>,
    /// Views tied to a lead view; a tied view has no pose of its own in the adjustment.
    pub ties: Vec<Tie>,
    pub mounts: Vec<Mount>,
}

/// Settings for [`bundle_adjust`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub iterations: usize,
    /// Huber width in pixels.
    pub huber: f64,
}

impl Default for Options {
    fn default() -> Options {
        Options { iterations: 50, huber: 2.0 }
    }
}

/// What a run did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    /// Root-mean-square reprojection error in pixels, before and after.
    pub initial_rms: f64,
    pub final_rms: f64,
    pub iterations: usize,
}

/// The pose of a view at rolling-shutter time `tau` (fraction of a frame from the middle row).
pub fn pose_at(view: &View, tau: f64) -> Pose {
    if tau == 0.0 || (view.motion.w == Vector3::zeros() && view.motion.v == Vector3::zeros()) {
        return view.pose;
    }
    let r = rotation(view.motion.w * tau) * view.pose.r;
    let c = view.pose.center() + view.motion.v * tau;
    Pose { r, t: -(r * c) }
}

impl Problem {
    /// The pixel where observation `o` predicts its point, or `None` if it is behind the camera.
    pub fn predict(&self, o: &Obs) -> Option<(f64, f64)> {
        let v = self.views.get(o.view)?;
        let k = self.cameras.get(v.camera)?;
        let x = self.points.get(o.point)?;
        let pose = pose_at(v, k.row_time(o.y));
        k.project(&pose.apply(x))
    }

    /// The reprojection error of each observation in pixels (infinite when it cannot be seen).
    pub fn errors(&self) -> Vec<f64> {
        self.obs.iter().map(|o| self.predict(o).map_or(f64::INFINITY, |(x, y)| ((x - o.x).powi(2) + (y - o.y).powi(2)).sqrt())).collect()
    }

    /// Root-mean-square reprojection error over the observations that can be seen.
    pub fn rms(&self) -> f64 {
        let e: Vec<f64> = self.errors().into_iter().filter(|e| e.is_finite()).collect();
        if e.is_empty() { 0.0 } else { (e.iter().map(|v| v * v).sum::<f64>() / e.len() as f64).sqrt() }
    }

    fn cost(&self, huber: f64) -> f64 {
        let mut c = 0.0;
        for o in &self.obs {
            let r2 = self.predict(o).map_or(f64::INFINITY, |(x, y)| (x - o.x).powi(2) + (y - o.y).powi(2));
            c += o.weight.max(0.0) * robust(r2, huber);
        }
        for p in &self.priors {
            if let Some(x) = self.points.get(p.point) {
                c += (x - p.xyz).norm_squared() / (p.sigma * p.sigma).max(1e-12);
            }
        }
        for d in &self.distances {
            if let (Some(a), Some(b)) = (self.points.get(d.a), self.points.get(d.b)) {
                c += ((a - b).norm() - d.length).powi(2) / (d.sigma * d.sigma).max(1e-12);
            }
        }
        c
    }

    /// Each view's lead and mount, for the ties that make sense: both views and the mount
    /// exist, a view leads itself never, and a lead is not tied itself.
    pub fn tie_table(&self) -> Vec<Option<(usize, usize)>> {
        let n = self.views.len();
        let mut table: Vec<Option<(usize, usize)>> = vec![None; n];
        for t in &self.ties {
            if t.view < n && t.lead < n && t.view != t.lead && t.mount < self.mounts.len() && self.mounts[t.mount].offset.is_finite() {
                table[t.view] = Some((t.lead, t.mount));
            }
        }
        let tied: Vec<bool> = table.iter().map(Option::is_some).collect();
        for slot in &mut table {
            if slot.is_some_and(|(lead, _)| tied[lead]) {
                *slot = None;
            }
        }
        table
    }

    /// Puts every tied view where its lead and mount say.
    pub fn compose_ties(&mut self) {
        let table = self.tie_table();
        for (v, t) in table.iter().enumerate() {
            if let Some((lead, m)) = t {
                let pose = self.mounts[*m].offset.compose(&self.views[*lead].pose);
                self.views[v].pose = pose;
            }
        }
    }

    fn valid(&self) -> bool {
        self.obs.iter().all(|o| o.view < self.views.len() && o.point < self.points.len()) && self.views.iter().all(|v| v.camera < self.cameras.len())
    }
}

/// Where the reduced (non-point) parameters sit in the dense system.
struct Layout {
    view: Vec<Option<usize>>,
    /// Each view's lead and mount when it is tied.
    tie: Vec<Option<(usize, usize)>>,
    mount: Vec<Option<usize>>,
    camera: Vec<(usize, Vec<usize>)>,
    size: usize,
}

fn layout(p: &Problem) -> Layout {
    let mut size = 0;
    let tie = p.tie_table();
    let mut view = Vec::with_capacity(p.views.len());
    for (i, v) in p.views.iter().enumerate() {
        if v.fixed || tie[i].is_some() {
            view.push(None);
        } else {
            view.push(Some(size));
            size += 6;
        }
    }
    let mut camera = Vec::with_capacity(p.cameras.len());
    for c in 0..p.cameras.len() {
        let idx = p.free.get(c).map(Free::indices).unwrap_or_default();
        camera.push((size, idx.clone()));
        size += idx.len();
    }
    let used: Vec<bool> = (0..p.mounts.len()).map(|m| tie.iter().any(|t| t.is_some_and(|(_, tm)| tm == m))).collect();
    let mut mount = Vec::with_capacity(p.mounts.len());
    for (m, mt) in p.mounts.iter().enumerate() {
        if mt.fixed || !used[m] {
            mount.push(None);
        } else {
            mount.push(Some(size));
            size += 6;
        }
    }
    Layout { view, tie, mount, camera, size }
}

/// The residual of one observation for a candidate pose, camera and point.
fn residual(k: &Intrinsics, view: &View, pose: &Pose, x: &Vector3<f64>, o: &Obs) -> Option<Vector2<f64>> {
    let v = View { pose: *pose, ..*view };
    let p = pose_at(&v, k.row_time(o.y));
    let (u, w) = k.project(&p.apply(x))?;
    Some(Vector2::new(u - o.x, w - o.y))
}

/// Refines `p` in place. Returns what changed; a malformed problem is left as it is.
pub fn bundle_adjust(p: &mut Problem, opt: &Options) -> Report {
    if p.valid() {
        p.compose_ties();
    }
    let initial = p.rms();
    let mut report = Report { initial_rms: initial, final_rms: initial, iterations: 0 };
    if !p.valid() || p.obs.len() > crate::limits::MAX_OBSERVATIONS || p.points.is_empty() {
        return report;
    }
    let lay = layout(p);
    if lay.size > 6 * crate::limits::MAX_KEYFRAMES + 64 {
        return report;
    }
    let huber = if opt.huber.is_finite() { opt.huber.clamp(0.1, 1e3) } else { 2.0 };
    // observations by point
    let mut by_point: Vec<Vec<usize>> = vec![Vec::new(); p.points.len()];
    for (i, o) in p.obs.iter().enumerate() {
        by_point[o.point].push(i);
    }
    let mut cost = p.cost(huber);
    let mut lambda = 1e-3;
    for it in 0..opt.iterations.min(200) {
        report.iterations = it + 1;
        let m = lay.size;
        let n = p.points.len();
        let mut u = DMatrix::<f64>::zeros(m, m);
        let mut bc = DVector::<f64>::zeros(m);
        let mut vp = vec![Matrix3::<f64>::zeros(); n];
        let mut bp = vec![Vector3::<f64>::zeros(); n];
        // per point: reduced column → 3-vector of W (Jcᵀ Jp)
        let mut w: Vec<Vec<(usize, Vector3<f64>)>> = vec![Vec::new(); n];
        for (pi, obs_ids) in by_point.iter().enumerate() {
            let fixed_point = p.fixed_points.get(pi).copied().unwrap_or(false);
            for &oi in obs_ids {
                let o = p.obs[oi];
                let view = p.views[o.view];
                let k = p.cameras[view.camera];
                let x = p.points[pi];
                let Some(r0) = residual(&k, &view, &view.pose, &x, &o) else { continue };
                let wt = o.weight.max(0.0) * huber_weight(r0.norm_squared(), huber);
                if wt <= 0.0 {
                    continue;
                }
                // reduced columns: (global index, ∂r/∂θ)
                let mut cols: Vec<(usize, Vector2<f64>)> = Vec::with_capacity(18);
                if let Some((lead, m)) = lay.tie[o.view] {
                    // a tied view moves with its lead and its mount
                    let lead_pose = p.views[lead].pose;
                    let offset = p.mounts[m].offset;
                    let blocks = [(lay.view[lead], lead_pose, true), (lay.mount[m], offset, false)];
                    for (off, base, is_lead) in blocks {
                        let Some(off) = off else { continue };
                        for d in 0..6 {
                            let h = if d < 3 { 1e-6 } else { 1e-6 * (1.0 + base.t.norm()) };
                            let mut e = Vector6::zeros();
                            e[d] = h;
                            let moved = |s: f64| {
                                let b = update_pose(&base, &(e * s));
                                if is_lead { offset.compose(&b) } else { b.compose(&lead_pose) }
                            };
                            let a = residual(&k, &view, &moved(1.0), &x, &o);
                            let b = residual(&k, &view, &moved(-1.0), &x, &o);
                            if let (Some(a), Some(b)) = (a, b) {
                                cols.push((off + d, (a - b) / (2.0 * h)));
                            }
                        }
                    }
                } else if let Some(off) = lay.view[o.view] {
                    for d in 0..6 {
                        let h = if d < 3 { 1e-6 } else { 1e-6 * (1.0 + view.pose.t.norm()) };
                        let mut e = Vector6::zeros();
                        e[d] = h;
                        let a = residual(&k, &view, &update_pose(&view.pose, &e), &x, &o);
                        let b = residual(&k, &view, &update_pose(&view.pose, &(-e)), &x, &o);
                        if let (Some(a), Some(b)) = (a, b) {
                            cols.push((off + d, (a - b) / (2.0 * h)));
                        }
                    }
                }
                let (coff, idx) = &lay.camera[view.camera];
                for (j, &pid) in idx.iter().enumerate() {
                    let v0 = get_param(&k, pid);
                    let h = if pid == 0 {
                        1e-6 * v0.abs().max(1.0)
                    } else if pid < 3 {
                        1e-4
                    } else {
                        1e-6
                    };
                    let (mut ka, mut kb) = (k, k);
                    set_param(&mut ka, pid, v0 + h);
                    set_param(&mut kb, pid, v0 - h);
                    if let (Some(a), Some(b)) = (residual(&ka, &view, &view.pose, &x, &o), residual(&kb, &view, &view.pose, &x, &o)) {
                        cols.push((coff + j, (a - b) / (2.0 * h)));
                    }
                }
                let mut jp = nalgebra::Matrix2x3::<f64>::zeros();
                if !fixed_point {
                    let h = 1e-6 * (1.0 + x.norm());
                    for d in 0..3 {
                        let mut e = Vector3::zeros();
                        e[d] = h;
                        if let (Some(a), Some(b)) = (residual(&k, &view, &view.pose, &(x + e), &o), residual(&k, &view, &view.pose, &(x - e), &o)) {
                            jp.set_column(d, &((a - b) / (2.0 * h)));
                        }
                    }
                }
                for (ci, jc) in &cols {
                    bc[*ci] -= wt * jc.dot(&r0);
                    for (cj, jd) in &cols {
                        u[(*ci, *cj)] += wt * jc.dot(jd);
                    }
                }
                vp[pi] += jp.transpose() * jp * wt;
                bp[pi] -= jp.transpose() * r0 * wt;
                for (ci, jc) in &cols {
                    let wv = jp.transpose() * jc * wt;
                    match w[pi].iter_mut().find(|e| e.0 == *ci) {
                        Some(e) => e.1 += wv,
                        None => w[pi].push((*ci, wv)),
                    }
                }
            }
        }
        for pr in &p.priors {
            if let Some(x) = p.points.get(pr.point) {
                let s2 = 1.0 / (pr.sigma * pr.sigma).max(1e-12);
                vp[pr.point] += Matrix3::identity() * s2;
                bp[pr.point] -= (x - pr.xyz) * s2;
            }
        }
        for d in &p.distances {
            if let (Some(a), Some(b)) = (p.points.get(d.a).copied(), p.points.get(d.b).copied()) {
                let diff = a - b;
                let len = diff.norm();
                if len < 1e-12 {
                    continue;
                }
                let dir = diff / len;
                let r = len - d.length;
                let s2 = 1.0 / (d.sigma * d.sigma).max(1e-12);
                // each end moves along the line between them, the other end held for this step
                vp[d.a] += dir * dir.transpose() * s2;
                bp[d.a] -= dir * r * s2;
                vp[d.b] += dir * dir.transpose() * s2;
                bp[d.b] += dir * r * s2;
            }
        }
        let mut accepted = false;
        for _ in 0..10 {
            // damped Schur complement
            let mut s = u.clone();
            let mut rhs = bc.clone();
            for i in 0..m {
                s[(i, i)] += lambda * (1.0 + s[(i, i)]) + 1e-12;
            }
            let mut vinv = vec![Matrix3::<f64>::zeros(); n];
            for pi in 0..n {
                if p.fixed_points.get(pi).copied().unwrap_or(false) {
                    continue;
                }
                let mut v = vp[pi];
                for d in 0..3 {
                    v[(d, d)] += lambda * (1.0 + v[(d, d)]) + 1e-12;
                }
                let Some(inv) = v.try_inverse() else { continue };
                vinv[pi] = inv;
                let wl = &w[pi];
                for (ci, wa) in wl {
                    let t = vinv[pi] * wa;
                    rhs[*ci] -= t.dot(&bp[pi]);
                    for (cj, wb) in wl {
                        s[(*ci, *cj)] -= t.dot(wb);
                    }
                }
            }
            let dc = if m == 0 {
                DVector::zeros(0)
            } else {
                match s.cholesky() {
                    Some(c) => c.solve(&rhs),
                    None => {
                        lambda *= 10.0;
                        continue;
                    }
                }
            };
            let mut cand = p.clone();
            for (vi, off) in lay.view.iter().enumerate() {
                if let Some(o) = off {
                    let d = Vector6::new(dc[*o], dc[o + 1], dc[o + 2], dc[o + 3], dc[o + 4], dc[o + 5]);
                    cand.views[vi].pose = update_pose(&p.views[vi].pose, &d);
                }
            }
            for (mi, off) in lay.mount.iter().enumerate() {
                if let Some(o) = off {
                    let d = Vector6::new(dc[*o], dc[o + 1], dc[o + 2], dc[o + 3], dc[o + 4], dc[o + 5]);
                    cand.mounts[mi].offset = update_pose(&p.mounts[mi].offset, &d);
                }
            }
            cand.compose_ties();
            for (ci, (off, idx)) in lay.camera.iter().enumerate() {
                for (j, pid) in idx.iter().enumerate() {
                    let v = get_param(&p.cameras[ci], *pid) + dc[off + j];
                    set_param(&mut cand.cameras[ci], *pid, v);
                }
                cand.cameras[ci] = cand.cameras[ci].sanitized();
            }
            for pi in 0..n {
                if p.fixed_points.get(pi).copied().unwrap_or(false) {
                    continue;
                }
                let mut r = bp[pi];
                for (ci, wa) in &w[pi] {
                    r -= wa * dc[*ci];
                }
                cand.points[pi] = p.points[pi] + vinv[pi] * r;
            }
            if !dc.iter().all(|v| v.is_finite()) || !cand.points.iter().all(|x| x.iter().all(|v| v.is_finite())) {
                lambda *= 10.0;
                continue;
            }
            let c = cand.cost(huber);
            if c < cost {
                let gain = (cost - c) / cost.max(1e-300);
                *p = cand;
                cost = c;
                lambda = (lambda * 0.3).max(1e-12);
                accepted = true;
                if gain < 1e-9 {
                    report.final_rms = p.rms();
                    return report;
                }
                break;
            }
            lambda *= 10.0;
        }
        if !accepted {
            break;
        }
    }
    report.final_rms = p.rms();
    report
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::Rng;
    use weavecraft_core::lens::{Lens, Model};

    /// A synthetic shot: a camera moving along an arc around a cloud of points.
    pub fn scene(views: usize, points: usize, k: Intrinsics, noise: f64, seed: u64) -> (Problem, Vec<Pose>, Vec<Vector3<f64>>) {
        let mut rng = Rng::new(seed);
        let mut f = || (rng.next_u64() % 1_000_000) as f64 / 1_000_000.0;
        let pts: Vec<Vector3<f64>> = (0..points).map(|_| Vector3::new(f() * 4.0 - 2.0, f() * 2.0 - 1.0, f() * 4.0 - 2.0)).collect();
        let poses: Vec<Pose> = (0..views)
            .map(|i| {
                let a = -0.4 + 0.8 * i as f64 / (views.max(2) - 1) as f64;
                let eye = Vector3::new(8.0 * a.sin(), -0.5, -8.0 * a.cos());
                Pose::look_at(eye, Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0))
            })
            .collect();
        let mut obs = Vec::new();
        for (vi, pose) in poses.iter().enumerate() {
            for (pi, x) in pts.iter().enumerate() {
                if let Some((u, v)) = k.project(&pose.apply(x))
                    && (0.0..k.width).contains(&u)
                    && (0.0..k.height).contains(&v)
                {
                    obs.push(Obs { view: vi, point: pi, x: u + (f() - 0.5) * noise, y: v + (f() - 0.5) * noise, weight: 1.0 });
                }
            }
        }
        let views_v = poses.iter().enumerate().map(|(i, p)| View { camera: 0, pose: *p, fixed: i == 0, motion: Motion::default() }).collect();
        (Problem { cameras: vec![k], free: vec![Free::default()], views: views_v, points: pts.clone(), obs, ..Problem::default() }, poses, pts)
    }

    #[test]
    fn perturbed_poses_and_points_settle_back() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1000.0);
        let (mut p, truth, pts) = scene(8, 60, k, 0.0, 1);
        // fix two views so the scale is pinned too
        p.views[1].fixed = true;
        let mut rng = Rng::new(9);
        for v in p.views.iter_mut().skip(2) {
            let d = Vector6::from_fn(|_, _| ((rng.next_u64() % 1000) as f64 / 1000.0 - 0.5) * 0.02);
            v.pose = update_pose(&v.pose, &d);
        }
        for x in p.points.iter_mut() {
            *x += Vector3::new(0.05, -0.03, 0.04);
        }
        let r = bundle_adjust(&mut p, &Options::default());
        assert!(r.initial_rms > 5.0 && r.final_rms < 1e-4, "{r:?}");
        for (v, t) in p.views.iter().zip(&truth) {
            assert!((v.pose.center() - t.center()).norm() < 1e-4);
        }
        assert!((p.points[0] - pts[0]).norm() < 1e-4);
    }

    #[test]
    fn focal_length_and_distortion_are_recovered() {
        let mut k = Intrinsics::pinhole(1280.0, 720.0, 900.0);
        k.lens = Lens { model: Model::BrownConrady, k1: -0.08, k2: 0.01, ..Lens::default() };
        let (mut p, _, _) = scene(10, 120, k, 0.0, 2);
        p.views[1].fixed = true;
        p.cameras[0].focal = 1000.0;
        p.cameras[0].lens = Lens::default();
        p.free = vec![Free { focal: true, k1: true, k2: true, ..Free::default() }];
        let r = bundle_adjust(&mut p, &Options { iterations: 100, ..Options::default() });
        assert!(r.final_rms < 1e-3, "{r:?}");
        assert!((p.cameras[0].focal - 900.0).abs() < 0.5, "{}", p.cameras[0].focal);
        assert!((p.cameras[0].lens.k1 + 0.08).abs() < 1e-3);
    }

    #[test]
    fn a_survey_pins_scale() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1000.0);
        let (mut p, _, pts) = scene(6, 50, k, 0.3, 3);
        // the solve starts at half scale; two surveyed points and a distance fix it
        for x in p.points.iter_mut() {
            *x *= 0.5;
        }
        for v in p.views.iter_mut() {
            v.pose.t *= 0.5;
        }
        p.views[0].fixed = false;
        p.priors = vec![
            PointPrior { point: 0, xyz: pts[0], sigma: 0.001 },
            PointPrior { point: 1, xyz: pts[1], sigma: 0.001 },
            PointPrior { point: 2, xyz: pts[2], sigma: 0.001 },
        ];
        p.distances = vec![Distance { a: 3, b: 4, length: (pts[3] - pts[4]).norm(), sigma: 0.001 }];
        let r = bundle_adjust(&mut p, &Options { iterations: 200, ..Options::default() });
        assert!(r.final_rms < 0.5, "{r:?}");
        // the three survey points fix the frame; the rest carry the 0.3 px noise of six views
        assert!((p.points[10] - pts[10]).norm() < 0.06, "{:?} vs {:?}", p.points[10], pts[10]);
    }

    #[test]
    fn rolling_shutter_motion_moves_the_projection() {
        let mut k = Intrinsics::pinhole(1000.0, 1000.0, 800.0);
        k.rolling_shutter = 1.0;
        let v = View { camera: 0, pose: Pose::identity(), fixed: false, motion: Motion { w: Vector3::zeros(), v: Vector3::new(0.1, 0.0, 0.0) } };
        let p = Problem {
            cameras: vec![k],
            views: vec![v],
            points: vec![Vector3::new(0.0, 0.5, 4.0)],
            obs: vec![Obs { view: 0, point: 0, x: 0.0, y: 999.0, weight: 1.0 }],
            ..Problem::default()
        };
        let (x, _) = p.predict(&p.obs[0]).unwrap();
        // the bottom row is read half a frame late; the camera has moved right, so the point left
        assert!((x - (499.5 - 800.0 * 0.05 / 4.0)).abs() < 1e-6, "{x}");
    }

    #[test]
    fn malformed_problems_are_left_alone() {
        let mut p = Problem { obs: vec![Obs { view: 3, point: 9, x: 0.0, y: 0.0, weight: 1.0 }], points: vec![Vector3::zeros()], ..Problem::default() };
        let r = bundle_adjust(&mut p, &Options::default());
        assert_eq!(r.iterations, 0);
    }
}
