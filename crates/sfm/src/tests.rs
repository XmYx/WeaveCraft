//! Tests on synthetic scenes: procedurally textured images for the features, and small
//! ray-cast renders for the whole run through the solver.

use nalgebra::{Matrix3, Vector3};
use weavecraft_vision::Pose;

use crate::features::{FeatureOptions, detect_and_describe};
use crate::matching::match_descriptors;
use crate::rng::SplitMix64;
use crate::{GrayImage, Options, Preset, Progress, SfmError, reconstruct, select_frames};

type Vec3 = [f64; 3];

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// Hash of a lattice point to `0..1`.
fn hash3(x: i64, y: i64, z: i64) -> f64 {
    let h = (x as u64).wrapping_mul(73_856_093) ^ (y as u64).wrapping_mul(19_349_663) ^ (z as u64).wrapping_mul(83_492_791);
    SplitMix64::new(h).next_f64()
}

/// Smooth 3D value noise in `0..1`.
fn value_noise(x: f64, y: f64, z: f64) -> f64 {
    let (x0, y0, z0) = (x.floor(), y.floor(), z.floor());
    let s = |t: f64| t * t * (3.0 - 2.0 * t);
    let (sx, sy, sz) = (s(x - x0), s(y - y0), s(z - z0));
    let (xi, yi, zi) = (x0 as i64, y0 as i64, z0 as i64);
    let mut acc = 0.0;
    for dz in 0..2i64 {
        for dy in 0..2i64 {
            for dx in 0..2i64 {
                let w = (if dx == 1 { sx } else { 1.0 - sx }) * (if dy == 1 { sy } else { 1.0 - sy }) * (if dz == 1 { sz } else { 1.0 - sz });
                acc += w * hash3(xi + dx, yi + dy, zi + dz);
            }
        }
    }
    acc
}

/// Blobs with hard edges plus finer noise: plenty of corners.
fn texture(x: f64, y: f64, z: f64) -> f64 {
    let blob = if value_noise(x, y, z) > 0.5 { 0.85 } else { 0.15 };
    0.6 * blob + 0.4 * value_noise(2.3 * x + 17.0, 2.3 * y - 5.0, 2.3 * z + 3.0)
}

/// Renders a `w x h` image with 2x2 supersampling.
fn render(w: usize, h: usize, f: impl Fn(f64, f64) -> f64) -> GrayImage {
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (ox, oy) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                acc += f(x as f64 + ox, y as f64 + oy);
            }
            px.push((acc * 0.25) as f32);
        }
    }
    GrayImage::new(w, h, px).unwrap()
}

#[test]
fn features_match_rotated_shifted_copy() {
    let tex2 = |x: f64, y: f64| texture(x / 6.0, y / 6.0, 0.37);
    let (w, h) = (200, 160);
    let (cx, cy) = (99.5, 79.5);
    let (sx, sy) = (6.0, 4.0);
    let theta = 12f64.to_radians();
    let (s, c) = theta.sin_cos();
    let img1 = render(w, h, tex2);
    // img2(p2) = img1(p1) with p2 = R (p1 - ctr) + ctr + shift.
    let img2 = render(w, h, |x, y| {
        let dx = x - cx - sx;
        let dy = y - cy - sy;
        tex2(c * dx + s * dy + cx, -s * dx + c * dy + cy)
    });
    let opts = FeatureOptions { max_features: 500, levels: 2, ..FeatureOptions::default() };
    let f1 = detect_and_describe(&img1, &opts).unwrap();
    let f2 = detect_and_describe(&img2, &opts).unwrap();
    assert!(f1.keypoints.len() > 100, "{} features", f1.keypoints.len());
    let matches = match_descriptors(&f1.descriptors, &f2.descriptors, 0.8, 64);
    let consistent = matches
        .iter()
        .filter(|m| {
            let a = f1.keypoints[m.query];
            let b = f2.keypoints[m.train];
            let (dx, dy) = (f64::from(a.x) - cx, f64::from(a.y) - cy);
            let px = c * dx - s * dy + cx + sx;
            let py = s * dx + c * dy + cy + sy;
            ((px - f64::from(b.x)).powi(2) + (py - f64::from(b.y)).powi(2)).sqrt() < 2.5
        })
        .count();
    assert!(matches.len() >= 20, "{} matches", matches.len());
    assert!(consistent * 10 >= matches.len() * 6, "{consistent} of {} consistent", matches.len());
}

