//! The offline short-time Fourier transform every clip tool shares: Hann windows, frames centred
//! on multiples of the hop, and weighted overlap-add resynthesis normalised by the summed squared
//! window, so an unedited spectrum gives the clip back and masks that sum to one give parts that
//! sum to the clip.

use crate::fft::{Fft, hann};
use crate::{at, clean};

/// A transform size and hop.
#[derive(Clone, Debug)]
pub struct Stft {
    fft: Fft,
    win: Vec<f32>,
    hop: usize,
}

/// The short-time spectrum of one clip: `frames × bins` complex values, row-major by frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    /// Transform size.
    pub n: usize,
    pub hop: usize,
    /// `n / 2 + 1`.
    pub bins: usize,
    pub frames: usize,
    /// Samples in the clip it came from.
    pub len: usize,
    pub re: Vec<f32>,
    pub im: Vec<f32>,
}

impl Spec {
    /// The index of bin `k` of frame `t`, if it exists.
    #[inline]
    pub fn idx(&self, t: usize, k: usize) -> Option<usize> {
        (t < self.frames && k < self.bins).then_some(t * self.bins + k)
    }

    /// The magnitude of bin `k` of frame `t` (0 outside).
    #[inline]
    pub fn mag(&self, t: usize, k: usize) -> f32 {
        self.idx(t, k).map_or(0.0, |i| {
            let (r, m) = (at(&self.re, i), at(&self.im, i));
            (r * r + m * m).sqrt()
        })
    }

    /// Every magnitude, `frames × bins`.
    pub fn mags(&self) -> Vec<f32> {
        self.re.iter().zip(&self.im).map(|(r, m)| (r * r + m * m).sqrt()).collect()
    }

    /// The frequency of bin `k` at `sample_rate`.
    pub fn freq(&self, k: usize, sample_rate: u32) -> f64 {
        k as f64 * f64::from(sample_rate) / self.n.max(1) as f64
    }

    /// The bin nearest `hz`, held to the spectrum.
    pub fn bin(&self, hz: f64, sample_rate: u32) -> usize {
        let b = hz * self.n as f64 / f64::from(sample_rate.max(1));
        if b.is_finite() && b > 0.0 { (b.round() as usize).min(self.bins.saturating_sub(1)) } else { 0 }
    }

    /// This spectrum with every bin scaled by `mask` (`frames × bins`; missing entries read 0).
    pub fn masked(&self, mask: &[f32]) -> Spec {
        let mut s = self.clone();
        for ((r, m), g) in s.re.iter_mut().zip(s.im.iter_mut()).zip(mask.iter().chain(std::iter::repeat(&0.0))) {
            let g = if g.is_finite() { *g } else { 0.0 };
            *r *= g;
            *m *= g;
        }
        s
    }
}

impl Stft {
    /// A transform of `n` points (a power of two from 64 to 16384) with hop `n / overlap`.
    pub fn new(n: usize, overlap: usize) -> Stft {
        let fft = Fft::new(n.clamp(64, 16_384));
        let n = fft.len();
        Stft { win: hann(n), hop: (n / overlap.clamp(2, 16)).max(1), fft }
    }

    /// The usual analysis for `sample_rate`: about 43 ms windows with 75 % overlap.
    pub fn for_rate(sample_rate: u32) -> Stft {
        let n = (f64::from(crate::rate(sample_rate)) * 0.043) as usize;
        Stft::new(n.next_power_of_two(), 4)
    }

