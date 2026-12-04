//! Stabilising, clean plates and object removal.
//!
//! [`path`] turns 2D tracks into each frame's transform to a reference frame (robust
//! similarity or homography fits between neighbouring frames, chained). [`stabilise`] smooths
//! that path (or locks it) and gives each frame the warp that removes the unwanted motion.
//! [`clean_plate`] aligns frames onto the reference and takes the per-pixel median of what is
//! not masked, so moving objects drop out; [`remove`] paints the plate back into a frame inside
//! a mask.

use std::collections::BTreeMap;

use nalgebra::Matrix3;

use crate::geom::{apply_h, homography_ransac};
use crate::image::Rgba;

/// How much of the motion a fit follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Translation,
    /// Translation, rotation and uniform scale.
    Similarity,
    /// Full perspective (for flat or far-away scenes).
    Homography,
}

/// The least-squares similarity mapping `src` onto `dst` (2D Umeyama).
pub fn similarity_fit(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<Matrix3<f64>> {
    let n = src.len().min(dst.len());
    if n < 2 {
        return None;
    }
    let nf = n as f64;
    let (msx, msy) = src[..n].iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / nf, a.1 + p.1 / nf));
    let (mdx, mdy) = dst[..n].iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / nf, a.1 + p.1 / nf));
    let (mut a, mut b, mut var) = (0.0, 0.0, 0.0);
    for (s, d) in src[..n].iter().zip(&dst[..n]) {
        let (sx, sy, dx, dy) = (s.0 - msx, s.1 - msy, d.0 - mdx, d.1 - mdy);
        a += sx * dx + sy * dy;
        b += sx * dy - sy * dx;
        var += sx * sx + sy * sy;
    }
    if var < 1e-12 {
        let m = Matrix3::new(1.0, 0.0, mdx - msx, 0.0, 1.0, mdy - msy, 0.0, 0.0, 1.0);
        return Some(m);
    }
    let (c, s) = (a / var, b / var);
    let m = Matrix3::new(c, -s, mdx - (c * msx - s * msy), s, c, mdy - (s * msx + c * msy), 0.0, 0.0, 1.0);
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// A robust fit of `model` with outliers beyond `threshold` pixels dropped.
pub fn fit(model: Model, src: &[(f64, f64)], dst: &[(f64, f64)], threshold: f64, seed: u64) -> Option<Matrix3<f64>> {
    let n = src.len().min(dst.len());
    match model {
        Model::Homography => homography_ransac(src, dst, threshold, 300, seed).map(|r| r.0),
        Model::Translation | Model::Similarity => {
            // a few rounds of trimming stand in for RANSAC: these models have few parameters
            let mut keep: Vec<usize> = (0..n).collect();
            let mut m = None;
            for _ in 0..4 {
                let s: Vec<_> = keep.iter().map(|&i| src[i]).collect();
                let d: Vec<_> = keep.iter().map(|&i| dst[i]).collect();
                let mut f = similarity_fit(&s, &d)?;
                if model == Model::Translation {
                    let (mx, my) = s.iter().zip(&d).fold((0.0, 0.0), |a, (p, q)| (a.0 + (q.0 - p.0), a.1 + (q.1 - p.1)));
                    let k = s.len().max(1) as f64;
                    f = Matrix3::new(1.0, 0.0, mx / k, 0.0, 1.0, my / k, 0.0, 0.0, 1.0);
                }
                let next: Vec<usize> =
                    (0..n).filter(|&i| apply_h(&f, src[i].0, src[i].1).is_some_and(|(x, y)| (x - dst[i].0).hypot(y - dst[i].1) < threshold)).collect();
                m = Some(f);
                if next.len() < 2 || next == keep {
                    break;
                }
                keep = next;
            }
            m
        }
    }
}

/// Each frame's transform to frame 0 (`frame pixel → reference pixel`), from tracks given per
/// frame as `(id, x, y)`. Frames that share too few tracks with their predecessor reuse its
/// transform.
pub fn path(frames: &[Vec<(u32, f64, f64)>], model: Model) -> Vec<Matrix3<f64>> {
    let mut out = Vec::with_capacity(frames.len());
    let mut acc = Matrix3::identity();
    for (f, pts) in frames.iter().enumerate() {
        if f > 0 {
            let prev: BTreeMap<u32, (f64, f64)> = frames[f - 1].iter().map(|p| (p.0, (p.1, p.2))).collect();
            let (mut src, mut dst) = (Vec::new(), Vec::new());
            for p in pts {
                if let Some(q) = prev.get(&p.0) {
                    src.push((p.1, p.2));
                    dst.push(*q);
                }
            }
            let need = if model == Model::Homography { 8 } else { 3 };
            // this frame → previous frame, chained onto previous → reference
            if src.len() >= need
                && let Some(m) = fit(model, &src, &dst, 2.0, f as u64)
            {
                acc *= m;
            }
        }
        out.push(acc);
    }
    out
}