/// Slab test of a ray against an axis-aligned box: entry distance and the axis of the entry face.
fn ray_box(o: Vec3, d: Vec3, c: Vec3, h: Vec3) -> Option<(f64, usize)> {
    let mut tmin = f64::NEG_INFINITY;
    let mut tmax = f64::INFINITY;
    let mut axis = 0;
    for k in 0..3 {
        if d[k].abs() < 1e-12 {
            if (o[k] - c[k]).abs() > h[k] {
                return None;
            }
            continue;
        }
        let t1 = (c[k] - h[k] - o[k]) / d[k];
        let t2 = (c[k] + h[k] - o[k]) / d[k];
        let (a, b) = if t1 < t2 { (t1, t2) } else { (t2, t1) };
        if a > tmin {
            tmin = a;
            axis = k;
        }
        tmax = tmax.min(b);
    }
    if tmax < tmin || tmin <= 0.0 { None } else { Some((tmin, axis)) }
}

/// Shade of the first surface hit: a floor, a back wall and three boxes, solid-textured.
fn trace(o: Vec3, d: Vec3) -> f64 {
    let mut best = f64::INFINITY;
    let mut shade = 0.0;
    if d[1] > 1e-9 {
        let t = (1.0 - o[1]) / d[1];
        if t > 0.0 && t < best {
            best = t;
            shade = 0.9;
        }
    }
    if d[2] > 1e-9 {
        let t = (5.0 - o[2]) / d[2];
        if t > 0.0 && t < best {
            best = t;
            shade = 0.75;
        }
    }
    let boxes = [([0.0, 0.2, 1.0], [0.7, 0.8, 0.7]), ([-1.4, 0.6, 2.2], [0.4, 0.4, 0.4]), ([1.3, 0.5, 2.5], [0.35, 0.5, 0.35])];
    for (c, h) in boxes {
        if let Some((t, axis)) = ray_box(o, d, c, h)
            && t < best
        {
            best = t;
            shade = [0.7, 1.0, 0.85][axis];
        }
    }
    if !best.is_finite() {
        return 0.5;
    }
    let p = add(o, scale(d, best));
    shade * texture(p[0] / 0.15, p[1] / 0.15, p[2] / 0.15)
}

const RENDER_W: usize = 160;
const RENDER_H: usize = 120;
const RENDER_F: f64 = 192.0;

fn render_view(pose: &Pose) -> GrayImage {
    let c = pose.center();
    let center = [c.x, c.y, c.z];
    let (cx, cy) = ((RENDER_W as f64 - 1.0) * 0.5, (RENDER_H as f64 - 1.0) * 0.5);
    let rt = pose.r.transpose();
    render(RENDER_W, RENDER_H, |x, y| {
        let d = rt * Vector3::new((x - cx) / RENDER_F, (y - cy) / RENDER_F, 1.0);
        trace(center, [d.x, d.y, d.z])
    })
}

/// Five cameras on an arc looking at the boxes (world +y is down, as in the images).
fn scene_cameras() -> Vec<Pose> {
    let target = Vector3::new(0.0, 0.3, 1.5);
    [-15.0f64, -7.5, 0.0, 7.5, 15.0]
        .iter()
        .map(|a| {
            let a = a.to_radians();
            Pose::look_at(Vector3::new(target.x + 4.5 * a.sin(), -0.5, target.z - 4.5 * a.cos()), target, Vector3::new(0.0, -1.0, 0.0))
        })
        .collect()
}

fn angle_between(a: &Matrix3<f64>, b: &Matrix3<f64>) -> f64 {
    let r = a * b.transpose();
    ((r.trace() - 1.0) * 0.5).clamp(-1.0, 1.0).acos()
}