    pub fn n(&self) -> usize {
        self.fft.len()
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    pub fn window(&self) -> &[f32] {
        &self.win
    }

    /// The windowed transform of `x` centred on sample `centre` (zeros outside the clip), into
    /// `re` and `im` (resized to `n`).
    pub fn frame_at(&self, x: &[f32], centre: i64, re: &mut Vec<f32>, im: &mut Vec<f32>) {
        let n = self.n();
        re.clear();
        re.resize(n, 0.0);
        im.clear();
        im.resize(n, 0.0);
        let start = centre - (n / 2) as i64;
        for (j, (r, w)) in re.iter_mut().zip(&self.win).enumerate() {
            let s = start + j as i64;
            if s >= 0 {
                *r = clean(at(x, s as usize)) * w;
            }
        }
        self.fft.run(re, im, false);
    }

    /// The short-time spectrum of `x`.
    pub fn analyse(&self, x: &[f32]) -> Spec {
        let (n, hop) = (self.n(), self.hop);
        let bins = n / 2 + 1;
        let frames = x.len() / hop + 1;
        let mut spec = Spec { n, hop, bins, frames, len: x.len(), re: Vec::with_capacity(frames * bins), im: Vec::with_capacity(frames * bins) };
        let (mut re, mut im) = (Vec::new(), Vec::new());
        for t in 0..frames {
            self.frame_at(x, (t * hop) as i64, &mut re, &mut im);
            spec.re.extend_from_slice(re.get(..bins).unwrap_or_default());
            spec.im.extend_from_slice(im.get(..bins).unwrap_or_default());
        }
        spec
    }

    /// The clip a spectrum describes (weighted overlap-add).
    pub fn synthesise(&self, spec: &Spec) -> Vec<f32> {
        let n = self.n();
        if spec.n != n || spec.hop != self.hop {
            return vec![0.0; spec.len];
        }
        let (bins, hop) = (spec.bins, spec.hop);
        let mut out = vec![0.0f32; spec.len];
        let mut wsum = vec![0.0f32; spec.len];
        let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
        for t in 0..spec.frames {
            let row = t * bins;
            for k in 0..bins {
                re[k] = at(&spec.re, row + k);
                im[k] = at(&spec.im, row + k);
            }
            for k in 1..n / 2 {
                re[n - k] = re[k];
                im[n - k] = -im[k];
            }
            self.fft.run(&mut re, &mut im, true);
            let start = (t * hop) as i64 - (n / 2) as i64;
            for (j, (r, w)) in re.iter().zip(&self.win).enumerate() {
                let s = start + j as i64;
                if s >= 0
                    && let (Some(o), Some(ws)) = (out.get_mut(s as usize), wsum.get_mut(s as usize))
                {
                    *o += r * w;
                    *ws += w * w;
                }
            }
        }
        for (o, w) in out.iter_mut().zip(&wsum) {
            *o = if *w > 1e-6 { clean(*o / w) } else { 0.0 };
        }
        out
    }
}

/// The principal value of an angle, in -π..π.
#[inline]
pub fn princarg(p: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if !p.is_finite() {
        return 0.0;
    }
    p - TAU * ((p + PI) / TAU).floor()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn an_unedited_spectrum_gives_the_clip_back() {
        let x = noise(20_000, 0.5, 3);
        let s = Stft::new(1024, 4);
        let y = s.synthesise(&s.analyse(&x));
        assert_eq!(y.len(), x.len());
        let err: f32 = x.iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-3, "{err}");
    }

    #[test]
    fn complementary_masks_sum_to_the_clip() {
        let x = noise(10_000, 0.5, 4);
        let s = Stft::new(512, 4);
        let spec = s.analyse(&x);
        let m: Vec<f32> = (0..spec.re.len()).map(|i| (i % 7) as f32 / 7.0).collect();
        let inv: Vec<f32> = m.iter().map(|g| 1.0 - g).collect();
        let (a, b) = (s.synthesise(&spec.masked(&m)), s.synthesise(&spec.masked(&inv)));
        let err: f32 = x.iter().zip(a.iter().zip(&b)).map(|(x, (a, b))| (x - a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-3, "{err}");
    }

    #[test]
    fn hostile_input_is_silence() {
        let s = Stft::new(256, 4);
        let y = s.synthesise(&s.analyse(&[f32::NAN, f32::INFINITY, 1e30]));
        assert!(y.iter().all(|v| v.is_finite()));
        assert!(s.synthesise(&Spec::default()).is_empty());
        assert!((princarg(7.0) - (7.0 - std::f32::consts::TAU)).abs() < 1e-5);
    }
}
