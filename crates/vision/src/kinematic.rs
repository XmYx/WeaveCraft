//! Articulated-object solving: a kinematic chain (a root with six degrees of freedom and
//! revolute or ball joints below it) fitted to 2D tracks on its parts in a solved camera.
//!
//! Each frame is a small Levenberg–Marquardt problem over the root pose and the joint angles,
//! started from the previous frame's answer, so editing the chain or a track re-solves one frame
//! in well under a frame's time: the live preview simply calls [`solve_frame`] again.

use std::collections::BTreeMap;

use nalgebra::{DMatrix, DVector, Vector3};

use crate::camera::{Intrinsics, Pose, rotation};

/// How a joint may turn relative to its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    /// About one axis (in the parent's frame), within limits (radians).
    Revolute { axis: [f64; 3], min: f64, max: f64 },
    /// Any rotation (three angles, as an axis-angle vector).
    Ball,
    /// Rigidly attached.
    Fixed,
}

impl JointKind {
    fn dof(&self) -> usize {
        match self {
            JointKind::Revolute { .. } => 1,
            JointKind::Ball => 3,
            JointKind::Fixed => 0,
        }
    }
}

/// One joint: its parent (`None` for the root's own frame) and its position in the parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joint {
    pub parent: Option<usize>,
    pub offset: [f64; 3],
    pub kind: JointKind,
}

/// A chain of joints; parents come before their children.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chain {
    pub joints: Vec<Joint>,
}

/// A tracked point fixed on a joint's part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub joint: usize,
    pub local: [f64; 3],
    pub track: u32,
}

/// A chain's state: the root's object-to-world pose and every joint's angles, in joint order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Posture {
    /// Root rotation (axis-angle) and translation.
    pub root: [f64; 6],
    pub angles: Vec<f64>,
}

impl Chain {
    /// True when every parent comes before its child.
    pub fn valid(&self) -> bool {
        self.joints.iter().enumerate().all(|(i, j)| j.parent.is_none_or(|p| p < i)) && self.joints.len() <= 256
    }

    /// Angles in the chain's state vector.
    pub fn dof(&self) -> usize {
        self.joints.iter().map(|j| j.kind.dof()).sum()
    }

    /// A rest posture.
    pub fn rest(&self) -> Posture {
        Posture { root: [0.0; 6], angles: vec![0.0; self.dof()] }
    }

    /// Each joint's frame in world space (as a pose mapping joint-local points to world).
    pub fn forward(&self, p: &Posture) -> Vec<Pose> {
        let root = Pose::from_axis_angle(Vector3::new(p.root[0], p.root[1], p.root[2]), Vector3::new(p.root[3], p.root[4], p.root[5]));
        let mut out: Vec<Pose> = Vec::with_capacity(self.joints.len());
        let mut a = 0;
        for j in &self.joints {
            let parent = j.parent.and_then(|i| out.get(i).copied()).unwrap_or(root);
            let local_r = match j.kind {
                JointKind::Revolute { axis, min, max } => {
                    let ang = p.angles.get(a).copied().unwrap_or(0.0).clamp(min.min(max), max.max(min));
                    a += 1;
                    let ax = Vector3::from(axis).try_normalize(1e-12).unwrap_or(Vector3::z());
                    rotation(ax * ang)
                }
                JointKind::Ball => {
                    let v = Vector3::new(
                        p.angles.get(a).copied().unwrap_or(0.0),
                        p.angles.get(a + 1).copied().unwrap_or(0.0),
                        p.angles.get(a + 2).copied().unwrap_or(0.0),
                    );
                    a += 3;
                    rotation(v)
                }
                JointKind::Fixed => nalgebra::Matrix3::identity(),
            };
            let local = Pose { r: local_r, t: Vector3::from(j.offset) };
            out.push(parent.compose(&local));
        }
        out
    }

    /// World positions of the markers.
    pub fn markers(&self, p: &Posture, markers: &[Marker]) -> Vec<Option<Vector3<f64>>> {
        let frames = self.forward(p);
        markers.iter().map(|m| frames.get(m.joint).map(|f| f.apply(&Vector3::from(m.local)))).collect()
    }
}

