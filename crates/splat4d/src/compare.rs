//! Comparing clips as images: a renderer-independent hook and SSIM.
//!
//! SSIM follows Wang et al. 2004: luminance (Rec. 709 weights of linear RGB, clamped to `0..=1`),
//! an 11-tap Gaussian window with sigma 1.5 (separable, edges clamped), `C1 = (0.01 L)^2`,
//! `C2 = (0.03 L)^2` with `L = 1`, averaged over every pixel.

use crate::clip::Clip;
use crate::error::{Result, invalid, limit};
use crate::gaussian::Gaussian;
use crate::limits::{MAX_IMAGE_SIDE, MAX_PIXELS, MAX_SAMPLE_TIMES};

/// Draws splats into an RGBA image (row-major, `width * height` pixels). The camera, if any, is
/// the renderer's own business.
pub trait Render {
    /// Render `splats` at `width` x `height`.
    fn render(&self, splats: &[Gaussian], width: usize, height: usize) -> Vec<[f32; 4]>;
}

/// An RGBA image, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// `width * height` pixels.
    pub pixels: Vec<[f32; 4]>,
}

/// The result of [`compare`].
#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    /// Clip A rendered.
    pub a: Image,
    /// Clip B rendered.
    pub b: Image,
    /// Per-channel absolute difference, alpha 1.
    pub difference: Image,
    /// Structural similarity of A and B, `-1..=1` (1 for identical images).
    pub ssim: f64,
}

fn check_size(width: usize, height: usize) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(invalid(format!("image size {width}x{height} is not within 1..={MAX_IMAGE_SIDE}")));
    }
    if width.saturating_mul(height) > MAX_PIXELS {
        return Err(limit(format!("image of {width}x{height} pixels, at most {MAX_PIXELS}")));
    }
    Ok(())
}

fn render_at(clip: &Clip, t: f64, renderer: &dyn Render, width: usize, height: usize) -> Result<Image> {
    let splats: Vec<Gaussian> = clip.sample(t).into_iter().map(|(_, g)| g).collect();
    let pixels = renderer.render(&splats, width, height);
    if pixels.len() != width * height {
        return Err(invalid(format!("the renderer returned {} pixels, expected {}", pixels.len(), width * height)));
    }
    Ok(Image { width, height, pixels })
}

/// Render both clips at clip time `t` and compare them.
pub fn compare(a: &Clip, b: &Clip, t: f64, renderer: &dyn Render, width: usize, height: usize) -> Result<Comparison> {
    check_size(width, height)?;
    let ia = render_at(a, t, renderer, width, height)?;
    let ib = render_at(b, t, renderer, width, height)?;
    let difference = Image {
        width,
        height,
        pixels: ia
            .pixels
            .iter()
            .zip(ib.pixels.iter())
            .map(|(p, q)| {
                let d = |x: f32, y: f32| {
                    let v = (x - y).abs();
                    if v.is_finite() { v } else { 0.0 }
                };
                [d(p[0], q[0]), d(p[1], q[1]), d(p[2], q[2]), 1.0]
            })
            .collect(),
    };
    let s = ssim(&ia, &ib)?;
    Ok(Comparison { a: ia, b: ib, difference, ssim: s })
}

/// SSIM of both clips at each time, in order.
pub fn similarity_over_time(a: &Clip, b: &Clip, times: &[f64], renderer: &dyn Render, width: usize, height: usize) -> Result<Vec<(f64, f64)>> {
    check_size(width, height)?;
    if times.len() > MAX_SAMPLE_TIMES {
        return Err(limit(format!("{} sample times, at most {MAX_SAMPLE_TIMES}", times.len())));
    }
    times
        .iter()
        .map(|&t| {
            let ia = render_at(a, t, renderer, width, height)?;
            let ib = render_at(b, t, renderer, width, height)?;
            Ok((t, ssim(&ia, &ib)?))
        })
        .collect()
}

fn luminance(image: &Image) -> Vec<f64> {
    image
        .pixels
        .iter()
        .map(|p| {
            let y = 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
            if y.is_nan() { 0.0 } else { y.clamp(0.0, 1.0) }
        })
        .collect()
}

fn gaussian_kernel() -> [f64; 11] {
    let mut k = [0.0f64; 11];
    let mut sum = 0.0;
    for (i, v) in k.iter_mut().enumerate() {
        let x = i as f64 - 5.0;
        *v = (-(x * x) / (2.0 * 1.5 * 1.5)).exp();
        sum += *v;
    }
    k.map(|v| v / sum)
}

/// Separable blur with edge clamping.
fn blur(src: &[f64], width: usize, height: usize, kernel: &[f64; 11]) -> Vec<f64> {
    let at = |v: &[f64], x: usize, y: usize| v.get(y * width + x).copied().unwrap_or(0.0);
    let mut tmp = vec![0.0f64; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = 0.0;
            for (i, w) in kernel.iter().enumerate() {
                let sx = (x + i).saturating_sub(5).min(width - 1);
                acc += w * at(src, sx, y);
            }
            if let Some(slot) = tmp.get_mut(y * width + x) {
                *slot = acc;
            }
        }
    }
    let mut out = vec![0.0f64; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = 0.0;
            for (i, w) in kernel.iter().enumerate() {
                let sy = (y + i).saturating_sub(5).min(height - 1);
                acc += w * at(&tmp, x, sy);
            }
            if let Some(slot) = out.get_mut(y * width + x) {
                *slot = acc;
            }
        }
    }
    out
}

