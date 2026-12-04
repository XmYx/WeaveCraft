//! The signal processing around the stem separation network, on the processor: the short-time
//! Fourier transform and its inverse with the conventions the network was trained with (periodic
//! Hann window, centred frames with mirrored edges, both directions scaled by `1/√n`), and a
//! band-limited resampler between the clip's rate and the model's.

use std::f64::consts::PI;

/// A complex spectrogram: `bins × frames`, stored bin-major (`re[bin * frames + frame]`).
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrogram {
    pub bins: usize,
    pub frames: usize,
    pub re: Vec<f32>,
    pub im: Vec<f32>,
}

impl Spectrogram {
    pub fn zeros(bins: usize, frames: usize) -> Spectrogram {
        Spectrogram { bins, frames, re: vec![0.0; bins * frames], im: vec![0.0; bins * frames] }
    }
}

/// An in-place radix-2 FFT of `re`/`im` (length a power of two; other lengths are left as they
/// are); `inverse` conjugates the twiddles and does not scale.
pub fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len().min(im.len());
    if n < 2 || !n.is_power_of_two() {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let step = sign * 2.0 * PI / len as f64;
        let half = len / 2;
        let twiddles: Vec<(f64, f64)> = (0..half).map(|k| (step * k as f64).sin_cos()).collect();
        for start in (0..n).step_by(len) {
            for (k, (s, c)) in twiddles.iter().enumerate() {
                let (a, b) = (start + k, start + k + half);
                let (br, bi) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                re[b] = re[a] - br;
                im[b] = im[a] - bi;
                re[a] += br;
                im[a] += bi;
            }
        }
        len <<= 1;
    }
}

/// The periodic Hann window of length `n`.
pub fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()).collect()
}

/// `x` padded by mirroring (the edge sample is not repeated) with `left` and `right` samples.
/// A signal shorter than the padding is mirrored back and forth; an empty one pads with silence.
pub fn reflect(x: &[f32], left: usize, right: usize) -> Vec<f32> {
    let n = x.len();
    if n == 0 {
        return vec![0.0; left + right];
    }
    if n == 1 {
        return vec![x[0]; left + right + 1];
    }
    let period = 2 * (n as i64 - 1);
    let at = |i: i64| -> f32 {
        let m = i.rem_euclid(period);
        let k = if m < n as i64 { m } else { period - m };
        x.get(k as usize).copied().unwrap_or(0.0)
    };
    (0..(n + left + right) as i64).map(|i| at(i - left as i64)).collect()
}

/// The one-sided spectrogram of `x`: frames every `hop` samples of an `n`-sample periodic Hann
/// window, centred (the signal mirrored by `n/2` at both ends), scaled by `1/√n`; `n/2 + 1` bins.
pub fn stft(x: &[f32], n: usize, hop: usize) -> Spectrogram {
    let hop = hop.max(1);
    let padded = reflect(x, n / 2, n / 2);
    let frames = if padded.len() >= n { 1 + (padded.len() - n) / hop } else { 0 };
    let bins = n / 2 + 1;
    let window = hann(n);
    let norm = 1.0 / (n as f64).sqrt();
    let mut out = Spectrogram::zeros(bins, frames);
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    for t in 0..frames {
        for (i, (r, w)) in re.iter_mut().zip(&window).enumerate() {
            *r = f64::from(padded.get(t * hop + i).copied().unwrap_or(0.0)) * w;
        }
        im.fill(0.0);
        fft(&mut re, &mut im, false);
        for k in 0..bins {
            out.re[k * frames + t] = (re[k] * norm) as f32;
            out.im[k * frames + t] = (im[k] * norm) as f32;
        }
    }
    out
}

/// The inverse of [`stft`] for a spectrogram of `n/2 + 1` bins: each frame back to samples
/// (scaled by `√n`), windowed, overlap-added and divided by the summed squared window, the
/// centring removed, `length` samples long.
pub fn istft(z: &Spectrogram, hop: usize, length: usize) -> Vec<f32> {
    let n = 2 * z.bins.saturating_sub(1);
    if n < 2 || !n.is_power_of_two() || z.frames == 0 || z.re.len() < z.bins * z.frames || z.im.len() < z.bins * z.frames {
        return vec![0.0; length];
    }
    let hop = hop.max(1);
    let window = hann(n);
    let scale = (n as f64).sqrt() / n as f64;
    let total = n + hop * (z.frames - 1);
    let mut acc = vec![0.0f64; total];
    let mut wsum = vec![0.0f64; total];
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    for t in 0..z.frames {
        for k in 0..z.bins {
            re[k] = f64::from(z.re[k * z.frames + t]);
            im[k] = f64::from(z.im[k * z.frames + t]);
        }
        // A real signal's spectrum: the imaginary parts at 0 and n/2 do not exist.
        im[0] = 0.0;
        im[n / 2] = 0.0;
        for k in 1..n / 2 {
            re[n - k] = re[k];
            im[n - k] = -im[k];
        }
        fft(&mut re, &mut im, true);
        for (i, w) in window.iter().enumerate() {
            acc[t * hop + i] += re[i] * scale * w;
            wsum[t * hop + i] += w * w;
        }
    }
    let start = n / 2;
    (0..length)
        .map(|i| match (acc.get(start + i), wsum.get(start + i)) {
            (Some(a), Some(w)) if *w > 1e-11 => (a / w) as f32,
            _ => 0.0,
        })
        .collect()
}

/// Half-width of the resampler's kernel, in periods of the lower rate.
const TAPS: f64 = 24.0;

/// `x` at rate `from` resampled to rate `to` by Hann-windowed sinc interpolation, band-limited
/// below the lower rate's Nyquist frequency. The length scales with the rates.
pub fn resample(x: &[f32], from: f64, to: f64) -> Vec<f32> {
    if !(from.is_finite() && to.is_finite() && from > 0.0 && to > 0.0) || (from - to).abs() < 1e-9 || x.is_empty() {
        return x.to_vec();
    }
    let ratio = to / from;
    let out_len = ((x.len() as f64) * ratio).round().max(1.0) as usize;
    let cutoff = ratio.min(1.0) * 0.98;
    let half = TAPS / cutoff;
    let last = x.len() - 1;
    (0..out_len)
        .map(|i| {
            let t = i as f64 / ratio;
            let lo = (t - half).ceil().max(0.0) as usize;
            let hi = ((t + half).floor().max(0.0) as usize).min(last);
            let mut sum = 0.0f64;
            for (k, v) in x.iter().enumerate().take(hi + 1).skip(lo) {
                let d = t - k as f64;
                let arg = PI * cutoff * d;
                let sinc = if arg.abs() < 1e-12 { 1.0 } else { arg.sin() / arg };
                let w = 0.5 + 0.5 * (PI * d / half).cos();
                sum += f64::from(*v) * cutoff * sinc * w;
            }
            sum as f32
        })
        .collect()
}
