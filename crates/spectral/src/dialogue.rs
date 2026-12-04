//! Dialogue isolation: keeps speech and removes the background around it (room tone, hum, wind,
//! traffic, music beds), as a soft mask so dialogue and background sum back to the clip.
//!
//! The background's spectrum is tracked by minimum statistics (Martin 2001: the noise floor is
//! the minimum of the smoothed power over about 1.5 s, which speech pauses reach). Each bin's gain
//! is the decision-directed Wiener gain (Ephraim and Malah 1984), which follows speech onsets
//! without the "musical noise" of a plain spectral subtraction. Voiced speech is then confirmed
//! by its harmonic comb (the predominant pitch between 70 and 400 Hz), whose bins keep more gain,
//! and frames with no speech in the voice band are turned down further.

use crate::model::AudioModel;
use crate::separate::{comb, predominant};
use crate::stft::{Spec, Stft};
use crate::{at, clean};

/// Noise floor bias: the minimum of a smoothed power underestimates the mean.
const BIAS: f32 = 1.6;
/// Decision-directed smoothing.
const ALPHA: f32 = 0.98;

/// A dialogue mask (0..1 per bin, `frames × bins`) for `spec`; `strength` 0 keeps everything,
/// 1 removes as much background as it can.
pub fn mask(spec: &Spec, sr: u32, strength: f32) -> Vec<f32> {
    let strength = if strength.is_finite() { strength.clamp(0.0, 1.0) } else { 1.0 };
    let (frames, bins) = (spec.frames, spec.bins);
    let mags = spec.mags();
    let power: Vec<f32> = mags.iter().map(|m| m * m).collect();
    let fps = f64::from(sr) / spec.hop.max(1) as f64;
    let noise = floor(&power, frames, bins, ((1.5 * fps) as usize).max(4));
    let pitch = predominant(spec, &mags, sr, 70.0, 400.0);
    let (lo, hi) = (spec.bin(300.0, sr), spec.bin(3400.0, sr).max(1));
    let mut g = vec![0.0f32; frames * bins];
    let mut prev_g = vec![1.0f32; bins];
    let mut prev_gamma = vec![1.0f32; bins];
    let mut row = vec![0.0f32; bins];
    for t in 0..frames {
        let (f0, sal) = pitch.get(t).copied().unwrap_or((0.0, 0.0));
        let voiced = sal > 0.2;
        if voiced {
            comb(spec, sr, f0, 70.0, 8000.0, &mut row);
        } else {
            row.iter_mut().for_each(|v| *v = 0.0);
        }
        // band power against band floor, so a few strong partials count as much as broadband energy
        let band_p: f32 = (lo..hi).map(|k| at(&power, t * bins + k)).sum();
        let band_n: f32 = (lo..hi).map(|k| at(&noise, t * bins + k)).sum();
        let speech = voiced || band_p > band_n.max(1e-20) * 2.0;
        for k in 0..bins {
            let i = t * bins + k;
            let gamma = (at(&power, i) / at(&noise, i).max(1e-20)).min(1e6);
            let xi = ALPHA * prev_g[k] * prev_g[k] * prev_gamma[k] + (1.0 - ALPHA) * (gamma - 1.0).max(0.0);
            let xi = xi.max(1e-3);
            let mut gain = xi / (1.0 + xi);
            prev_g[k] = gain;
            prev_gamma[k] = gamma;
            let c = at(&row, k);
            gain = gain * (1.0 - c) + c * (gain * 3.0).min(1.0);
            let f = spec.freq(k, sr);
            if !(70.0..=10_000.0).contains(&f) {
                gain *= 0.2;
            }
            if !speech {
                gain *= 0.3;
            }
            g[i] = gain;
        }
    }
    // a little smoothing across time against musical noise
    let mut out = vec![0.0f32; frames * bins];
    for t in 0..frames {
        for k in 0..bins {
            let a = at(&g, t.saturating_sub(1) * bins + k);
            let b = at(&g, t * bins + k);
            let c = at(&g, (t + 1).min(frames.saturating_sub(1)) * bins + k);
            let s = 0.25 * a + 0.5 * b + 0.25 * c;
            out[t * bins + k] = (1.0 - strength) + strength * s.clamp(0.0, 1.0);
        }
    }
    out
}