/// Mean SSIM of two images of the same size.
pub fn ssim(a: &Image, b: &Image) -> Result<f64> {
    if a.width != b.width || a.height != b.height {
        return Err(invalid("images differ in size"));
    }
    check_size(a.width, a.height)?;
    let n = a.width * a.height;
    if a.pixels.len() != n || b.pixels.len() != n {
        return Err(invalid("image pixel count does not match its size"));
    }
    let (w, h) = (a.width, a.height);
    let x = luminance(a);
    let y = luminance(b);
    let kernel = gaussian_kernel();
    let xx: Vec<f64> = x.iter().map(|v| v * v).collect();
    let yy: Vec<f64> = y.iter().map(|v| v * v).collect();
    let xy: Vec<f64> = x.iter().zip(y.iter()).map(|(p, q)| p * q).collect();
    let mx = blur(&x, w, h, &kernel);
    let my = blur(&y, w, h, &kernel);
    let exx = blur(&xx, w, h, &kernel);
    let eyy = blur(&yy, w, h, &kernel);
    let exy = blur(&xy, w, h, &kernel);
    let c1 = 0.01f64 * 0.01;
    let c2 = 0.03f64 * 0.03;
    let mut total = 0.0;
    for ((((mx, my), exx), eyy), exy) in mx.iter().zip(&my).zip(&exx).zip(&eyy).zip(&exy) {
        let sx = exx - mx * mx;
        let sy = eyy - my * my;
        let sxy = exy - mx * my;
        let num = (2.0 * mx * my + c1) * (2.0 * sxy + c2);
        let den = (mx * mx + my * my + c1) * (sx + sy + c2);
        total += if den > 0.0 { num / den } else { 1.0 };
    }
    Ok(total / n as f64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Orthographic point-splat renderer: x and y in `-1..1` map onto the image, each splat
    /// splashes a Gaussian footprint of its mean scale, colours accumulate weighted by opacity.
    pub(crate) struct PointRenderer;

    impl Render for PointRenderer {
        fn render(&self, splats: &[Gaussian], width: usize, height: usize) -> Vec<[f32; 4]> {
            let mut img = vec![[0.0f32, 0.0, 0.0, 1.0]; width * height];
            for g in splats {
                let cx = (g.pos[0] * 0.5 + 0.5) * width as f32;
                let cy = (g.pos[1] * 0.5 + 0.5) * height as f32;
                let sigma = ((g.scale[0] + g.scale[1]) * 0.25 * width as f32).max(0.5);
                let r = (3.0 * sigma).ceil() as i64;
                for dy in -r..=r {
                    for dx in -r..=r {
                        let px = cx as i64 + dx;
                        let py = cy as i64 + dy;
                        if px < 0 || py < 0 || px >= width as i64 || py >= height as i64 {
                            continue;
                        }
                        let fx = px as f32 + 0.5 - cx;
                        let fy = py as f32 + 0.5 - cy;
                        let wgt = g.opacity * (-(fx * fx + fy * fy) / (2.0 * sigma * sigma)).exp();
                        let p = &mut img[py as usize * width + px as usize];
                        for (pc, gc) in p.iter_mut().zip(g.color) {
                            *pc = (*pc + gc * wgt).min(1.0);
                        }
                    }
                }
            }
            img
        }
    }

    #[test]
    fn ssim_of_identical_is_one_and_drops_with_change() {
        let clip = crate::clip::tests::moving_clip();
        let r = PointRenderer;
        let c = compare(&clip, &clip, 0.5, &r, 48, 48).unwrap();
        assert!((c.ssim - 1.0).abs() < 1e-12);
        assert!(c.difference.pixels.iter().all(|p| p[0] == 0.0));
        let other = similarity_over_time(&clip, &clip, &[0.0, 1.0], &r, 32, 32).unwrap();
        assert!(other.iter().all(|(_, s)| (s - 1.0).abs() < 1e-12));
        let row = |y: f32| (0..17).map(|i| crate::clip::tests::splat(-0.8 + i as f32 * 0.1, y, 0.0)).collect::<Vec<_>>();
        let (a, b) = (row(0.0), row(0.3));
        let ia = Image { width: 48, height: 48, pixels: r.render(&a, 48, 48) };
        let ib = Image { width: 48, height: 48, pixels: r.render(&b, 48, 48) };
        assert!(ssim(&ia, &ib).unwrap() < 0.95);
    }

    #[test]
    fn hostile_sizes_are_refused() {
        let clip = crate::clip::tests::moving_clip();
        assert!(compare(&clip, &clip, 0.0, &PointRenderer, 0, 10).is_err());
        assert!(compare(&clip, &clip, 0.0, &PointRenderer, 100_000, 100_000).is_err());
        struct Liar;
        impl Render for Liar {
            fn render(&self, _: &[Gaussian], _: usize, _: usize) -> Vec<[f32; 4]> {
                vec![[f32::NAN; 4]; 3]
            }
        }
        assert!(compare(&clip, &clip, 0.0, &Liar, 8, 8).is_err());
        let img = Image { width: 2, height: 2, pixels: vec![[0.0; 4]; 3] };
        assert!(ssim(&img, &img).is_err());
    }
}
