//! Corner detection and binary descriptors.
//!
//! Corners are found with the Harris and Stephens detector (1988): the structure tensor of the
//! image gradients, smoothed by a Gaussian, scores `det - k trace²`. Local maxima in a 5x5
//! window above a fraction of the strongest response are kept, refined to sub-pixel accuracy by a
//! parabola fit, and capped per cell of a grid so that features spread over the whole image
//! rather than bunching in one textured corner. A small image pyramid gives some scale
//! tolerance.
//!
//! Each corner gets an orientation from the intensity centroid of a disc around it (Rosin 1999,
//! as used by ORB) and a 256-bit descriptor: 256 intensity comparisons between point pairs of a
//! fixed pattern, rotated by the orientation and sampled on a Gaussian-smoothed image (the BRIEF
//! idea of Calonder et al. 2010, steered as in ORB by Rublee et al. 2011). The pattern is drawn
//! from an isotropic Gaussian by our own seeded generator, so it is the same in every run.

use crate::SfmError;
use crate::image::GrayImage;
use crate::rng::SplitMix64;

/// A 256-bit binary descriptor.
pub type Descriptor = [u64; 4];

/// The most features per image.
pub const MAX_FEATURES: usize = 20_000;
/// Radius of the descriptor and orientation patch, in pixels of the pyramid level.
const PATCH_RADIUS: isize = 15;
/// Sampling points are kept inside this radius so that any rotation stays inside the patch.
const PATTERN_RADIUS: f64 = 13.0;
/// Corners closer than this to the border of a level are skipped.
const BORDER: usize = 17;
/// Seed of the descriptor sampling pattern; changing it changes every descriptor.
const PATTERN_SEED: u64 = 0x5EED0B21EF;

/// A detected corner, in pixel coordinates of the original (full-size) image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keypoint {
    /// Column (pixel centres at integers).
    pub x: f32,
    /// Row.
    pub y: f32,
    /// Orientation in radians.
    pub angle: f32,
    /// Harris response (only comparable within one pyramid level).
    pub response: f32,
    /// Size of one pixel of the detection level in original pixels.
    pub scale: f32,
}

/// The features of one image: keypoints and their descriptors, index for index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    /// Keypoints in original image pixels.
    pub keypoints: Vec<Keypoint>,
    /// One descriptor per keypoint.
    pub descriptors: Vec<Descriptor>,
}

/// Settings for [`detect_and_describe`].
#[derive(Clone, Debug, PartialEq)]
pub struct FeatureOptions {
    /// Upper bound on features per image (at most [`MAX_FEATURES`]).
    pub max_features: usize,
    /// Pyramid levels (1 to 8).
    pub levels: usize,
    /// Scale step between pyramid levels (1.1 to 2.0).
    pub scale_factor: f32,
    /// Images are box-downscaled so the longer side is at most this (64 to 8192).
    pub max_side: usize,
    /// The grid is `grid x grid` cells (1 to 32).
    pub grid: usize,
    /// Harris `k` (0.02 to 0.2).
    pub harris_k: f32,
    /// Responses below this fraction of the strongest response are ignored (0 to 1).
    pub rel_threshold: f32,
}

impl Default for FeatureOptions {
    fn default() -> Self {
        Self { max_features: 2000, levels: 4, scale_factor: 1.4, max_side: 1600, grid: 8, harris_k: 0.04, rel_threshold: 1e-3 }
    }
}

