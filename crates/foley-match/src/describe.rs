//! What a sound is like, as numbers that compare: its spectral shape on a mel scale, brightness,
//! noisiness, spectral change and envelope. Level is kept apart, so loudness does not decide a
//! match.

use weavecraft_nodes::fft::{Fft, hann};

/// Mel bands.
pub const BANDS: usize = 32;
const N: usize = 1024;
const HOP: usize = 512;
/// Frames quieter than the loudest by more than this are left out of the spectral averages.
const ACTIVE_DB: f32 = 50.0;

/// A sound's description.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Descriptor {
    /// Mean level per mel band over the active frames, in dB relative to the mean of all bands.
    pub shape: Vec<f32>,
    /// How much each band varies over time, in dB.
    pub spread: Vec<f32>,
    /// Spectral centroid, in octaves above 20 Hz.
    pub centroid: f32,
    /// Spectral flatness, 0 (tonal) to 1 (noise).
    pub flatness: f32,
    /// Mean positive change of the mel spectrum between frames, in dB.
    pub flux: f32,
    /// Seconds from 20 dB under the peak to the peak, as log10(1 + ms).
    pub attack: f32,
    /// How fast it fades after the peak, as log10(1 + dB per second).
    pub decay: f32,
    /// Share of frames within 30 dB of the peak.
    pub active: f32,
    /// Onsets per second.
    pub onsets: f32,
    /// Overall level, dB RMS.
    pub level: f32,
}

fn mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

/// Triangular mel filters over the `N / 2 + 1` bins at `rate`.
fn filters(rate: f32) -> Vec<Vec<(usize, f32)>> {
    let top = (rate * 0.5).min(16_000.0);
    let (lo, hi) = (mel(50.0), mel(top));
    let edges: Vec<f32> = (0..BANDS + 2).map(|i| hz(lo + (hi - lo) * i as f32 / (BANDS + 1) as f32)).collect();
    let bin_hz = rate / N as f32;
    (0..BANDS)
        .map(|b| {
            let (l, c, r) = (edges[b], edges[b + 1], edges[b + 2]);
            let mut taps = Vec::new();
            for k in 0..=N / 2 {
                let f = k as f32 * bin_hz;
                let w = if f > l && f <= c {
                    (f - l) / (c - l).max(1e-6)
                } else if f > c && f < r {
                    (r - f) / (r - c).max(1e-6)
                } else {
                    0.0
                };
                if w > 0.0 {
                    taps.push((k, w));
                }
            }
            if taps.is_empty() {
                // A band narrower than a bin takes the nearest bin.
                taps.push((((c / bin_hz).round() as usize).min(N / 2), 1.0));
            }
            taps
        })
        .collect()
}

fn db(p: f32) -> f32 {
    10.0 * p.max(1e-12).log10()
}