/// The noise floor per bin: a centred running minimum of the smoothed power, times [`BIAS`].
fn floor(power: &[f32], frames: usize, bins: usize, window: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; frames * bins];
    let half = window / 2;
    let mut smooth = vec![0.0f32; frames];
    let mut dq: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for k in 0..bins {
        let mut s = at(power, k);
        for (t, v) in smooth.iter_mut().enumerate() {
            s = 0.8 * s + 0.2 * at(power, t * bins + k);
            *v = s;
        }
        dq.clear();
        // sliding minimum over [t - half, t + half]
        let mut next = 0usize;
        for t in 0..frames {
            let hi = (t + half + 1).min(frames);
            while next < hi {
                let v = at(&smooth, next);
                while dq.back().is_some_and(|b| at(&smooth, *b) >= v) {
                    dq.pop_back();
                }
                dq.push_back(next);
                next += 1;
            }
            while dq.front().is_some_and(|f| *f + half < t) {
                dq.pop_front();
            }
            out[t * bins + k] = dq.front().map_or(0.0, |f| at(&smooth, *f)) * BIAS + 1e-12;
        }
    }
    out
}

/// Dialogue and background of `x`, which sum to it.
pub fn isolate(
    x: &[f32],
    sample_rate: u32,
    strength: f32,
    model: Option<&mut dyn AudioModel>,
    cancel: &dyn Fn() -> bool,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    let dialogue = match model {
        Some(m) => {
            let out = m.run(std::slice::from_ref(&x), sr, cancel)?;
            let s = out.into_iter().next().ok_or("the model gave no output")?;
            let k = if strength.is_finite() { strength.clamp(0.0, 1.0) } else { 1.0 };
            x.iter().enumerate().map(|(i, v)| clean(k * at(&s, i) + (1.0 - k) * v)).collect::<Vec<f32>>()
        }
        None => {
            let stft = Stft::for_rate(sr);
            let spec = stft.analyse(&x);
            if cancel() {
                return Err("cancelled".into());
            }
            let mut d = stft.synthesise(&spec.masked(&mask(&spec, sr, strength)));
            d.resize(x.len(), 0.0);
            d
        }
    };
    let background = x.iter().zip(&dialogue).map(|(a, b)| a - b).collect();
    Ok((dialogue, background))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    /// Speech-like bursts (a voiced tone with pauses) over steady hiss.
    fn scene() -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let mut voice = Vec::new();
        for i in 0..6 {
            voice.extend(tone(|t| 140.0 + 20.0 * i as f64 + 15.0 * t, 0.35, 0.4));
            voice.extend(vec![0.0; 9600]);
        }
        let hiss = noise(voice.len(), 0.05, 11);
        let x = voice.iter().zip(&hiss).map(|(a, b)| a + b).collect();
        (x, voice, hiss)
    }

    #[test]
    fn dialogue_is_kept_and_the_hiss_mostly_goes() {
        let (x, voice, hiss) = scene();
        let (d, bg) = isolate(&x, 48_000, 1.0, None, &|| false).unwrap();
        let err: f32 = x.iter().zip(d.iter().zip(&bg)).map(|(x, (a, b))| (x - a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-5);
        // in the pauses the dialogue track is much quieter than the input
        let pause = 16_800 + 2000..16_800 + 8000;
        let (din, dout) = (crate::rms(&x[pause.clone()]), crate::rms(&d[pause]));
        assert!(dout < din * 0.3, "{dout} vs {din}");
        assert!(corr(&d, &voice) > 0.9, "{}", corr(&d, &voice));
        assert!(corr(&bg, &hiss) > 0.6, "{}", corr(&bg, &hiss));
    }

    #[test]
    fn strength_zero_keeps_everything() {
        let (x, ..) = scene();
        let (d, bg) = isolate(&x, 48_000, 0.0, None, &|| false).unwrap();
        assert!(crate::rms(&bg) < 1e-3, "{}", crate::rms(&bg));
        assert!(corr(&d, &x) > 0.999);
    }

    #[test]
    fn hostile_input() {
        let (d, b) = isolate(&[f32::NAN; 500], 1, f32::NAN, None, &|| false).unwrap();
        assert!(d.iter().chain(&b).all(|v| v.is_finite()));
    }
}
