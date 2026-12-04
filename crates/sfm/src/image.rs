//! Grayscale images and the few filters the pipeline needs.
//!
//! Feature detection, frame selection and the descriptor all work on a single luminance channel
//! in `0..1`. The filters here (separable Gaussian blur, box downscaling, bilinear resampling,
//! the Laplacian) clamp to the edge and never index outside the buffer.

use crate::SfmError;

/// The largest accepted width or height, in pixels.
pub const MAX_SIDE: usize = 8192;

/// A grayscale image with values in `0..1`, stored row by row.
#[derive(Clone, Debug, PartialEq)]
pub struct GrayImage {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// `width * height` values, row major.
    pub px: Vec<f32>,
}

/// Checks the size and returns the pixel count.
fn pixel_count(width: usize, height: usize) -> Result<usize, SfmError> {
    if width == 0 || height == 0 {
        return Err(SfmError::BadImage("image has zero width or height"));
    }
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(SfmError::BadImage("image side exceeds the 8192 pixel limit"));
    }
    width.checked_mul(height).ok_or(SfmError::BadImage("image is too large"))
}

/// Clamps a signed coordinate into `0..len`.
fn clamp_index(v: isize, len: usize) -> usize {
    if v <= 0 { 0 } else { (v as usize).min(len.saturating_sub(1)) }
}

impl GrayImage {
    /// An image from its pixels, validated.
    pub fn new(width: usize, height: usize, px: Vec<f32>) -> Result<Self, SfmError> {
        let img = Self { width, height, px };
        img.validate()?;
        Ok(img)
    }

    /// Checks the size limits, that the buffer length matches and that every pixel is finite.
    pub fn validate(&self) -> Result<(), SfmError> {
        let n = pixel_count(self.width, self.height)?;
        if self.px.len() != n {
            return Err(SfmError::BadImage("pixel count does not match width x height"));
        }
        if self.px.iter().any(|v| !v.is_finite()) {
            return Err(SfmError::BadImage("image contains a non-finite pixel"));
        }
        Ok(())
    }

