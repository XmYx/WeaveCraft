//! Greyscale images in pixel coordinates (pixel centres at integers, rows top to bottom), with
//! bilinear sampling, gradients and Gaussian pyramids.

use crate::limits::MAX_SIDE;

/// A greyscale image of `f32` intensities.
#[derive(Clone, Debug, PartialEq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Gray {
    /// A black image; sides are held to `1..=MAX_SIDE`.
    pub fn new(width: usize, height: usize) -> Gray {
        let (width, height) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        Gray { width, height, data: vec![0.0; width * height] }
    }

    /// An image from a function of the pixel position.
    pub fn from_fn(width: usize, height: usize, f: impl Fn(usize, usize) -> f32) -> Gray {
        let mut g = Gray::new(width, height);
        for y in 0..g.height {
            for x in 0..g.width {
                let v = f(x, y);
                g.data[y * g.width + x] = if v.is_finite() { v } else { 0.0 };
            }
        }
        g
    }

    /// An image from a buffer of `width * height` values; a short buffer pads with black and
    /// non-finite values read as black.
    pub fn from_vec(width: usize, height: usize, data: &[f32]) -> Gray {
        let mut g = Gray::new(width, height);
        for (o, v) in g.data.iter_mut().zip(data) {
            *o = if v.is_finite() { *v } else { 0.0 };
        }
        g
    }

    /// The pixel at `x`, `y`, clamped to the edges.
    pub fn get(&self, x: i64, y: i64) -> f32 {
        let x = x.clamp(0, self.width as i64 - 1) as usize;
        let y = y.clamp(0, self.height as i64 - 1) as usize;
        self.data.get(y * self.width + x).copied().unwrap_or(0.0)
    }

    /// Sets the pixel at `x`, `y` when it is inside the image.
    pub fn set(&mut self, x: usize, y: usize, v: f32) {
        if x < self.width
            && let Some(p) = self.data.get_mut(y * self.width + x)
        {
            *p = if v.is_finite() { v } else { 0.0 };
        }
    }

    /// True when `x`, `y` lies at least `margin` pixels inside the image.
    pub fn inside(&self, x: f64, y: f64, margin: f64) -> bool {
        x.is_finite() && y.is_finite() && x >= margin && y >= margin && x <= self.width as f64 - 1.0 - margin && y <= self.height as f64 - 1.0 - margin
    }

    /// Bilinear sample at pixel position `x`, `y`, clamped to the edges.
    pub fn sample(&self, x: f64, y: f64) -> f32 {
        let x = if x.is_finite() { x.clamp(-1.0, self.width as f64) } else { 0.0 };
        let y = if y.is_finite() { y.clamp(-1.0, self.height as f64) } else { 0.0 };
        let (x0, y0) = (x.floor(), y.floor());
        let (tx, ty) = ((x - x0) as f32, (y - y0) as f32);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let a = self.get(x0, y0);
        let b = self.get(x0 + 1, y0);
        let c = self.get(x0, y0 + 1);
        let d = self.get(x0 + 1, y0 + 1);
        let top = a + (b - a) * tx;
        let bottom = c + (d - c) * tx;
        top + (bottom - top) * ty
    }

    /// The intensity gradient at `x`, `y` by central differences of bilinear samples.
    pub fn grad(&self, x: f64, y: f64) -> (f32, f32) {
        let gx = (self.sample(x + 1.0, y) - self.sample(x - 1.0, y)) * 0.5;
        let gy = (self.sample(x, y + 1.0) - self.sample(x, y - 1.0)) * 0.5;
        (gx, gy)
    }

    /// The image blurred with the 5-tap binomial kernel and halved in each direction.
    pub fn half(&self) -> Gray {
        const K: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
        let (w, h) = (self.width, self.height);
        let mut tmp = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut s = 0.0;
                for (k, wgt) in K.iter().enumerate() {
                    s += wgt * self.get(x as i64 + k as i64 - 2, y as i64);
                }
                tmp[y * w + x] = s;
            }
        }
        let blurred = Gray { width: w, height: h, data: tmp };
        let (hw, hh) = (w.div_ceil(2).max(1), h.div_ceil(2).max(1));
        let mut out = Gray::new(hw, hh);
        for y in 0..hh {
            for x in 0..hw {
                let mut s = 0.0;
                for (k, wgt) in K.iter().enumerate() {
                    s += wgt * blurred.get(2 * x as i64, 2 * y as i64 + k as i64 - 2);
                }
                out.data[y * hw + x] = s;
            }
        }
        out
    }

    /// The mean intensity.
    pub fn mean(&self) -> f32 {
        if self.data.is_empty() {
            return 0.0;
        }
        (self.data.iter().map(|v| f64::from(*v)).sum::<f64>() / self.data.len() as f64) as f32
    }
}