/// Fits the chain to one frame's tracks (`track → pixel`) seen by a camera with pose `camera`,
/// starting from `start`. Returns the posture and the RMS error in pixels.
pub fn solve_frame(chain: &Chain, markers: &[Marker], seen: &BTreeMap<u32, (f64, f64)>, k: &Intrinsics, camera: &Pose, start: &Posture) -> (Posture, f64) {
    let n = 6 + chain.dof();
    let mut x: Vec<f64> = start.root.iter().copied().chain(start.angles.iter().copied()).collect();
    x.resize(n, 0.0);
    if !chain.valid() || markers.is_empty() {
        return (start.clone(), f64::INFINITY);
    }
    let used: Vec<(&Marker, (f64, f64))> = markers.iter().take(4096).filter_map(|m| seen.get(&m.track).map(|p| (m, *p))).collect();
    let posture = |x: &[f64]| Posture { root: [x[0], x[1], x[2], x[3], x[4], x[5]], angles: x[6..].to_vec() };
    let residuals = |x: &[f64]| -> Vec<f64> {
        let p = posture(x);
        let frames = chain.forward(&p);
        let mut r = Vec::with_capacity(used.len() * 2 + n);
        for (m, obs) in &used {
            let w = frames.get(m.joint).map(|f| f.apply(&Vector3::from(m.local)));
            match w.and_then(|w| k.project(&camera.apply(&w))) {
                Some((u, v)) => {
                    r.push(u - obs.0);
                    r.push(v - obs.1);
                }
                None => {
                    r.push(1e3);
                    r.push(1e3);
                }
            }
        }
        // a weak pull towards the start keeps unobserved joints still
        for (i, xi) in x.iter().enumerate() {
            let s = if i < 6 { start.root[i] } else { start.angles.get(i - 6).copied().unwrap_or(0.0) };
            r.push((xi - s) * 1e-2);
        }
        r
    };
    let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
    let mut r = residuals(&x);
    let mut c = cost(&r);
    let mut lambda = 1e-3;
    for _ in 0..50 {
        let m = r.len();
        let mut j = DMatrix::<f64>::zeros(m, n);
        for d in 0..n {
            let h = 1e-6 * (1.0 + x[d].abs());
            let mut xp = x.clone();
            xp[d] += h;
            let mut xm = x.clone();
            xm[d] -= h;
            let (rp, rm) = (residuals(&xp), residuals(&xm));
            for i in 0..m {
                j[(i, d)] = (rp[i] - rm[i]) / (2.0 * h);
            }
        }
        let jt = j.transpose();
        let jtj = &jt * &j;
        let g = &jt * DVector::from_column_slice(&r);
        let mut improved = false;
        for _ in 0..8 {
            let mut a = jtj.clone();
            for d in 0..n {
                a[(d, d)] += lambda * (1.0 + a[(d, d)]);
            }
            let Some(step) = a.cholesky().map(|ch| ch.solve(&(-&g))) else {
                lambda *= 10.0;
                continue;
            };
            let cand: Vec<f64> = x.iter().zip(step.iter()).map(|(a, b)| a + b).collect();
            let rc = residuals(&cand);
            let cc = cost(&rc);
            if cc < c && cc.is_finite() {
                x = cand;
                r = rc;
                let gain = (c - cc) / c.max(1e-300);
                c = cc;
                lambda = (lambda * 0.3).max(1e-12);
                improved = gain > 1e-12;
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            break;
        }
    }
    let obs_r = &r[..used.len() * 2];
    let rms = if used.is_empty() { f64::INFINITY } else { (obs_r.iter().map(|v| v * v).sum::<f64>() / used.len() as f64).sqrt() };
    (posture(&x), rms)
}

/// Solves every frame in turn, each starting from the one before.
pub fn solve_shot(
    chain: &Chain,
    markers: &[Marker],
    frames: &[BTreeMap<u32, (f64, f64)>],
    k: &Intrinsics,
    cameras: &[Pose],
    start: &Posture,
) -> Vec<(Posture, f64)> {
    let mut cur = start.clone();
    let mut out = Vec::with_capacity(frames.len());
    for (f, seen) in frames.iter().enumerate().take(crate::limits::MAX_VIEWS) {
        let cam = cameras.get(f).copied().unwrap_or_default();
        let (p, e) = solve_frame(chain, markers, seen, k, &cam, &cur);
        cur = p.clone();
        out.push((p, e));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-link arm on a base (the root, with markers of its own): the shoulder turns about
    /// Y, the elbow about Z. A joint turning about the root's own origin would duplicate the
    /// root's rotation, so the base is fixed to the root.
    fn arm() -> (Chain, Vec<Marker>) {
        let chain = Chain {
            joints: vec![
                Joint { parent: None, offset: [0.0; 3], kind: JointKind::Fixed },
                Joint { parent: Some(0), offset: [0.5, 0.0, 0.0], kind: JointKind::Revolute { axis: [0.0, 1.0, 0.0], min: -3.0, max: 3.0 } },
                Joint { parent: Some(1), offset: [1.0, 0.0, 0.0], kind: JointKind::Revolute { axis: [0.0, 0.0, 1.0], min: -2.0, max: 2.0 } },
            ],
        };
        let mut markers = Vec::new();
        let mut t = 0;
        for (joint, pts) in [
            (0usize, [[-0.3, 0.2, 0.0], [0.3, -0.2, 0.1], [0.0, 0.3, -0.2], [0.2, 0.1, 0.2]]),
            (1, [[0.3, 0.1, 0.0], [0.7, -0.1, 0.0], [0.5, 0.0, 0.2], [0.2, 0.0, -0.2]]),
            (2, [[0.3, 0.1, 0.0], [0.6, -0.1, 0.0], [0.9, 0.0, 0.2], [0.5, 0.0, -0.2]]),
        ] {
            for p in pts {
                markers.push(Marker { joint, local: p, track: t });
                t += 1;
            }
        }
        (chain, markers)
    }

    #[test]
    fn an_arm_is_followed_through_a_motion() {
        let (chain, markers) = arm();
        let k = Intrinsics::pinhole(1280.0, 720.0, 1000.0);
        let cam = Pose::look_at(Vector3::new(2.0, -1.5, -5.0), Vector3::new(0.8, 0.0, 0.0), Vector3::new(0.0, -1.0, 0.0));
        let truth: Vec<Posture> = (0..10).map(|f| Posture { root: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0], angles: vec![0.05 * f as f64, -0.1 * f as f64] }).collect();
        let frames: Vec<BTreeMap<u32, (f64, f64)>> = truth
            .iter()
            .map(|p| {
                chain.markers(p, &markers).iter().zip(&markers).filter_map(|(w, m)| w.and_then(|w| k.project(&cam.apply(&w))).map(|px| (m.track, px))).collect()
            })
            .collect();
        let out = solve_shot(&chain, &markers, &frames, &k, &[cam; 10], &chain.rest());
        let (last, rms) = &out[9];
        assert!(*rms < 1e-3, "{rms}");
        assert!((last.angles[0] - 0.45).abs() < 1e-3 && (last.angles[1] + 0.9).abs() < 1e-3, "{last:?}");
    }

    #[test]
    fn bad_chains_and_empty_frames_are_safe() {
        let bad = Chain { joints: vec![Joint { parent: Some(3), offset: [0.0; 3], kind: JointKind::Ball }] };
        assert!(!bad.valid());
        let k = Intrinsics::pinhole(100.0, 100.0, 100.0);
        let (_, e) = solve_frame(&bad, &[], &BTreeMap::new(), &k, &Pose::identity(), &bad.rest());
        assert!(e.is_infinite());
        let (chain, markers) = arm();
        let (p, e) = solve_frame(&chain, &markers, &BTreeMap::new(), &k, &Pose::identity(), &chain.rest());
        assert!(e.is_infinite() && p.angles.iter().all(|a| a.is_finite()));
    }
}
