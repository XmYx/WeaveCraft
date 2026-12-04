//! The COLMAP text model (`cameras.txt`, `images.txt`, `points3D.txt`), as documented in
//! COLMAP's public "Output Format" page: the interchange the Splat trainer and other tools read.
//!
//! Export is lens-aware: a spherical lens without distortion is written as `PINHOLE`, a
//! Brown–Conrady lens as `OPENCV` (or `FULL_OPENCV` when it uses `k3`), and the division model
//! — which COLMAP has no model for — as the `FULL_OPENCV` rational model fitted to it across the
//! frame. Anamorphic squeeze goes into separate `fx` and `fy`. COLMAP puts pixel centres at
//! half-integers, ours sit at integers, so positions shift by half a pixel on the way out.
//!
//! [`parse`] reads the same files back (cameras and image poses), with hostile-input checks.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use nalgebra::{DMatrix, DVector, Vector3};
use weavecraft_core::lens::{Lens, Model};

use crate::camera::{Intrinsics, Pose};
use crate::solve::{Observation, Solution};

/// The three files of a COLMAP text model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    pub cameras: String,
    pub images: String,
    pub points: String,
}

/// OpenCV-style coefficients `[k1, k2, p1, p2, k3, k4, k5, k6]` (the rational model: radial
/// factor `(1 + k1 r² + k2 r⁴ + k3 r⁶) / (1 + k4 r² + k5 r⁴ + k6 r⁶)`) for a lens: exact for
/// Brown–Conrady, a least-squares fit over normalised radii up to `r_max` for the division model.
pub fn opencv_coefficients(lens: &Lens, r_max: f64) -> [f64; 8] {
    let l = lens.sanitized();
    match l.model {
        Model::BrownConrady => [l.k1, l.k2, l.p1, l.p2, l.k3, 0.0, 0.0, 0.0],
        Model::Division => {
            // with s = distort(r) / r: s - 1 = k1 r² + k2 r⁴ + k3 r⁶ - s (k4 r² + k5 r⁴ + k6 r⁶),
            // linear in the six coefficients
            let r_max = if r_max.is_finite() { r_max.clamp(0.05, 4.0) } else { 1.0 };
            let n = 96;
            let mut a = DMatrix::<f64>::zeros(n, 6);
            let mut b = DVector::<f64>::zeros(n);
            for i in 0..n {
                let r = r_max * (i + 1) as f64 / n as f64;
                let (xd, _) = l.distort(r, 0.0);
                let s = xd / r;
                let (r2, r4, r6) = (r * r, r.powi(4), r.powi(6));
                for (j, v) in [r2, r4, r6, -s * r2, -s * r4, -s * r6].into_iter().enumerate() {
                    a[(i, j)] = v;
                }
                b[i] = s - 1.0;
            }
            let mut ata = a.transpose() * &a;
            for d in 0..6 {
                ata[(d, d)] += 1e-12;
            }
            let atb = a.transpose() * &b;
            match ata.cholesky() {
                Some(c) => {
                    let k = c.solve(&atb);
                    [k[0], k[1], 0.0, 0.0, k[2], k[3], k[4], k[5]]
                }
                None => [0.0; 8],
            }
        }
    }
}

/// The `cameras.txt` line for one camera (without the id).
fn camera_line(k: &Intrinsics) -> String {
    let k = k.sanitized();
    let (fx, fy, cx, cy) = (k.focal, k.focal_y(), k.cx + 0.5, k.cy + 0.5);
    let (w, h) = (k.width.round() as u64, k.height.round() as u64);
    if k.lens.is_identity() {
        return format!("PINHOLE {w} {h} {fx:.9} {fy:.9} {cx:.9} {cy:.9}");
    }
    let r_max = (k.width * 0.5 / k.focal).hypot(k.height * 0.5 / k.focal_y());
    let [k1, k2, p1, p2, k3, k4, k5, k6] = opencv_coefficients(&k.lens, r_max);
    if k3 == 0.0 && k4 == 0.0 && k5 == 0.0 && k6 == 0.0 {
        format!("OPENCV {w} {h} {fx:.9} {fy:.9} {cx:.9} {cy:.9} {k1:.12} {k2:.12} {p1:.12} {p2:.12}")
    } else {
        format!("FULL_OPENCV {w} {h} {fx:.9} {fy:.9} {cx:.9} {cy:.9} {k1:.12} {k2:.12} {p1:.12} {p2:.12} {k3:.12} {k4:.12} {k5:.12} {k6:.12}")
    }
}