/// Describes `samples` at `rate`.
pub fn describe(samples: &[f32], rate: f64) -> Descriptor {
    let rate = rate as f32;
    let fft = Fft::new(N);
    let win = hann(N);
    let bank = filters(rate);
    let frames = if samples.len() > N { (samples.len() - N) / HOP + 1 } else { 1 };
    let mut mels: Vec<[f32; BANDS]> = Vec::with_capacity(frames);
    let mut energy = Vec::with_capacity(frames);
    let mut centroid = Vec::with_capacity(frames);
    let mut flatness = Vec::with_capacity(frames);
    let (mut re, mut im) = (vec![0.0f32; N], vec![0.0f32; N]);
    for f in 0..frames {
        let start = f * HOP;
        for k in 0..N {
            re[k] = samples.get(start + k).copied().unwrap_or(0.0) * win[k];
            im[k] = 0.0;
        }
        fft.run(&mut re, &mut im, false);
        let power: Vec<f32> = (0..=N / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect();
        let total: f32 = power.iter().sum();
        energy.push(db(total / N as f32));
        let mut m = [0.0f32; BANDS];
        for (b, taps) in bank.iter().enumerate() {
            m[b] = db(taps.iter().map(|&(k, w)| power.get(k).copied().unwrap_or(0.0) * w).sum());
        }
        mels.push(m);
        let weighted: f32 = power.iter().enumerate().map(|(k, p)| p * k as f32 * rate / N as f32).sum();
        centroid.push(if total > 1e-12 { ((weighted / total).max(20.0) / 20.0).log2() } else { 0.0 });
        let n = power.len() as f32;
        let geo = (power.iter().map(|p| p.max(1e-12).ln()).sum::<f32>() / n).exp();
        let arith = total / n;
        flatness.push(if arith > 1e-12 { (geo / arith).clamp(0.0, 1.0) } else { 0.0 });
    }
    let peak = energy.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let active: Vec<usize> = (0..frames).filter(|&f| energy[f] > peak - ACTIVE_DB).collect();
    let n_act = active.len().max(1) as f32;
    let mut shape = vec![0.0f32; BANDS];
    for &f in &active {
        for b in 0..BANDS {
            shape[b] += mels[f][b] / n_act;
        }
    }
    let mut spread = vec![0.0f32; BANDS];
    for &f in &active {
        for b in 0..BANDS {
            spread[b] += (mels[f][b] - shape[b]).powi(2) / n_act;
        }
    }
    spread.iter_mut().for_each(|v| *v = v.sqrt());
    let mean_level = shape.iter().sum::<f32>() / BANDS as f32;
    shape.iter_mut().for_each(|v| *v -= mean_level);
    let avg = |v: &[f32]| active.iter().map(|&f| v.get(f).copied().unwrap_or(0.0)).sum::<f32>() / n_act;
    let mut flux = 0.0f32;
    for w in active.windows(2) {
        let (a, b) = (&mels[w[0]], &mels[w[1]]);
        flux += a.iter().zip(b).map(|(x, y)| (y - x).max(0.0)).sum::<f32>() / BANDS as f32;
    }
    flux /= (active.len().saturating_sub(1)).max(1) as f32;

    // Envelope.
    let hop_s = HOP as f32 / rate;
    let peak_at = energy.iter().enumerate().fold((0, f32::NEG_INFINITY), |m, (i, v)| if *v > m.1 { (i, *v) } else { m }).0;
    let start = (0..=peak_at).rev().find(|&i| energy[i] < peak - 20.0).map_or(0, |i| i + 1);
    let attack_ms = (peak_at - start) as f32 * hop_s * 1000.0;
    let tail: Vec<(f32, f32)> = (peak_at..frames).take_while(|&i| energy[i] > peak - 40.0).map(|i| ((i - peak_at) as f32 * hop_s, energy[i])).collect();
    let decay = if tail.len() >= 3 {
        let n = tail.len() as f32;
        let (mx, my) = (tail.iter().map(|t| t.0).sum::<f32>() / n, tail.iter().map(|t| t.1).sum::<f32>() / n);
        let cov: f32 = tail.iter().map(|t| (t.0 - mx) * (t.1 - my)).sum();
        let var: f32 = tail.iter().map(|t| (t.0 - mx).powi(2)).sum();
        if var > 1e-9 { (-cov / var).max(0.0) } else { 0.0 }
    } else {
        200.0
    };
    let sounding = energy.iter().filter(|e| **e > peak - 30.0).count() as f32 / frames.max(1) as f32;
    let seconds = (samples.len() as f32 / rate).max(1e-3);
    let onsets = crate::drive::onsets(samples, f64::from(rate)).len() as f32 / seconds;
    let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    Descriptor {
        shape,
        spread,
        centroid: avg(&centroid),
        flatness: avg(&flatness),
        flux,
        attack: (1.0 + attack_ms).log10(),
        decay: (1.0 + decay).log10(),
        active: sounding,
        onsets,
        level: 20.0 * rms.max(1e-9).log10(),
    }
}

/// How far apart two descriptions are (0 when identical). Each part is scaled by a just
/// noticeable step, so no part decides alone.
pub fn distance(a: &Descriptor, b: &Descriptor) -> f64 {
    let mean_sq = |x: &[f32], y: &[f32], unit: f32| {
        let n = x.len().min(y.len()).max(1);
        x.iter().zip(y).map(|(p, q)| ((p - q) / unit).powi(2)).sum::<f32>() / n as f32
    };
    let sq = |p: f32, q: f32, unit: f32| ((p - q) / unit).powi(2);
    let d = 2.0 * mean_sq(&a.shape, &b.shape, 6.0)
        + mean_sq(&a.spread, &b.spread, 6.0)
        + sq(a.centroid, b.centroid, 0.5)
        + sq(a.flatness, b.flatness, 0.15)
        + sq(a.flux, b.flux, 3.0)
        + sq(a.attack, b.attack, 0.4)
        + sq(a.decay, b.decay, 0.3)
        + sq(a.active, b.active, 0.25)
        + sq(a.onsets, b.onsets, 1.5);
    f64::from(d.sqrt())
}