impl FeatureOptions {
    /// Checks every field against its range.
    pub fn validate(&self) -> Result<(), SfmError> {
        if !(1..=MAX_FEATURES).contains(&self.max_features) {
            return Err(SfmError::InvalidOptions("max_features must be 1..=20000"));
        }
        if !(1..=8).contains(&self.levels) {
            return Err(SfmError::InvalidOptions("pyramid levels must be 1..=8"));
        }
        if !(1.1..=2.0).contains(&self.scale_factor) {
            return Err(SfmError::InvalidOptions("pyramid scale factor must be 1.1..=2.0"));
        }
        if !(64..=crate::image::MAX_SIDE).contains(&self.max_side) {
            return Err(SfmError::InvalidOptions("max image side must be 64..=8192"));
        }
        if !(1..=32).contains(&self.grid) {
            return Err(SfmError::InvalidOptions("feature grid must be 1..=32"));
        }
        if !(0.02..=0.2).contains(&self.harris_k) {
            return Err(SfmError::InvalidOptions("harris k must be 0.02..=0.2"));
        }
        if !(0.0..=1.0).contains(&self.rel_threshold) {
            return Err(SfmError::InvalidOptions("relative threshold must be 0..=1"));
        }
        Ok(())
    }
}

/// One point of the sampling pattern, rejection-sampled from a Gaussian inside the pattern disc.
fn draw_pattern_point(rng: &mut SplitMix64) -> [f32; 2] {
    let sigma = 31.0 / 5.0;
    for _ in 0..64 {
        let x = rng.gaussian() * sigma;
        let y = rng.gaussian() * sigma;
        if x * x + y * y <= PATTERN_RADIUS * PATTERN_RADIUS {
            return [x as f32, y as f32];
        }
    }
    [0.0, 0.0]
}

/// The 256 point pairs `(x1, y1, x2, y2)` of the descriptor, relative to the keypoint.
pub fn sampling_pattern() -> Vec<[f32; 4]> {
    let mut rng = SplitMix64::new(PATTERN_SEED);
    let mut out = Vec::with_capacity(256);
    for _ in 0..256 {
        let a = draw_pattern_point(&mut rng);
        let mut b = draw_pattern_point(&mut rng);
        for _ in 0..8 {
            if (a[0] - b[0]).abs() + (a[1] - b[1]).abs() >= 2.0 {
                break;
            }
            b = draw_pattern_point(&mut rng);
        }
        out.push([a[0], a[1], b[0], b[1]]);
    }
    out
}

/// Harris response for every pixel.
fn harris_response(img: &GrayImage, k: f32) -> Vec<f32> {
    let (w, h) = (img.width, img.height);
    let n = w.saturating_mul(h);
    let mut ixx = Vec::with_capacity(n);
    let mut iyy = Vec::with_capacity(n);
    let mut ixy = Vec::with_capacity(n);
    for y in 0..h {
        for x in 0..w {
            let (xi, yi) = (x as isize, y as isize);
            let gx = 0.5 * (img.pixel(xi + 1, yi) - img.pixel(xi - 1, yi));
            let gy = 0.5 * (img.pixel(xi, yi + 1) - img.pixel(xi, yi - 1));
            ixx.push(gx * gx);
            iyy.push(gy * gy);
            ixy.push(gx * gy);
        }
    }
    let sxx = GrayImage { width: w, height: h, px: ixx }.gaussian_blur(1.5);
    let syy = GrayImage { width: w, height: h, px: iyy }.gaussian_blur(1.5);
    let sxy = GrayImage { width: w, height: h, px: ixy }.gaussian_blur(1.5);
    sxx.px
        .iter()
        .zip(&syy.px)
        .zip(&sxy.px)
        .map(|((a, b), c)| {
            let tr = a + b;
            a * b - c * c - k * tr * tr
        })
        .collect()
}

/// Response lookup that is safe for any coordinates.
fn resp_at(resp: &[f32], w: usize, h: usize, x: usize, y: usize) -> f32 {
    if x >= w || y >= h {
        return 0.0;
    }
    y.checked_mul(w).and_then(|r| r.checked_add(x)).and_then(|i| resp.get(i)).copied().unwrap_or(0.0)
}

/// A corner candidate in level pixels.
#[derive(Clone, Copy)]
struct Corner {
    x: f32,
    y: f32,
    response: f32,
}