    /// Converts 8-bit RGBA (4 bytes per pixel, row major) to luminance (Rec. 601 weights).
    pub fn from_rgba8(width: usize, height: usize, rgba: &[u8]) -> Result<Self, SfmError> {
        let n = pixel_count(width, height)?;
        if Some(rgba.len()) != n.checked_mul(4) {
            return Err(SfmError::BadImage("RGBA buffer length does not match width x height x 4"));
        }
        let px = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| match c {
                [r, g, b, _] => (0.299 * f32::from(*r) + 0.587 * f32::from(*g) + 0.114 * f32::from(*b)) / 255.0,
            })
            .collect();
        Ok(Self { width, height, px })
    }

    /// Converts floating-point RGBA (4 values per pixel, nominally `0..1`) to luminance. Values
    /// are clamped to `0..1`; non-finite values are rejected.
    pub fn from_rgba_f32(width: usize, height: usize, rgba: &[f32]) -> Result<Self, SfmError> {
        let n = pixel_count(width, height)?;
        if Some(rgba.len()) != n.checked_mul(4) {
            return Err(SfmError::BadImage("RGBA buffer length does not match width x height x 4"));
        }
        if rgba.iter().any(|v| !v.is_finite()) {
            return Err(SfmError::BadImage("image contains a non-finite pixel"));
        }
        let px = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| match c {
                [r, g, b, _] => (0.299 * r + 0.587 * g + 0.114 * b).clamp(0.0, 1.0),
            })
            .collect();
        Ok(Self { width, height, px })
    }

    /// The pixel at `(x, y)`, with coordinates clamped to the image (0 for an empty image).
    pub fn pixel(&self, x: isize, y: isize) -> f32 {
        if self.width == 0 || self.height == 0 {
            return 0.0;
        }
        let xi = clamp_index(x, self.width);
        let yi = clamp_index(y, self.height);
        yi.checked_mul(self.width).and_then(|r| r.checked_add(xi)).and_then(|i| self.px.get(i)).copied().unwrap_or(0.0)
    }

    /// Bilinear sample at a real-valued position (pixel centres at integer coordinates).
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        if !x.is_finite() || !y.is_finite() {
            return 0.0;
        }
        let x = x.clamp(-2.0, self.width as f32 + 2.0);
        let y = y.clamp(-2.0, self.height as f32 + 2.0);
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let (xi, yi) = (x0 as isize, y0 as isize);
        let a = self.pixel(xi, yi);
        let b = self.pixel(xi + 1, yi);
        let c = self.pixel(xi, yi + 1);
        let d = self.pixel(xi + 1, yi + 1);
        (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
    }

    /// Separable Gaussian blur with standard deviation `sigma` pixels (radius capped at 32).
    /// Returns a copy for a non-positive sigma or a malformed image.
    pub fn gaussian_blur(&self, sigma: f32) -> GrayImage {
        let (w, h) = (self.width, self.height);
        let n = match w.checked_mul(h) {
            Some(n) if n > 0 && n == self.px.len() => n,
            _ => return self.clone(),
        };
        if !sigma.is_finite() || sigma <= 0.0 {
            return self.clone();
        }
        let radius = ((sigma * 3.0).ceil() as usize).clamp(1, 32);
        let mut kernel: Vec<f32> = (0..=2 * radius)
            .map(|i| {
                let d = i as f32 - radius as f32;
                (-d * d / (2.0 * sigma * sigma)).exp()
            })
            .collect();
        let sum: f32 = kernel.iter().sum();
        if sum > 0.0 {
            for k in &mut kernel {
                *k /= sum;
            }
        }
        let r = radius as isize;
        let mut tmp = vec![0.0f32; n];
        for (row_in, row_out) in self.px.chunks_exact(w).zip(tmp.chunks_exact_mut(w)) {
            for (x, out) in row_out.iter_mut().enumerate() {
                let mut acc = 0.0;
                for (k, kv) in kernel.iter().enumerate() {
                    let xi = clamp_index(x as isize + k as isize - r, w);
                    acc += kv * row_in.get(xi).copied().unwrap_or(0.0);
                }
                *out = acc;
            }
        }
        let mut out = vec![0.0f32; n];
        for (y, row_out) in out.chunks_exact_mut(w).enumerate() {
            for (k, kv) in kernel.iter().enumerate() {
                let yi = clamp_index(y as isize + k as isize - r, h);
                let Some(src) = tmp.get(yi * w..(yi + 1) * w) else {
                    continue;
                };
                for (o, s) in row_out.iter_mut().zip(src) {
                    *o += kv * s;
                }
            }
        }
        GrayImage { width: w, height: h, px: out }
    }

    /// Shrinks by an integer factor, averaging each `factor x factor` block (a box filter).
    pub fn box_downscale(&self, factor: usize) -> GrayImage {
        if factor <= 1 || factor > MAX_SIDE {
            return self.clone();
        }
        let nw = (self.width / factor).max(1);
        let nh = (self.height / factor).max(1);
        let mut px = Vec::with_capacity(nw.saturating_mul(nh));
        for oy in 0..nh {
            for ox in 0..nw {
                let mut acc = 0.0f64;
                let mut cnt = 0usize;
                for y in oy * factor..((oy + 1) * factor).min(self.height) {
                    for x in ox * factor..((ox + 1) * factor).min(self.width) {
                        if let Some(v) = y.checked_mul(self.width).and_then(|r| r.checked_add(x)).and_then(|i| self.px.get(i)) {
                            acc += f64::from(*v);
                            cnt += 1;
                        }
                    }
                }
                px.push(if cnt > 0 { (acc / cnt as f64) as f32 } else { 0.0 });
            }
        }
        GrayImage { width: nw, height: nh, px }
    }

    /// Resamples to `width x height` bilinearly (no pre-filter; blur first when shrinking a lot).
    pub fn resize_bilinear(&self, width: usize, height: usize) -> GrayImage {
        let width = width.clamp(1, MAX_SIDE);
        let height = height.clamp(1, MAX_SIDE);
        let sx = self.width as f32 / width as f32;
        let sy = self.height as f32 / height as f32;
        let mut px = Vec::with_capacity(width * height);
        for y in 0..height {
            let fy = (y as f32 + 0.5) * sy - 0.5;
            for x in 0..width {
                let fx = (x as f32 + 0.5) * sx - 0.5;
                px.push(self.sample(fx, fy));
            }
        }
        GrayImage { width, height, px }
    }

    /// Variance of the 4-neighbour Laplacian over the interior: a standard sharpness measure
    /// (blurry images have little high-frequency energy).
    pub fn laplacian_variance(&self) -> f64 {
        let (w, h) = (self.width, self.height);
        if w < 3 || h < 3 {
            return 0.0;
        }
        let mut sum = 0.0f64;
        let mut sum2 = 0.0f64;
        let mut count = 0usize;
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let (xi, yi) = (x as isize, y as isize);
                let l = self.pixel(xi - 1, yi) + self.pixel(xi + 1, yi) + self.pixel(xi, yi - 1) + self.pixel(xi, yi + 1) - 4.0 * self.pixel(xi, yi);
                let l = f64::from(l);
                sum += l;
                sum2 += l * l;
                count += 1;
            }
        }
        if count == 0 {
            return 0.0;
        }
        let mean = sum / count as f64;
        (sum2 / count as f64 - mean * mean).max(0.0)
    }

    /// Mean absolute pixel difference to another image of the same size, or `None` when the
    /// sizes differ.
    pub fn mean_abs_diff(&self, other: &GrayImage) -> Option<f64> {
        if self.width != other.width || self.height != other.height || self.px.len() != other.px.len() || self.px.is_empty() {
            return None;
        }
        let sum: f64 = self.px.iter().zip(&other.px).map(|(a, b)| f64::from((a - b).abs())).sum();
        Some(sum / self.px.len() as f64)
    }

    /// Shrinks by the smallest integer factor that brings the longer side to at most `max_side`.
    /// Returns the image and the factor used.
    pub fn downscale_to(&self, max_side: usize) -> (GrayImage, usize) {
        let longest = self.width.max(self.height);
        let factor = longest.div_ceil(max_side.max(1)).max(1);
        (self.box_downscale(factor), factor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_reject_bad_input() {
        assert!(GrayImage::new(0, 4, vec![]).is_err());
        assert!(GrayImage::new(2, 2, vec![0.0; 3]).is_err());
        assert!(GrayImage::new(2, 2, vec![0.0, f32::NAN, 0.0, 0.0]).is_err());
        assert!(GrayImage::new(MAX_SIDE + 1, 1, vec![0.0; MAX_SIDE + 1]).is_err());
        assert!(GrayImage::from_rgba8(2, 2, &[0; 15]).is_err());
        assert!(GrayImage::from_rgba_f32(1, 1, &[0.0, f32::INFINITY, 0.0, 1.0]).is_err());
        let img = GrayImage::from_rgba8(1, 1, &[255, 255, 255, 255]).unwrap();
        assert!((img.px[0] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn filters_keep_size_and_range() {
        let px: Vec<f32> = (0..64).map(|i| (i % 7) as f32 / 7.0).collect();
        let img = GrayImage::new(8, 8, px).unwrap();
        let b = img.gaussian_blur(1.5);
        assert_eq!((b.width, b.height, b.px.len()), (8, 8, 64));
        assert!(b.px.iter().all(|v| (0.0..=1.0).contains(v)));
        let d = img.box_downscale(3);
        assert_eq!((d.width, d.height), (2, 2));
        let r = img.resize_bilinear(5, 3);
        assert_eq!(r.px.len(), 15);
        assert!(img.laplacian_variance() > b.laplacian_variance());
        // Hostile struct literal: no panic.
        let broken = GrayImage { width: 5, height: 5, px: vec![] };
        assert_eq!(broken.pixel(2, 2), 0.0);
        let _ = broken.gaussian_blur(2.0);
        let _ = broken.laplacian_variance();
    }
}