#[test]
fn reconstructs_rendered_scene() {
    let truth = scene_cameras();
    let images: Vec<GrayImage> = truth.iter().map(render_view).collect();
    let opts = Options { max_features: 800, pyramid_levels: 2, min_pair_inliers: 15, focal_px: Some(RENDER_F), ..Options::preset(Preset::Balanced, false) };
    let mut calls = 0usize;
    let rec = reconstruct(&images, &opts, &mut |_p: Progress| {
        calls += 1;
        true
    })
    .unwrap();
    assert!(calls > 0);
    assert!(rec.registered() >= 3, "{} registered", rec.registered());
    assert!(rec.solution.rms < 2.0, "rms {}", rec.solution.rms);
    assert!(rec.solution.points.len() >= 30, "{} points", rec.solution.points.len());
    // relative rotations between posed cameras match the truth
    let posed: Vec<usize> = (0..truth.len()).filter(|&i| rec.solution.poses.get(i).is_some_and(Option::is_some)).collect();
    for w in posed.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (Some(Some(pa)), Some(Some(pb))) = (rec.solution.poses.get(a), rec.solution.poses.get(b)) else { continue };
        let est = pb.r * pa.r.transpose();
        let tru = truth[b].r * truth[a].r.transpose();
        let err = angle_between(&est, &tru).to_degrees();
        assert!(err < 3.0, "relative rotation {a}->{b} off by {err} deg");
    }
}

#[test]
fn hostile_inputs_give_errors() {
    let opts = Options::default();
    let mut ok = |_p: Progress| true;
    assert_eq!(reconstruct(&[], &opts, &mut ok), Err(SfmError::NoImages));
    let zero = GrayImage { width: 0, height: 0, px: vec![] };
    assert!(matches!(reconstruct(&[zero.clone(), zero], &opts, &mut ok), Err(SfmError::InvalidImage { index: 0, .. })));
    let good = GrayImage::new(40, 30, vec![0.5; 1200]).unwrap();
    let mut nan = good.clone();
    nan.px[7] = f32::NAN;
    assert!(matches!(reconstruct(&[good.clone(), nan], &opts, &mut ok), Err(SfmError::InvalidImage { index: 1, .. })));
    assert_eq!(reconstruct(std::slice::from_ref(&good), &opts, &mut ok), Err(SfmError::NotEnoughImages));
    // flat images have no features, so nothing matches
    assert_eq!(reconstruct(&[good.clone(), good.clone()], &opts, &mut ok), Err(SfmError::NotEnoughMatches));
    let tiny = GrayImage::new(1, 1, vec![0.0]).unwrap();
    let many = vec![tiny; crate::MAX_IMAGES + 1];
    assert!(matches!(reconstruct(&many, &opts, &mut ok), Err(SfmError::TooManyImages { .. })));
    let bad_opts = Options { ransac_threshold_px: f64::NAN, ..Options::default() };
    assert!(matches!(reconstruct(&[good.clone(), good.clone()], &bad_opts, &mut ok), Err(SfmError::InvalidOptions(_))));
    assert_eq!(reconstruct(&[good.clone(), good.clone()], &opts, &mut |_p: Progress| false), Err(SfmError::Cancelled));
    assert!(GrayImage::from_rgba8(4, 4, &[0; 10]).is_err());
    assert!(select_frames(&[], &opts).is_err());
}

#[test]
fn select_frames_prefers_sharp_and_drops_duplicates() {
    let sharp = render(96, 96, |x, y| texture(x / 3.0, y / 3.0, 0.5));
    let blurred = sharp.gaussian_blur(2.5);
    let photos = select_frames(&[sharp.clone(), blurred.clone()], &Options::default()).unwrap();
    assert_eq!(photos.kept, [0]);
    assert!(photos.sharpness[0] > photos.sharpness[1]);
    let video_opts = Options { frame_window: 2, ..Options::preset(Preset::Balanced, true) };
    let video = select_frames(&[blurred, sharp.clone()], &video_opts).unwrap();
    assert_eq!(video.kept, [1]);
    let dup_opts = Options { frame_window: 1, ..Options::preset(Preset::Balanced, true) };
    let dup = select_frames(&[sharp.clone(), sharp], &dup_opts).unwrap();
    assert_eq!(dup.kept, [0]);
    assert!(dup.duplicate[1]);
}
