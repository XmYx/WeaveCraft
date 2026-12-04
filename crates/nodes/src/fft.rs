//! A small in-place radix-2 complex FFT for the spectral nodes (and Foley matching).
//!
//! craft-audio-dsp has an equivalent planned FFT, but it is crate-private (`pub(crate) mod fft`);
//! making it public there is recorded as an API gap in docs/ROADMAP.md, and this copy goes when
//! it is.

use std::f32::consts::TAU;

/// A planned transform of one power-of-two size.
#[derive(Clone, Debug)]
pub struct Fft {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<usize>,
}

impl Fft {
    /// A transform of `n` points, rounded up to a power of two between 4 and 65536.
    pub fn new(n: usize) -> Fft {
        let n = n.clamp(4, 1 << 16).next_power_of_two();
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let (cos, sin) = (0..n / 2).map(|k| (TAU * k as f32 / n as f32).sin_cos()).map(|(s, c)| (c, s)).unzip();
        Fft { n, cos, sin, rev }
    }

    pub fn len(&self) -> usize {
        self.n
    }

    /// Never true: a transform has at least four points.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Transforms `re` and `im` in place (both `len()` long); `inverse` also scales by 1/n.
    pub fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        if re.len() != self.n || im.len() != self.n {
            return;
        }
        for (i, &j) in self.rev.iter().enumerate() {
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { 1.0 } else { -1.0 };
        let mut half = 1;
        while half < self.n {
            let step = self.n / (half * 2);
            for start in (0..self.n).step_by(half * 2) {
                for k in 0..half {
                    let (c, s) = (self.cos.get(k * step).copied().unwrap_or(1.0), sign * self.sin.get(k * step).copied().unwrap_or(0.0));
                    let (a, b) = (start + k, start + k + half);
                    let (br, bi) = (re.get(b).copied().unwrap_or(0.0), im.get(b).copied().unwrap_or(0.0));
                    let tr = br * c - bi * s;
                    let ti = br * s + bi * c;
                    let (ar, ai) = (re.get(a).copied().unwrap_or(0.0), im.get(a).copied().unwrap_or(0.0));
                    if let (Some(x), Some(y)) = (re.get_mut(b), im.get_mut(b)) {
                        *x = ar - tr;
                        *y = ai - ti;
                    }
                    if let (Some(x), Some(y)) = (re.get_mut(a), im.get_mut(a)) {
                        *x = ar + tr;
                        *y = ai + ti;
                    }
                }
            }
            half *= 2;
        }
        if inverse {
            let k = 1.0 / self.n as f32;
            re.iter_mut().chain(im.iter_mut()).for_each(|v| *v *= k);
        }
    }
}

/// A periodic Hann window of `n` points.
pub fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|k| 0.5 - 0.5 * (TAU * k as f32 / n as f32).cos()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_lands_in_its_bin_and_comes_back() {
        let f = Fft::new(64);
        let x: Vec<f32> = (0..64).map(|k| (TAU * 5.0 * k as f32 / 64.0).sin()).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; 64]);
        f.run(&mut re, &mut im, false);
        let mags: Vec<f32> = re.iter().zip(&im).map(|(a, b)| (a * a + b * b).sqrt()).collect();
        let peak = mags.iter().take(32).enumerate().fold((0, 0.0f32), |m, (k, v)| if *v > m.1 { (k, *v) } else { m });
        assert_eq!(peak.0, 5);
        f.run(&mut re, &mut im, true);
        assert!(re.iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-4));
    }
}