/// Non-maximum suppression, threshold, sub-pixel refinement and grid-bucketed selection.
fn select_corners(resp: &[f32], w: usize, h: usize, budget: usize, opts: &FeatureOptions) -> Vec<Corner> {
    if w <= 2 * BORDER || h <= 2 * BORDER || budget == 0 {
        return Vec::new();
    }
    let max_r = resp.iter().copied().filter(|v| v.is_finite()).fold(0.0f32, f32::max);
    if max_r <= 0.0 {
        return Vec::new();
    }
    let thr = (max_r * opts.rel_threshold).max(1e-12);
    let mut cands = Vec::new();
    for y in BORDER..h - BORDER {
        for x in BORDER..w - BORDER {
            let r = resp_at(resp, w, h, x, y);
            if r.is_nan() || r < thr {
                continue;
            }
            let mut is_max = true;
            'nms: for dy in -2isize..=2 {
                for dx in -2isize..=2 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let rn = resp_at(resp, w, h, x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
                    // Equal neighbours earlier in raster order win, so plateaus keep one corner.
                    if rn > r || (rn == r && (dy < 0 || (dy == 0 && dx < 0))) {
                        is_max = false;
                        break 'nms;
                    }
                }
            }
            if !is_max {
                continue;
            }
            let rl = resp_at(resp, w, h, x - 1, y);
            let rr = resp_at(resp, w, h, x + 1, y);
            let ru = resp_at(resp, w, h, x, y - 1);
            let rd = resp_at(resp, w, h, x, y + 1);
            let den_x = rl - 2.0 * r + rr;
            let den_y = ru - 2.0 * r + rd;
            let ox = if den_x < 0.0 { (0.5 * (rl - rr) / den_x).clamp(-0.5, 0.5) } else { 0.0 };
            let oy = if den_y < 0.0 { (0.5 * (ru - rd) / den_y).clamp(-0.5, 0.5) } else { 0.0 };
            cands.push(Corner { x: x as f32 + ox, y: y as f32 + oy, response: r });
        }
    }
    cands.sort_by(|a, b| b.response.total_cmp(&a.response));
    let g = opts.grid.max(1);
    let cells = g * g;
    let cap = budget.div_ceil(cells).max(1);
    let mut counts = vec![0usize; cells];
    let mut chosen = Vec::with_capacity(budget.min(cands.len()));
    let mut rest = Vec::new();
    for c in cands {
        if chosen.len() >= budget {
            break;
        }
        let gx = ((c.x.max(0.0) as usize).saturating_mul(g) / w).min(g - 1);
        let gy = ((c.y.max(0.0) as usize).saturating_mul(g) / h).min(g - 1);
        match counts.get_mut(gy * g + gx) {
            Some(cnt) if *cnt < cap => {
                *cnt += 1;
                chosen.push(c);
            }
            _ => rest.push(c),
        }
    }
    for c in rest {
        if chosen.len() >= budget {
            break;
        }
        chosen.push(c);
    }
    chosen
}

/// Orientation of the intensity centroid of the disc around `(x, y)`.
fn orientation(img: &GrayImage, x: f32, y: f32) -> f32 {
    let (cx, cy) = (x.round() as isize, y.round() as isize);
    let r = PATCH_RADIUS;
    let mut m10 = 0.0f64;
    let mut m01 = 0.0f64;
    for dy in -r..=r {
        let span = ((r * r - dy * dy) as f64).sqrt() as isize;
        for dx in -span..=span {
            let v = f64::from(img.pixel(cx + dx, cy + dy));
            m10 += dx as f64 * v;
            m01 += dy as f64 * v;
        }
    }
    m01.atan2(m10) as f32
}

/// The steered binary descriptor at `(x, y)` with orientation `angle`.
fn describe(img: &GrayImage, x: f32, y: f32, angle: f32, pattern: &[[f32; 4]]) -> Descriptor {
    let (s, c) = angle.sin_cos();
    let mut d = [0u64; 4];
    for (i, p) in pattern.iter().enumerate().take(256) {
        let ax = x + c * p[0] - s * p[1];
        let ay = y + s * p[0] + c * p[1];
        let bx = x + c * p[2] - s * p[3];
        let by = y + s * p[2] + c * p[3];
        if img.sample(ax, ay) < img.sample(bx, by)
            && let Some(word) = d.get_mut(i / 64)
        {
            *word |= 1u64 << (i % 64);
        }
    }
    d
}