/// The per-frame warps (`frame pixel → stabilised pixel`) that remove the motion in `path`.
/// `radius` is the smoothing window in frames; `None` locks every frame to the reference.
pub fn stabilise(path: &[Matrix3<f64>], radius: Option<usize>) -> Vec<Matrix3<f64>> {
    let Some(r) = radius else { return path.to_vec() };
    let r = r.min(1000);
    // smooth the motion parameters (homography entries, normalised) with a Gaussian window
    let n = path.len();
    let sigma = (r as f64 / 2.0).max(0.5);
    let mut out = Vec::with_capacity(n);
    for t in 0..n {
        let mut acc = Matrix3::zeros();
        let mut wsum = 0.0;
        let lo = t.saturating_sub(r);
        for (k, pk) in path.iter().enumerate().take((t + r + 1).min(n)).skip(lo) {
            let d = k as f64 - t as f64;
            let w = (-d * d / (2.0 * sigma * sigma)).exp();
            let m = pk / pk[(2, 2)].abs().max(1e-12) * pk[(2, 2)].signum();
            acc += m * w;
            wsum += w;
        }
        let smooth = acc / wsum.max(1e-12);
        // the smoothed path maps frame t to the reference; stabilised pixel = smooth⁻¹ · path · p
        let warp = smooth.try_inverse().map_or(Matrix3::identity(), |inv| inv * path[t]);
        out.push(warp);
    }
    out
}

/// `img` warped by `h` (output pixel `p` shows `img` at `h⁻¹ p`); outside reads transparent.
pub fn warp(img: &Rgba, h: &Matrix3<f64>) -> Rgba {
    let inv = h.try_inverse().unwrap_or_else(Matrix3::identity);
    let mut out = Rgba::new(img.width, img.height);
    for y in 0..out.height {
        for x in 0..out.width {
            if let Some((u, v)) = apply_h(&inv, x as f64, y as f64)
                && u >= -0.5
                && v >= -0.5
                && u <= img.width as f64 - 0.5
                && v <= img.height as f64 - 0.5
            {
                out.px[y * out.width + x] = img.sample(u, v);
            }
        }
    }
    out
}

/// A clean plate: every frame aligned onto the reference by `to_ref` (frame pixel → reference
/// pixel), masked pixels (mask ≥ 0.5) left out, and the per-pixel median of the rest taken.
/// Pixels no frame saw stay transparent.
pub fn clean_plate(frames: &[&Rgba], to_ref: &[Matrix3<f64>], masks: &[Option<&crate::image::Gray>]) -> Option<Rgba> {
    let first = frames.first()?;
    let (w, h) = (first.width, first.height);
    let mut out = Rgba::new(w, h);
    let inv: Vec<Option<Matrix3<f64>>> = to_ref.iter().map(|m| m.try_inverse()).collect();
    let mut samples: Vec<[f32; 4]> = Vec::with_capacity(frames.len());
    for y in 0..h {
        for x in 0..w {
            samples.clear();
            for (f, img) in frames.iter().enumerate().take(4096) {
                let Some(Some(m)) = inv.get(f) else { continue };
                let Some((u, v)) = apply_h(m, x as f64, y as f64) else { continue };
                if u < 0.0 || v < 0.0 || u > img.width as f64 - 1.0 || v > img.height as f64 - 1.0 {
                    continue;
                }
                if masks.get(f).copied().flatten().is_some_and(|mk| mk.sample(u, v) >= 0.5) {
                    continue;
                }
                samples.push(img.sample(u, v));
            }
            if samples.is_empty() {
                continue;
            }
            let mut px = [0.0f32; 4];
            for (c, o) in px.iter_mut().enumerate() {
                let mut ch: Vec<f32> = samples.iter().map(|s| s[c]).collect();
                let mid = ch.len() / 2;
                ch.select_nth_unstable_by(mid, f32::total_cmp);
                *o = ch[mid];
            }
            px[3] = 1.0;
            out.px[y * w + x] = px;
        }
    }
    Some(out)
}

