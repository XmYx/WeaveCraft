//! 360° footage in the solve: an equirectangular picture is seen as the six faces of a cube,
//! each a 90° pinhole camera sharing one centre. A track's pixel in the equirectangular frame
//! becomes an observation in the face it falls on, the faces are tied to the front face through
//! known turns (a rig with no baseline, [`crate::solve::Rig`]), and the solved front face is the
//! shot's camera. [`fold`] turns a cube solve back into one view per frame.

use std::collections::BTreeSet;
use std::f64::consts::PI;

use nalgebra::{Matrix3, Vector3};

use crate::camera::{Intrinsics, Pose};
use crate::solve::{Input, Observation, Rig, RigLink, Solution};

/// Faces per frame: front, right, back, left, up, down.
pub const FACES: usize = 6;

/// The direction (camera space: +Z forward, +X right, +Y down) of an equirectangular pixel in
/// a `w`×`h` picture; the middle of the picture looks forward.
pub fn direction(u: f64, v: f64, w: f64, h: f64) -> Vector3<f64> {
    let lon = (u + 0.5) / w.max(1.0) * 2.0 * PI - PI;
    let lat = PI * 0.5 - (v + 0.5) / h.max(1.0) * PI;
    Vector3::new(lat.cos() * lon.sin(), -lat.sin(), lat.cos() * lon.cos())
}

/// The equirectangular pixel a camera-space direction falls on, or `None` for a zero or
/// non-finite direction.
pub fn pixel(d: &Vector3<f64>, w: f64, h: f64) -> Option<(f64, f64)> {
    let n = d.try_normalize(1e-12)?;
    if !n.iter().all(|x| x.is_finite()) {
        return None;
    }
    let lon = n.x.atan2(n.z);
    let lat = (-n.y).clamp(-1.0, 1.0).asin();
    Some(((lon + PI) / (2.0 * PI) * w - 0.5, (PI * 0.5 - lat) / PI * h - 0.5))
}

/// Front camera space to face `k`'s camera space.
pub fn face_turn(k: usize) -> Matrix3<f64> {
    // each face's forward and down, in front camera space
    let (z, down) = match k {
        1 => (Vector3::x(), Vector3::y()),
        2 => (-Vector3::z(), Vector3::y()),
        3 => (-Vector3::x(), Vector3::y()),
        4 => (-Vector3::y(), Vector3::z()),
        5 => (Vector3::y(), -Vector3::z()),
        _ => (Vector3::z(), Vector3::y()),
    };
    let x = down.cross(&z);
    let y = z.cross(&x);
    Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()])
}

/// The pinhole camera of one face for an equirectangular picture `w` wide: a square a quarter
/// of the width, 90° across, with no distortion.
pub fn face_camera(w: f64) -> Intrinsics {
    let side = (w / 4.0).round().clamp(16.0, 8192.0);
    let mut k = Intrinsics::pinhole(side, side, side * 0.5);
    k.lens = weavecraft_core::lens::Lens::default();
    k
}

/// The face a direction falls on and its pixel there.
pub fn on_face(d: &Vector3<f64>, k: &Intrinsics) -> Option<(usize, f64, f64)> {
    let best = (0..FACES).map(|f| (f, face_turn(f) * d)).max_by(|a, b| a.1.z.total_cmp(&b.1.z))?;
    let (u, v) = k.project(&best.1)?;
    Some((best.0, u, v))
}

/// The cube solve of an equirectangular shot `w`×`h` from observations in its pixels (view =
/// frame): every observation moves to its face's view (`frame * 6 + face`), every face is tied
/// to the front face of its frame through its known turn, and the face cameras' intrinsics are
/// held. The rest of `base` (options, survey) is kept.
pub fn cube_input(base: &Input, w: f64, h: f64) -> Input {
    let k = face_camera(w);
    let mut obs = Vec::with_capacity(base.obs.len());
    let mut frames = 0u32;
    for o in &base.obs {
        let Some(view) = o.view.checked_mul(FACES as u32) else { continue };
        let d = direction(o.x, o.y, w, h);
        if let Some((face, x, y)) = on_face(&d, &k) {
            obs.push(Observation { track: o.track, view: view + face as u32, x, y });
            frames = frames.max(o.view + 1);
        }
    }
    let mut rig = Rig { mounts: (1..FACES).map(|f| Some(Pose { r: face_turn(f), t: Vector3::zeros() })).collect(), links: Vec::new() };
    for frame in 0..frames {
        let lead = frame * FACES as u32;
        for face in 1..FACES {
            rig.links.push(RigLink { view: lead + face as u32, lead, mount: face - 1 });
        }
    }
    let mut options = base.options;
    options.refine_focal = false;
    options.refine_principal = false;
    options.refine_aspect = false;
    options.refine_distortion = false;
    Input { cameras: vec![k], view_camera: Vec::new(), obs, options, survey: base.survey.clone(), distances: base.distances.clone(), rig }
}