/// Detects up to `opts.max_features` corners and computes their descriptors.
///
/// Keypoint coordinates are in pixels of `img` itself, whatever downscaling and pyramid level
/// was used internally.
pub fn detect_and_describe(img: &GrayImage, opts: &FeatureOptions) -> Result<Features, SfmError> {
    img.validate()?;
    opts.validate()?;
    let (base, factor) = img.downscale_to(opts.max_side);
    let pattern = sampling_pattern();

    // Level scales relative to the base image, and a feature budget proportional to level area.
    let mut scales = Vec::with_capacity(opts.levels);
    let mut s = 1.0f32;
    for _ in 0..opts.levels {
        let lw = (base.width as f32 / s).round() as usize;
        let lh = (base.height as f32 / s).round() as usize;
        if lw <= 2 * BORDER + 8 || lh <= 2 * BORDER + 8 {
            break;
        }
        scales.push(s);
        s *= opts.scale_factor;
    }
    let weight_sum: f32 = scales.iter().map(|s| 1.0 / (s * s)).sum();
    let mut out = Features::default();
    for (level, &s) in scales.iter().enumerate() {
        let budget = if weight_sum > 0.0 { ((opts.max_features as f32) * (1.0 / (s * s)) / weight_sum) as usize } else { 0 };
        let remaining = opts.max_features.saturating_sub(out.keypoints.len());
        let budget = if budget == 0 { remaining.min(1) } else { budget.min(remaining) };
        if budget == 0 {
            break;
        }
        let lvl = if level == 0 {
            base.clone()
        } else {
            let lw = (base.width as f32 / s).round() as usize;
            let lh = (base.height as f32 / s).round() as usize;
            base.gaussian_blur(0.6 * s).resize_bilinear(lw, lh)
        };
        let det_img = lvl.gaussian_blur(1.0);
        let resp = harris_response(&det_img, opts.harris_k);
        let corners = select_corners(&resp, lvl.width, lvl.height, budget, opts);
        let desc_img = lvl.gaussian_blur(2.0);
        let f = factor as f32;
        for c in corners {
            let angle = orientation(&desc_img, c.x, c.y);
            let d = describe(&desc_img, c.x, c.y, angle, &pattern);
            let bx = (c.x + 0.5) * s - 0.5;
            let by = (c.y + 0.5) * s - 0.5;
            out.keypoints.push(Keypoint { x: (bx + 0.5) * f - 0.5, y: (by + 0.5) * f - 0.5, angle, response: c.response, scale: s * f });
            out.descriptors.push(d);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_is_deterministic_and_inside_patch() {
        let a = sampling_pattern();
        let b = sampling_pattern();
        assert_eq!(a, b);
        assert_eq!(a.len(), 256);
        for p in &a {
            assert!((p[0] * p[0] + p[1] * p[1]).sqrt() <= PATTERN_RADIUS as f32 + 1e-3);
            assert!((p[2] * p[2] + p[3] * p[3]).sqrt() <= PATTERN_RADIUS as f32 + 1e-3);
        }
    }

    #[test]
    fn flat_and_tiny_images_give_no_features() {
        let flat = GrayImage::new(64, 64, vec![0.5; 64 * 64]).unwrap();
        let f = detect_and_describe(&flat, &FeatureOptions::default()).unwrap();
        assert!(f.keypoints.is_empty());
        let tiny = GrayImage::new(3, 3, vec![0.1; 9]).unwrap();
        assert!(detect_and_describe(&tiny, &FeatureOptions::default()).unwrap().keypoints.is_empty());
        let bad = FeatureOptions { levels: 0, ..FeatureOptions::default() };
        assert!(detect_and_describe(&flat, &bad).is_err());
    }
}
