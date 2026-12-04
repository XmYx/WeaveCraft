//! Probabilistic YIN (Mauch and Dixon 2014): a monophonic pitch track with a voicing probability.
//!
//! Each frame runs YIN's cumulative mean normalised difference (de Cheveigné and Kawahara 2002)
//! under a Beta(2, 18) distribution of thresholds, which gives several pitch candidates with
//! probabilities instead of one guess. A hidden Markov model over 20-cent pitch bins, each
//! voiced or unvoiced, then picks the smoothest likely path (Viterbi), so octave slips and
//! voicing flicker cost more than they gain. The difference function is computed through the FFT,
//! so a minute of audio analyses in well under a second.

use crate::fft::Fft;
use crate::{at, clean, hz_to_midi, midi_to_hz};

/// Pitch-track settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Lowest pitch, Hz.
    pub fmin: f64,
    /// Highest pitch, Hz.
    pub fmax: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { fmin: 60.0, fmax: 1000.0 }
    }
}

/// A pitch track: one entry per frame, frames centred on multiples of `hop`.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub sample_rate: u32,
    pub hop: usize,
    /// Pitch in Hz, 0 where unvoiced.
    pub f0: Vec<f32>,
    /// How likely the frame is pitched, 0..1.
    pub voicing: Vec<f32>,
    /// Level (RMS) of the frame.
    pub rms: Vec<f32>,
    /// Zero-crossing rate, 0..1: high for hiss and sibilants.
    pub zcr: Vec<f32>,
}

impl Track {
    pub fn len(&self) -> usize {
        self.f0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.f0.is_empty()
    }

    /// The time of frame `t`, in seconds.
    pub fn time(&self, t: usize) -> f64 {
        (t * self.hop) as f64 / f64::from(self.sample_rate.max(1))
    }

    /// The frame nearest `secs`.
    pub fn frame(&self, secs: f64) -> usize {
        let f = secs * f64::from(self.sample_rate) / self.hop.max(1) as f64;
        if f.is_finite() && f > 0.0 { (f.round() as usize).min(self.len().saturating_sub(1)) } else { 0 }
    }
}

/// The hop pYIN uses at `sample_rate`: about 5.3 ms (256 samples at 48 kHz).
pub fn hop_for(sample_rate: u32) -> usize {
    ((f64::from(crate::rate(sample_rate)) * 0.005_333) as usize).max(16)
}

const BIN_CENTS: f64 = 20.0;
const THRESHOLDS: usize = 100;
/// Probability of switching between voiced and unvoiced from one frame to the next.
const SWITCH: f64 = 0.01;
/// The widest pitch step between frames, in bins (5 bins = 1 semitone).
const MAX_STEP: usize = 25;
/// Weight of a frame's global minimum when no threshold catches a dip.
const FALLBACK: f64 = 0.01;

fn beta_prior() -> Vec<f64> {
    // Beta(2, 18) over thresholds 0.01..1.00
    let w: Vec<f64> = (1..=THRESHOLDS).map(|i| i as f64 / THRESHOLDS as f64).map(|s| s * (1.0 - s).powi(17)).collect();
    let sum: f64 = w.iter().sum();
    w.into_iter().map(|v| v / sum.max(1e-12)).collect()
}

/// Per-frame candidates: (period in samples, probability).
fn candidates(cmnd: &[f32], min_lag: usize, max_lag: usize, prior: &[f64]) -> Vec<(f64, f64)> {
    let refine = |tau: usize| -> f64 {
        let (a, b, c) = (at(cmnd, tau.saturating_sub(1)), at(cmnd, tau), at(cmnd, tau + 1));
        let den = a - 2.0 * b + c;
        let shift = if den.abs() > 1e-9 { (0.5 * (a - c) / den).clamp(-1.0, 1.0) } else { 0.0 };
        tau as f64 + f64::from(shift)
    };
    // local minima in range
    let minima: Vec<usize> = (min_lag.max(1)..max_lag).filter(|&t| at(cmnd, t) <= at(cmnd, t - 1) && at(cmnd, t) <= at(cmnd, t + 1)).collect();
    let mut out: Vec<(usize, f64)> = Vec::new();
    for (i, p) in prior.iter().enumerate() {
        let thr = (i + 1) as f32 / THRESHOLDS as f32;
        let hit = minima.iter().copied().find(|&t| at(cmnd, t) < thr);
        let (tau, w) = match hit {
            Some(t) => (t, *p),
            None => match minima.iter().copied().min_by(|a, b| at(cmnd, *a).total_cmp(&at(cmnd, *b))) {
                Some(t) => (t, *p * FALLBACK),
                None => continue,
            },
        };
        match out.iter_mut().find(|(t, _)| *t == tau) {
            Some(e) => e.1 += w,
            None => out.push((tau, w)),
        }
    }
    out.into_iter().map(|(t, w)| (refine(t), w)).collect()
}