/// One view per frame from a cube solve: the front face's pose (a frame whose front face went
/// unsolved takes it from any solved face), errors per frame over its faces.
pub fn fold(sol: &Solution) -> Solution {
    let frames = sol.poses.len().div_ceil(FACES);
    let mut poses = Vec::with_capacity(frames);
    let mut view_error = Vec::with_capacity(frames);
    for f in 0..frames {
        let front = (0..FACES).find_map(|face| {
            let p = sol.poses.get(f * FACES + face).copied().flatten()?;
            // face pose = turn ∘ front pose
            Some(Pose { r: face_turn(face).transpose(), t: Vector3::zeros() }.compose(&p))
        });
        poses.push(front);
        let errs: Vec<f64> = (0..FACES).filter_map(|face| sol.view_error.get(f * FACES + face).copied()).filter(|e| *e > 0.0).collect();
        view_error.push(if errs.is_empty() { 0.0 } else { errs.iter().sum::<f64>() / errs.len() as f64 });
    }
    let keyframes: BTreeSet<usize> = sol.keyframes.iter().map(|k| k / FACES).collect();
    Solution {
        cameras: sol.cameras.clone(),
        view_camera: vec![0; frames],
        poses,
        motion: vec![crate::ba::Motion::default(); frames],
        points: sol.points.clone(),
        track_error: sol.track_error.clone(),
        view_error,
        rms: sol.rms,
        keyframes: keyframes.into_iter().collect(),
        rejected: sol.rejected.iter().map(|(t, v)| (*t, *v / FACES as u32)).collect(),
        mounts: Vec::new(),
    }
}

/// Where a solved point shows in the equirectangular frame of a camera at `pose`.
pub fn project(pose: &Pose, x: &Vector3<f64>, w: f64, h: f64) -> Option<(f64, f64)> {
    pixel(&pose.apply(x), w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solve::solve;

    #[test]
    fn a_direction_survives_the_round_trip_through_the_picture_and_the_faces() {
        let k = face_camera(2048.0);
        for (u, v) in [(10.0, 500.0), (1024.0, 512.0), (1700.0, 30.0), (300.0, 1000.0)] {
            let d = direction(u, v, 2048.0, 1024.0);
            let (pu, pv) = pixel(&d, 2048.0, 1024.0).unwrap();
            assert!((pu - u).abs() < 1e-6 && (pv - v).abs() < 1e-6);
            let (face, x, y) = on_face(&d, &k).unwrap();
            assert!((-1.0..=k.width).contains(&x) && (-1.0..=k.height).contains(&y), "{face} {x} {y}");
            let back = face_turn(face).transpose() * Vector3::new((x - k.cx) / k.focal, (y - k.cy) / k.focal, 1.0);
            assert!((back.normalize() - d).norm() < 1e-9);
        }
    }

    #[test]
    fn a_360_shot_solves_with_points_all_around() {
        // a camera walking through a room of points on every side, seen only as an
        // equirectangular picture
        let (w, h) = (2048.0, 1024.0);
        let mut seed = 7u64;
        let mut f = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1_000_000) as f64 / 1_000_000.0
        };
        let pts: Vec<Vector3<f64>> = (0..400)
            .map(|_| {
                let d = Vector3::new(f() - 0.5, f() - 0.5, f() - 0.5).normalize();
                d * (4.0 + 3.0 * f())
            })
            .collect();
        let poses: Vec<Pose> =
            (0..16).map(|i| Pose::from_axis_angle(Vector3::new(0.0, 0.02 * i as f64, 0.0), Vector3::new(-0.08 * i as f64, 0.01 * i as f64, 0.0))).collect();
        let mut base = Input::default();
        for (v, p) in poses.iter().enumerate() {
            for (t, x) in pts.iter().enumerate() {
                if let Some((u, vv)) = project(p, x, w, h) {
                    base.obs.push(Observation { track: t as u32, view: v as u32, x: u, y: vv });
                }
            }
        }
        let input = cube_input(&base, w, h);
        assert_eq!(input.obs.iter().map(|o| o.view % FACES as u32).collect::<BTreeSet<_>>().len(), FACES, "every face sees tracks");
        let sol = fold(&solve(&input).unwrap());
        assert_eq!(sol.poses.iter().filter(|p| p.is_some()).count(), 16);
        // up to scale, the turn between the ends matches
        let (a, b) = (sol.poses[0].unwrap(), sol.poses[15].unwrap());
        let turn = (b.r * a.r.transpose()).trace();
        let truth = (poses[15].r * poses[0].r.transpose()).trace();
        assert!((turn - truth).abs() < 1e-3, "{turn} vs {truth}");
        assert!(sol.rms < 1.0, "{}", sol.rms);
        // and the path: the camera's steps keep their lengths relative to each other
        let raw = solve(&input).unwrap();
        let c: Vec<Vector3<f64>> = sol.poses.iter().map(|p| p.unwrap().center()).collect();
        let truth: Vec<Vector3<f64>> = poses.iter().map(Pose::center).collect();
        let (whole, whole_t) = ((c[15] - c[0]).norm(), (truth[15] - truth[0]).norm());
        let (half, half_t) = ((c[8] - c[0]).norm(), (truth[8] - truth[0]).norm());
        let faces: Vec<usize> = (0..FACES).map(|f| raw.poses.iter().skip(f).step_by(FACES).filter(|p| p.is_some()).count()).collect();
        assert!(
            whole > 1e-6 && (half / whole - half_t / whole_t).abs() < 0.02,
            "path {half}/{whole} vs {half_t}/{whole_t}; centres {c:?}; faces solved {faces:?}; rejected {}; points {}",
            raw.rejected.len(),
            raw.points.len()
        );
    }
}