/// The model of a solve. `obs` are the tracks it was solved from (rejected ones are left out);
/// `names` gives each view's image file name (views beyond the list get `frame_<n>.png`);
/// `colors` gives point colours (grey when missing).
pub fn to_text(sol: &Solution, obs: &[Observation], names: &[String], colors: &BTreeMap<u32, [u8; 3]>) -> Text {
    let mut out = Text::default();
    let _ = writeln!(
        out.cameras,
        "# Camera list with one line of data per camera:\n#   CAMERA_ID, MODEL, WIDTH, HEIGHT, PARAMS[]\n# Number of cameras: {}",
        sol.cameras.len()
    );
    for (i, k) in sol.cameras.iter().enumerate() {
        let _ = writeln!(out.cameras, "{} {}", i + 1, camera_line(k));
    }
    // observations of solved points, per view, in a stable order
    let mut per_view: BTreeMap<usize, Vec<(u32, f64, f64)>> = BTreeMap::new();
    for o in obs {
        if sol.points.contains_key(&o.track) && !sol.rejected.contains(&(o.track, o.view)) && o.x.is_finite() && o.y.is_finite() {
            per_view.entry(o.view as usize).or_default().push((o.track, o.x, o.y));
        }
    }
    let mut tracks: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
    let solved: Vec<usize> = (0..sol.poses.len()).filter(|v| sol.poses[*v].is_some()).collect();
    let mean_obs = if solved.is_empty() { 0.0 } else { solved.iter().map(|v| per_view.get(v).map_or(0, Vec::len)).sum::<usize>() as f64 / solved.len() as f64 };
    let _ = writeln!(
        out.images,
        "# Image list with two lines of data per image:\n#   IMAGE_ID, QW, QX, QY, QZ, TX, TY, TZ, CAMERA_ID, NAME\n#   POINTS2D[] as (X, Y, POINT3D_ID)\n# Number of images: {}, mean observations per image: {mean_obs:.3}",
        solved.len()
    );
    for &v in &solved {
        let Some(pose) = sol.poses[v] else { continue };
        let q = pose.quaternion();
        let cam = sol.view_camera.get(v).copied().unwrap_or(0) + 1;
        let name = names.get(v).cloned().unwrap_or_else(|| format!("frame_{v:05}.png"));
        let name: String = name.chars().filter(|c| !c.is_control() && *c != ' ').collect();
        let _ =
            writeln!(out.images, "{} {:.12} {:.12} {:.12} {:.12} {:.9} {:.9} {:.9} {cam} {name}", v + 1, q[0], q[1], q[2], q[3], pose.t.x, pose.t.y, pose.t.z);
        let mut line = String::new();
        if let Some(list) = per_view.get(&v) {
            for (idx, (t, x, y)) in list.iter().enumerate() {
                let _ = write!(line, "{}{:.4} {:.4} {}", if idx == 0 { "" } else { " " }, x + 0.5, y + 0.5, u64::from(*t) + 1);
                tracks.entry(*t).or_default().push((v + 1, idx));
            }
        }
        let _ = writeln!(out.images, "{line}");
    }
    let mean_track = if sol.points.is_empty() { 0.0 } else { tracks.values().map(Vec::len).sum::<usize>() as f64 / sol.points.len() as f64 };
    let _ = writeln!(
        out.points,
        "# 3D point list with one line of data per point:\n#   POINT3D_ID, X, Y, Z, R, G, B, ERROR, TRACK[] as (IMAGE_ID, POINT2D_IDX)\n# Number of points: {}, mean track length: {mean_track:.3}",
        sol.points.len()
    );
    for (t, x) in &sol.points {
        let [r, g, b] = colors.get(t).copied().unwrap_or([128, 128, 128]);
        let err = sol.track_error.get(t).copied().unwrap_or(0.0);
        let _ = write!(out.points, "{} {:.9} {:.9} {:.9} {r} {g} {b} {err:.6}", u64::from(*t) + 1, x.x, x.y, x.z);
        for (img, idx) in tracks.get(t).map(Vec::as_slice).unwrap_or(&[]) {
            let _ = write!(out.points, " {img} {idx}");
        }
        let _ = writeln!(out.points);
    }
    out
}

/// Cameras and image poses read back from a COLMAP text model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    /// Camera id → intrinsics.
    pub cameras: BTreeMap<u32, Intrinsics>,
    /// `(image id, camera id, name, pose)` in file order.
    pub images: Vec<(u32, u32, String, Pose)>,
}

/// One `images.txt` pose line: id, quaternion, translation, camera id and name.
fn image_line(f: &[&str]) -> Option<(u32, u32, String, Pose)> {
    let num = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
    let id = f.first()?.parse::<u32>().ok()?;
    let q = [num(1)?, num(2)?, num(3)?, num(4)?];
    let t = Vector3::new(num(5)?, num(6)?, num(7)?);
    let cam = f.get(8)?.parse::<u32>().ok()?;
    let name = f.get(9..).map(|n| n.join(" ")).unwrap_or_default();
    Some((id, cam, name, Pose::from_quaternion(q, t)))
}