/// A Gaussian pyramid, finest level first.
#[derive(Clone, Debug, PartialEq)]
pub struct Pyramid {
    pub levels: Vec<Gray>,
}

impl Pyramid {
    /// Up to `levels` levels (at least one), stopping before a side drops below 12 pixels.
    pub fn build(img: &Gray, levels: usize) -> Pyramid {
        let mut v = vec![img.clone()];
        for _ in 1..levels.clamp(1, 12) {
            let Some(last) = v.last() else { break };
            if last.width < 24 || last.height < 24 {
                break;
            }
            let next = last.half();
            v.push(next);
        }
        Pyramid { levels: v }
    }

    /// The finest level.
    pub fn base(&self) -> Option<&Gray> {
        self.levels.first()
    }
}

/// An RGBA image in linear light (straight alpha), in pixel coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub px: Vec<[f32; 4]>,
}

impl Rgba {
    /// A transparent image; sides are held to `1..=MAX_SIDE`.
    pub fn new(width: usize, height: usize) -> Rgba {
        let (width, height) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        Rgba { width, height, px: vec![[0.0; 4]; width * height] }
    }

    /// The pixel at `x`, `y`, clamped to the edges.
    pub fn get(&self, x: i64, y: i64) -> [f32; 4] {
        let x = x.clamp(0, self.width as i64 - 1) as usize;
        let y = y.clamp(0, self.height as i64 - 1) as usize;
        self.px.get(y * self.width + x).copied().unwrap_or([0.0; 4])
    }

    /// Bilinear sample at pixel position `x`, `y`, clamped to the edges.
    pub fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        let x = if x.is_finite() { x.clamp(-1.0, self.width as f64) } else { 0.0 };
        let y = if y.is_finite() { y.clamp(-1.0, self.height as f64) } else { 0.0 };
        let (x0, y0) = (x.floor(), y.floor());
        let (tx, ty) = ((x - x0) as f32, (y - y0) as f32);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let (a, b, c, d) = (self.get(x0, y0), self.get(x0 + 1, y0), self.get(x0, y0 + 1), self.get(x0 + 1, y0 + 1));
        let mut out = [0.0; 4];
        for (k, o) in out.iter_mut().enumerate() {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bottom = c[k] + (d[k] - c[k]) * tx;
            *o = top + (bottom - top) * ty;
        }
        out
    }

    /// The luminance image.
    pub fn luma(&self) -> Gray {
        let data: Vec<f32> = self.px.iter().map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).collect();
        Gray::from_vec(self.width, self.height, &data)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A smooth textured test pattern, shifted by `(dx, dy)` pixels.
    pub fn texture(w: usize, h: usize, dx: f64, dy: f64) -> Gray {
        Gray::from_fn(w, h, |x, y| {
            let (x, y) = (x as f64 - dx, y as f64 - dy);
            (0.5 + 0.2 * (x * 0.21).sin() * (y * 0.17).cos() + 0.15 * ((x + 2.0 * y) * 0.09).sin() + 0.1 * (x * 0.05 - y * 0.11).cos()) as f32
        })
    }

    #[test]
    fn sampling_interpolates_and_clamps() {
        let g = Gray::from_vec(2, 1, &[0.0, 1.0]);
        assert!((g.sample(0.5, 0.0) - 0.5).abs() < 1e-6);
        assert_eq!(g.sample(-5.0, 0.0), 0.0);
        assert_eq!(g.sample(f64::NAN, f64::INFINITY), 0.0);
        assert_eq!(Gray::new(0, 0).data.len(), 1);
    }

    #[test]
    fn a_pyramid_halves_each_level() {
        let p = Pyramid::build(&texture(100, 80, 0.0, 0.0), 4);
        assert_eq!(p.levels.len(), 3);
        assert_eq!((p.levels[1].width, p.levels[1].height), (50, 40));
        assert!((p.levels[1].mean() - p.levels[0].mean()).abs() < 0.02);
    }

    #[test]
    fn gradients_point_uphill() {
        let g = Gray::from_fn(10, 10, |x, _| x as f32 * 0.1);
        let (gx, gy) = g.grad(5.0, 5.0);
        assert!((gx - 0.1).abs() < 1e-6 && gy.abs() < 1e-6);
    }
}