/// `frame` with the pixels under `mask` replaced by the plate, seen through `ref_to_frame`
/// (reference pixel → frame pixel), blended by the mask's softness.
pub fn remove(frame: &Rgba, plate: &Rgba, ref_to_frame: &Matrix3<f64>, mask: &crate::image::Gray) -> Rgba {
    let mut out = frame.clone();
    let Some(inv) = ref_to_frame.try_inverse() else { return out };
    for y in 0..frame.height {
        for x in 0..frame.width {
            let a = mask.sample(x as f64, y as f64).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let Some((u, v)) = apply_h(&inv, x as f64, y as f64) else { continue };
            let p = plate.sample(u, v);
            if p[3] <= 0.0 {
                continue;
            }
            let o = &mut out.px[y * frame.width + x];
            for c in 0..3 {
                o[c] += (p[c] - o[c]) * a;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Gray;

    #[test]
    fn a_shaky_pan_is_smoothed_and_a_lock_holds_still() {
        // tracks on a grid; the camera pans 2 px a frame with ±3 px vertical shake
        let shake = [0.0, 3.0, -3.0, 2.0, -2.0, 3.0, -1.0, 0.0, 2.0, -3.0, 1.0, 0.0];
        let frames: Vec<Vec<(u32, f64, f64)>> = shake
            .iter()
            .enumerate()
            .map(|(f, s)| (0..20).map(|i| (i, 20.0 + (i % 5) as f64 * 30.0 - 2.0 * f as f64, 20.0 + (i / 5) as f64 * 30.0 + s)).collect())
            .collect();
        let p = path(&frames, Model::Similarity);
        // the path maps frame f back onto frame 0
        let (x, y) = apply_h(&p[5], frames[5][0].1, frames[5][0].2).unwrap();
        assert!((x - 20.0).abs() < 1e-6 && (y - 20.0).abs() < 1e-6);
        let locked = stabilise(&p, None);
        let (x, _) = apply_h(&locked[7], frames[7][3].1, frames[7][3].2).unwrap();
        assert!((x - frames[0][3].1).abs() < 1e-6);
        let smooth = stabilise(&p, Some(6));
        // the shake drops out but the pan stays: neighbouring frames move ~2 px apart, steadily
        let ys: Vec<f64> = (2..10).map(|f| apply_h(&smooth[f], frames[f][0].1, frames[f][0].2).unwrap().1).collect();
        let spread = ys.iter().fold(f64::MIN, |a, b| a.max(*b)) - ys.iter().fold(f64::MAX, |a, b| a.min(*b));
        assert!(spread < 2.5, "{ys:?}");
    }

    #[test]
    fn a_clean_plate_drops_a_moving_object() {
        let bg = |x: usize, y: usize| [((x * 7 + y * 3) % 17) as f32 / 17.0, 0.5, 0.2, 1.0];
        let frames: Vec<Rgba> = (0..7)
            .map(|f| {
                let mut im = Rgba::new(40, 30);
                for y in 0..30 {
                    for x in 0..40 {
                        // the whole frame pans 1 px a frame; a red box crosses the middle
                        let sx = x + f;
                        im.px[y * 40 + x] = if (5 * f..5 * f + 6).contains(&x) && (10..20).contains(&y) { [1.0, 0.0, 0.0, 1.0] } else { bg(sx, y) };
                    }
                }
                im
            })
            .collect();
        let to_ref: Vec<Matrix3<f64>> = (0..7).map(|f| Matrix3::new(1.0, 0.0, f as f64, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0)).collect();
        let refs: Vec<&Rgba> = frames.iter().collect();
        let plate = clean_plate(&refs, &to_ref, &[]).unwrap();
        for x in 2..30 {
            assert_eq!(plate.px[15 * 40 + x], bg(x, 15), "{x}");
        }
        // painting the plate back over the box in frame 3 restores the background
        let mask = Gray::from_fn(40, 30, |x, y| if (15..21).contains(&x) && (10..20).contains(&y) { 1.0 } else { 0.0 });
        let inv = to_ref[3].try_inverse().unwrap();
        let fixed = remove(&frames[3], &plate, &inv, &mask);
        assert_eq!(fixed.px[15 * 40 + 17], bg(20, 15));
    }

    #[test]
    fn degenerate_fits_are_safe() {
        assert!(similarity_fit(&[(1.0, 1.0)], &[(2.0, 2.0)]).is_none());
        let t = similarity_fit(&[(1.0, 1.0), (1.0, 1.0)], &[(3.0, 1.0), (3.0, 1.0)]).unwrap();
        assert!((t[(0, 2)] - 2.0).abs() < 1e-12);
        assert!(clean_plate(&[], &[], &[]).is_none());
        assert_eq!(stabilise(&[], Some(5)).len(), 0);
    }
}