/// The pitch track of `x` at `sample_rate`.
pub fn track(x: &[f32], sample_rate: u32, s: Settings) -> Track {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    let hop = hop_for(sr);
    let srf = f64::from(sr);
    let fmin = if s.fmin.is_finite() { s.fmin.clamp(20.0, 4000.0) } else { Settings::default().fmin };
    let fmax = if s.fmax.is_finite() { s.fmax } else { Settings::default().fmax }.max(fmin * 1.5).min(8000.0);
    let max_lag = (srf / fmin).ceil() as usize + 2;
    let min_lag = ((srf / fmax).floor() as usize).max(2);
    // the integration window: two periods of the lowest pitch
    let w = (2 * max_lag).max(256);
    // a circular correlation of this length has no wrap-around for lags up to max_lag
    let fft = Fft::new(w + max_lag + 2);
    let n = fft.len();
    let frames = x.len() / hop + 1;
    let prior = beta_prior();
    let midi_lo = hz_to_midi(fmin);
    let bins = (((hz_to_midi(fmax) - midi_lo) * 100.0 / BIN_CENTS).ceil() as usize).clamp(2, 4000);
    let bin_of = |hz: f64| -> Option<usize> {
        let b = ((hz_to_midi(hz) - midi_lo) * 100.0 / BIN_CENTS).round();
        (b >= 0.0 && (b as usize) < bins).then_some(b as usize)
    };

    let mut out = Track { sample_rate: sr, hop, ..Track::default() };
    let mut obs: Vec<Vec<(usize, f64, f64)>> = Vec::with_capacity(frames); // (bin, prob, hz)
    let (mut ra, mut ia, mut rb, mut ib) = (vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]);
    let mut cmnd = vec![0.0f32; max_lag + 2];
    let mut seg = vec![0.0f32; w + max_lag + 2];
    for t in 0..frames {
        let start = (t * hop) as i64 - (w / 2) as i64;
        for (j, v) in seg.iter_mut().enumerate() {
            let s = start + j as i64;
            *v = if s >= 0 { clean(at(&x, s as usize)) } else { 0.0 };
        }
        let frame = seg.get(..w).unwrap_or_default();
        out.rms.push(crate::rms(frame));
        let zc = frame.windows(2).filter(|p| (at(p, 0) >= 0.0) != (at(p, 1) >= 0.0)).count();
        out.zcr.push(zc as f32 / w.max(1) as f32);
        // cross-correlation r(τ) = Σ_{j<w} seg[j]·seg[j+τ]
        ra.fill(0.0);
        ia.fill(0.0);
        rb.fill(0.0);
        ib.fill(0.0);
        for (j, v) in seg.iter().enumerate() {
            if j < w
                && let Some(a) = ra.get_mut(j)
            {
                *a = *v;
            }
            if let Some(b) = rb.get_mut(j) {
                *b = *v;
            }
        }
        fft.run(&mut ra, &mut ia, false);
        fft.run(&mut rb, &mut ib, false);
        for k in 0..n {
            let (ar, ai, br, bi) = (ra[k], ia[k], rb[k], ib[k]);
            // conj(A)·B
            ra[k] = ar * br + ai * bi;
            ia[k] = ar * bi - ai * br;
        }
        fft.run(&mut ra, &mut ia, true);
        // energies: e0 = Σ_{j<w} x_j², e(τ) = Σ_{j<w} x_{j+τ}²
        let e0: f32 = frame.iter().map(|v| v * v).sum();
        let mut et = e0;
        let mut run = 0.0f32;
        cmnd[0] = 1.0;
        for tau in 1..=max_lag.min(cmnd.len() - 1) {
            et += at(&seg, tau + w - 1).powi(2) - at(&seg, tau - 1).powi(2);
            let d = (e0 + et - 2.0 * at(&ra, tau)).max(0.0);
            run += d;
            cmnd[tau] = if run > 1e-12 { d * tau as f32 / run } else { 1.0 };
        }
        let silent = e0 < 1e-9 * w as f32;
        let cands = if silent { Vec::new() } else { candidates(&cmnd, min_lag, max_lag, &prior) };
        let o: Vec<(usize, f64, f64)> = cands.iter().filter(|(p, _)| *p > 0.0).filter_map(|(p, w)| bin_of(srf / p).map(|b| (b, *w, srf / p))).collect();
        obs.push(o);
    }

    // Viterbi over 2·bins states: [0, bins) voiced, [bins, 2·bins) unvoiced
    let states = 2 * bins;
    let tri: Vec<f64> = {
        let v: Vec<f64> = (0..=MAX_STEP).map(|d| (MAX_STEP + 1 - d) as f64).collect();
        let total: f64 = v.first().copied().unwrap_or(1.0) + 2.0 * v.iter().skip(1).sum::<f64>();
        v.into_iter().map(|p| (p / total).ln()).collect()
    };
    let (stay, switch) = ((1.0 - SWITCH).ln(), SWITCH.ln());
    let mut score = vec![(1.0 / states as f64).ln(); states];
    let mut next = vec![0.0f64; states];
    let mut back: Vec<Vec<u16>> = Vec::with_capacity(frames);
    let lnp = |p: f64| p.max(1e-12).ln();
    for o in &obs {
        let voiced_total: f64 = o.iter().map(|c| c.1).sum::<f64>().min(1.0);
        let mut ob = vec![lnp(1e-6); states];
        for (b, p, _) in o {
            if let Some(v) = ob.get_mut(*b) {
                *v = lnp(v.exp() + p);
            }
        }
        let unv = lnp((1.0 - voiced_total).max(1e-6) / bins as f64);
        for v in ob.iter_mut().skip(bins) {
            *v = unv;
        }
        let mut bp = vec![0u16; states];
        for j in 0..states {
            let (base, jb) = if j < bins { (0, j) } else { (bins, j - bins) };
            let lo = jb.saturating_sub(MAX_STEP);
            let hi = (jb + MAX_STEP).min(bins - 1);
            let mut best = (f64::NEG_INFINITY, j);
            for i in lo..=hi {
                let s = at64(&score, base + i) + at64(&tri, i.abs_diff(jb)) + stay;
                if s > best.0 {
                    best = (s, base + i);
                }
            }
            let other = if j < bins { j + bins } else { j - bins };
            let s = at64(&score, other) + switch;
            if s > best.0 {
                best = (s, other);
            }
            next[j] = best.0 + at64(&ob, j);
            bp[j] = u16::try_from(best.1).unwrap_or(0);
        }
        std::mem::swap(&mut score, &mut next);
        back.push(bp);
    }
    let mut state = score.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i);
    let mut path = vec![0usize; frames];
    for t in (0..back.len()).rev() {
        if let Some(p) = path.get_mut(t) {
            *p = state;
        }
        state = back.get(t).and_then(|b| b.get(state)).map_or(0, |s| *s as usize);
    }
    for (t, st) in path.iter().enumerate() {
        let o = obs.get(t).map(Vec::as_slice).unwrap_or_default();
        let voicing: f64 = o.iter().map(|c| c.1).sum::<f64>().min(1.0);
        out.voicing.push(voicing as f32);
        if *st < bins {
            let centre = midi_to_hz(midi_lo + *st as f64 * BIN_CENTS / 100.0);
            // the candidate nearest the chosen bin gives the exact pitch
            let hz = o.iter().filter(|c| c.0.abs_diff(*st) <= 2).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(centre, |c| c.2);
            out.f0.push(hz as f32);
        } else {
            out.f0.push(0.0);
        }
    }
    out
}