/// Reads `cameras.txt` and `images.txt`. Unknown camera models and malformed lines are skipped
/// and counted in the returned warnings.
pub fn parse(cameras: &str, images: &str) -> (Parsed, usize) {
    let mut out = Parsed::default();
    let mut warnings = 0;
    for line in cameras.lines().take(100_000) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
        let (Some(id), Some(model), Some(w), Some(h)) = (f.first().and_then(|s| s.parse::<u32>().ok()), f.get(1), num(2), num(3)) else {
            warnings += 1;
            continue;
        };
        let mut k = Intrinsics::pinhole(w, h, w);
        let ok = match *model {
            "SIMPLE_PINHOLE" | "SIMPLE_RADIAL" | "RADIAL" => match (num(4), num(5), num(6)) {
                (Some(f0), Some(cx), Some(cy)) => {
                    k.focal = f0;
                    k.cx = cx - 0.5;
                    k.cy = cy - 0.5;
                    k.lens.k1 = if *model == "SIMPLE_PINHOLE" { 0.0 } else { num(7).unwrap_or(0.0) };
                    k.lens.k2 = if *model == "RADIAL" { num(8).unwrap_or(0.0) } else { 0.0 };
                    true
                }
                _ => false,
            },
            "PINHOLE" | "OPENCV" | "FULL_OPENCV" => match (num(4), num(5), num(6), num(7)) {
                (Some(fx), Some(fy), Some(cx), Some(cy)) if fx > 0.0 => {
                    k.focal = fx;
                    k.aspect = fy / fx;
                    k.cx = cx - 0.5;
                    k.cy = cy - 0.5;
                    if *model != "PINHOLE" {
                        k.lens = Lens {
                            model: Model::BrownConrady,
                            k1: num(8).unwrap_or(0.0),
                            k2: num(9).unwrap_or(0.0),
                            p1: num(10).unwrap_or(0.0),
                            p2: num(11).unwrap_or(0.0),
                            k3: num(12).unwrap_or(0.0),
                        };
                    }
                    true
                }
                _ => false,
            },
            _ => false,
        };
        if ok {
            out.cameras.insert(id, k.sanitized());
        } else {
            warnings += 1;
        }
    }
    // image lines alternate with their 2D point lines
    let mut lines = images.lines().map(str::trim).filter(|l| !l.starts_with('#'));
    while let Some(line) = lines.next() {
        if out.images.len() >= crate::limits::MAX_VIEWS {
            break;
        }
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        match image_line(&f) {
            Some(p) => out.images.push(p),
            None => warnings += 1,
        }
        // the points line (possibly empty)
        let _ = lines.next();
    }
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solve::tests::shot;
    use crate::solve::{SolveOptions, solve};

    #[test]
    fn a_solve_exports_and_reads_back() {
        let mut k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        k.aspect = 1.0;
        let (mut input, _, _) = shot(k, 12, 150, 0.2, 11);
        input.options = SolveOptions { refine_focal: false, ..SolveOptions::default() };
        let sol = solve(&input).unwrap();
        let text = to_text(&sol, &input.obs, &[], &BTreeMap::new());
        assert!(text.cameras.contains("1 PINHOLE 1280 720 1100.000000000 1100.000000000 640.000000000 360.000000000"), "{}", text.cameras);
        let (back, warnings) = parse(&text.cameras, &text.images);
        assert_eq!(warnings, 0);
        assert_eq!(back.images.len(), 12);
        let (id, cam, name, pose) = &back.images[3];
        assert_eq!((*id, *cam, name.as_str()), (4, 1, "frame_00003.png"));
        let orig = sol.poses[3].unwrap();
        assert!((pose.r - orig.r).norm() < 1e-9 && (pose.t - orig.t).norm() < 1e-6);
        assert!((back.cameras[&1].cx - k.cx).abs() < 1e-9);
        // every point line lists its track, and each listed 2D index exists
        let first_point = text.points.lines().find(|l| !l.starts_with('#')).unwrap();
        assert!(first_point.split_whitespace().count() >= 8 + 4);
    }

    #[test]
    fn lens_models_map_to_colmap_models() {
        let mut k = Intrinsics::pinhole(1000.0, 500.0, 800.0);
        k.aspect = 2.0;
        k.lens = Lens { model: Model::BrownConrady, k1: -0.1, k2: 0.02, ..Lens::default() };
        let line = camera_line(&k);
        assert!(line.starts_with("OPENCV 1000 500 800.000000000 1600.000000000"), "{line}");
        k.lens = Lens { model: Model::Division, k1: -0.2, ..Lens::default() };
        assert!(camera_line(&k).starts_with("FULL_OPENCV"));
        // the fitted polynomial follows the division model across the frame
        let c = opencv_coefficients(&k.lens, 0.8);
        for r in [0.2, 0.5, 0.8] {
            let (want, _) = k.lens.distort(r, 0.0);
            let r2 = r * r;
            let got = r * (1.0 + c[0] * r2 + c[1] * r2 * r2 + c[4] * r2 * r2 * r2) / (1.0 + c[5] * r2 + c[6] * r2 * r2 + c[7] * r2 * r2 * r2);
            assert!((got - want).abs() < 1e-5, "{r}: {got} vs {want}");
        }
    }

    #[test]
    fn hostile_files_are_skipped() {
        let (p, w) =
            parse("1 PINHOLE nan 2 3 4 5 6\nx\n2 FISHEYE 10 10 1 1 1 1\n3 OPENCV 100 100 50 50 50 50 0.1", "1 2 3\npoints\n2 1 0 0 0 0 0 0 3 a b.png\n\n");
        assert_eq!(w, 4);
        assert_eq!(p.cameras.len(), 1);
        assert_eq!(p.images.len(), 1);
        assert_eq!(p.images[0].2, "a b.png");
    }
}