#[inline]
fn at64(v: &[f64], i: usize) -> f64 {
    v.get(i).copied().unwrap_or(f64::NEG_INFINITY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn a_harmonic_tone_is_tracked_and_silence_is_unvoiced() {
        let mut x = tone(|_| 220.0, 0.5, 0.5);
        x.extend(vec![0.0; 24_000]);
        let tr = track(&x, 48_000, Settings::default());
        let mid = tr.frame(0.25);
        assert!((f64::from(tr.f0[mid]) - 220.0).abs() < 1.5, "{}", tr.f0[mid]);
        assert!(tr.voicing[mid] > 0.5);
        assert_eq!(tr.f0[tr.frame(0.8)], 0.0);
    }

    #[test]
    fn a_glide_is_followed_without_octave_slips() {
        let x = tone(|t| 200.0 * 2f64.powf(t), 1.0, 0.5);
        let tr = track(&x, 48_000, Settings::default());
        for secs in [0.2, 0.5, 0.8] {
            let want = 200.0 * 2f64.powf(secs);
            let got = f64::from(tr.f0[tr.frame(secs)]);
            assert!((hz_to_midi(got) - hz_to_midi(want)).abs() < 0.3, "{secs}: {got} vs {want}");
        }
    }

    #[test]
    fn noise_is_mostly_unvoiced() {
        let x = noise(48_000, 0.3, 5);
        let tr = track(&x, 48_000, Settings::default());
        let voiced = tr.f0.iter().filter(|f| **f > 0.0).count();
        assert!(voiced < tr.len() / 4, "{voiced} of {}", tr.len());
        assert!(tr.zcr[tr.len() / 2] > 0.3);
    }

    #[test]
    fn hostile_input_does_not_crash() {
        let tr = track(&[f32::NAN; 3000], 0, Settings { fmin: f64::NAN, fmax: -1.0 });
        assert!(tr.f0.iter().all(|f| f.is_finite()));
        assert!(track(&[], 48_000, Settings::default()).len() <= 1);
    }
}
