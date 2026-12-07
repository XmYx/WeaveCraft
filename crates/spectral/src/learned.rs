//! Learned reconstruction of long missing regions, with a model trained on the clip itself.
//!
//! The method follows the published missing-data imputation for time-frequency audio with
//! non-negative matrix factorisation (Smaragdis, Raj and Shashanka 2011), extended across a
//! whole missing stretch:
//!
//! 1. A dictionary of spectral shapes and their activations is learned from the frames around
//!    the gap (KL-divergence NMF, Lee and Seung 2001).
//! 2. Each shape's activation is carried into the gap by an autoregressive model learned on each
//!    side (forwards from the left, backwards from the right), and the two are crossfaded, so a
//!    note that was sounding goes on and one that starts after the gap is already rising.
//! 3. The gap's magnitudes are the dictionary times those activations; their phases are found
//!    by iterative projection (Griffin and Lim 1984) started from a phase-vocoder continuation
//!    of the left edge, with every sample outside the gap held as it was.
//!
//! No weights are downloaded: the model is learned anew for every repair, from at most
//! [`CONTEXT`] seconds on each side. A pretrained model, once installed, takes over through the
//! `audio-inpaint` seam ([`crate::inpaint::inpaint`]).

use crate::stft::{Stft, princarg};
use crate::{at, clean};

/// How much audio on each side the model learns from, in seconds.
pub const CONTEXT: f64 = 4.0;
/// The longest gap it rebuilds, in seconds.
pub const MAX_GAP: f64 = 8.0;
/// Spectral shapes in the dictionary.
const SHAPES: usize = 16;
const NMF_ITERS: usize = 40;
const PHASE_ITERS: usize = 24;
/// Autoregressive order of the activation models.
const ORDER: usize = 8;

/// `x` with `gap` (start, end samples) rebuilt by a model learned from the audio around it.
pub fn rebuild(x: &[f32], sample_rate: u32, gap: (usize, usize), cancel: &dyn Fn() -> bool) -> Result<Vec<f32>, String> {
    let sr = crate::rate(sample_rate);
    let mut y = crate::clip(x, sr);
    let (s, e) = (gap.0.min(y.len()), gap.1.min(y.len()));
    if e <= s {
        return Err("the region is empty".into());
    }
    if (e - s) as f64 > MAX_GAP * f64::from(sr) {
        return Err(format!("the region is longer than {MAX_GAP} s; rebuild it in parts"));
    }
    let ctx = (CONTEXT * f64::from(sr)) as usize;
    let a = s.saturating_sub(ctx);
    let b = (e + ctx).min(y.len());
    let mut seg: Vec<f32> = y.get(a..b).unwrap_or_default().to_vec();
    let (gs, ge) = (s - a, e - a);
    seg.get_mut(gs..ge).unwrap_or_default().fill(0.0);

    let stft = Stft::for_rate(sr);
    let (n, hop) = (stft.n(), stft.hop());
    let half = n / 2;
    // frame t is centred on t·hop and covers t·hop − n/2 .. t·hop + n/2
    let touches = |t: usize| {
        let c = t * hop;
        c + half > gs && c < ge + half
    };
    let spec = stft.analyse(&seg);
    let (frames, bins) = (spec.frames, spec.bins);
    let missing: Vec<usize> = (0..frames).filter(|t| touches(*t)).collect();
    let (Some(&m0), Some(&m1)) = (missing.first(), missing.last()) else { return Err("the region is empty".into()) };
    let known: Vec<usize> = (0..frames).filter(|t| !touches(*t)).collect();
    if known.len() < 2 * ORDER + 2 {
        return Err("there is too little sound around the region to learn from".into());
    }

    // 1. learn the dictionary from the known frames
    let mags = spec.mags();
    let cols = known.len();
    let mut v = vec![0.0f32; bins * cols];
    for (j, t) in known.iter().enumerate() {
        for k in 0..bins {
            if let Some(o) = v.get_mut(k * cols + j) {
                *o = at(&mags, t * bins + k) + 1e-9;
            }
        }
    }
    let k = SHAPES.min(cols / 2).max(1);
    let (w, h) = nmf(&v, bins, cols, k, cancel)?;

    // 2. carry each activation across the gap from both sides
    let len = m1 - m0 + 1;
    let left: Vec<usize> = known.iter().enumerate().filter(|(_, t)| **t < m0).map(|(j, _)| j).collect();
    let right: Vec<usize> = known.iter().enumerate().filter(|(_, t)| **t > m1).map(|(j, _)| j).collect();
    let mut hg = vec![0.0f32; k * len];
    for c in 0..k {
        let z = |js: &[usize]| -> Vec<f32> { js.iter().map(|j| (at(&h, c * cols + j) + 1e-9).ln()).collect() };
        let (zl, mut zr) = (z(&left), z(&right));
        zr.reverse();
        let (lo, hi) = zl.iter().chain(&zr).fold((f32::INFINITY, f32::NEG_INFINITY), |(l, u), v| (l.min(*v), u.max(*v)));
        let fwd = continue_series(&zl, len);
        let bwd = continue_series(&zr, len);
        for i in 0..len {
            let wr = match (fwd.is_some(), bwd.is_some()) {
                (true, true) => {
                    let p = (i as f32 + 0.5) / len as f32;
                    (p * std::f32::consts::FRAC_PI_2).sin().powi(2)
                }
                (false, _) => 1.0,
                (true, false) => 0.0,
            };
            let f = fwd.as_ref().map_or(0.0, |f| at(f, i));
            let r = bwd.as_ref().map_or(0.0, |r| at(r, len - 1 - i));
            let zi = (f * (1.0 - wr) + r * wr).clamp(lo - 1.0, hi + 0.5);
            if let Some(o) = hg.get_mut(c * len + i) {
                *o = zi.exp();
            }
        }
    }
    // the gap's magnitudes: W · H
    let target = |i: usize, kb: usize| -> f32 { (0..k).map(|c| at(&w, kb * k + c) * at(&hg, c * len + i)).sum() };

    // 3. phases by projection, on the stretch around the gap only
    let r0 = (gs.saturating_sub(n) / hop) * hop;
    let r1 = (ge + n).min(seg.len());
    let off = r0 / hop;
    let mut cur: Vec<f32> = seg.get(r0..r1).unwrap_or_default().to_vec();
    let (cgs, cge) = (gs - r0, ge - r0);
    // phase-vocoder start: each bin goes on turning at the rate it had before the gap
    let mut phase = vec![0.0f32; len * bins];
    let last = m0.checked_sub(1).filter(|t| !touches(*t));
    for kb in 0..bins {
        let omega = std::f32::consts::TAU * kb as f32 * hop as f32 / n as f32;
        let (mut ph, adv) = match last {
            Some(t) => {
                let p1 = spec.idx(t, kb).map_or(0.0, |i| at(&spec.im, i).atan2(at(&spec.re, i)));
                let p0 = t.checked_sub(1).and_then(|t0| spec.idx(t0, kb)).map_or(p1 - omega, |i| at(&spec.im, i).atan2(at(&spec.re, i)));
                (p1, omega + princarg(p1 - p0 - omega))
            }
            None => (0.0, omega),
        };
        for i in 0..len {
            ph += adv;
            if let Some(o) = phase.get_mut(i * bins + kb) {
                *o = princarg(ph);
            }
        }
    }
    for it in 0..PHASE_ITERS {
        if cancel() {
            return Err("cancelled".into());
        }
        let mut sp = stft.analyse(&cur);
        for i in 0..len {
            let Some(t) = (m0 + i).checked_sub(off) else { continue };
            if t >= sp.frames {
                continue;
            }
            for kb in 0..bins {
                let Some(ix) = sp.idx(t, kb) else { continue };
                let p = if it == 0 { at(&phase, i * bins + kb) } else { at(&sp.im, ix).atan2(at(&sp.re, ix)) };
                let m = target(i, kb);
                if let (Some(re), Some(im)) = (sp.re.get_mut(ix), sp.im.get_mut(ix)) {
                    *re = m * p.cos();
                    *im = m * p.sin();
                }
            }
        }
        let out = stft.synthesise(&sp);
        for j in cgs..cge {
            if let Some(o) = cur.get_mut(j) {
                *o = clean(at(&out, j));
            }
        }
    }
    for j in 0..e - s {
        if let Some(o) = y.get_mut(s + j) {
            *o = clean(at(&cur, cgs + j));
        }
    }
    Ok(y)
}

/// `z` (log activations) carried on for `len` steps by an autoregressive model learned on it,
/// around its recent mean; `None` when there is nothing to learn from.
fn continue_series(z: &[f32], len: usize) -> Option<Vec<f32>> {
    if z.is_empty() {
        return None;
    }
    let tail = z.get(z.len().saturating_sub(ORDER * 8)..).unwrap_or_default();
    let mean = tail.iter().sum::<f32>() / tail.len().max(1) as f32;
    let centred: Vec<f32> = z.iter().map(|v| v - mean).collect();
    let coeffs = crate::assist::ar(&centred, ORDER.min(z.len() / 3).max(1));
    let mut hist = centred;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let p: f64 = coeffs.iter().enumerate().map(|(i, c)| c * f64::from(at(&hist, hist.len().wrapping_sub(1 + i)))).sum();
        let p = (p as f32).clamp(-20.0, 20.0);
        hist.push(p);
        out.push(p + mean);
    }
    Some(out)
}

/// V (rows × cols) ≈ W (rows × k) · H (k × cols) under the KL divergence, both learned.
fn nmf(v: &[f32], rows: usize, cols: usize, k: usize, cancel: &dyn Fn() -> bool) -> Result<(Vec<f32>, Vec<f32>), String> {
    // a fixed, data-scaled start so a repair is repeatable
    let mean = v.iter().sum::<f32>() / v.len().max(1) as f32;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        0.5 + (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    };
    let scale = mean.sqrt().max(1e-6);
    let mut w: Vec<f32> = (0..rows * k).map(|_| rnd() * scale).collect();
    let mut h: Vec<f32> = (0..k * cols).map(|_| rnd() * scale).collect();
    let mut wh = vec![0.0f32; rows * cols];
    let mut ratio = vec![0.0f32; rows * cols];
    let product = |w: &[f32], h: &[f32], out: &mut [f32]| {
        for i in 0..rows {
            for j in 0..cols {
                if let Some(o) = out.get_mut(i * cols + j) {
                    *o = (0..k).map(|c| at(w, i * k + c) * at(h, c * cols + j)).sum::<f32>().max(1e-20);
                }
            }
        }
    };
    for _ in 0..NMF_ITERS {
        if cancel() {
            return Err("cancelled".into());
        }
        product(&w, &h, &mut wh);
        for ((r, a), b) in ratio.iter_mut().zip(v).zip(&wh) {
            *r = a / b;
        }
        for c in 0..k {
            let wsum: f32 = (0..rows).map(|i| at(&w, i * k + c)).sum::<f32>().max(1e-20);
            for j in 0..cols {
                let num: f32 = (0..rows).map(|i| at(&w, i * k + c) * at(&ratio, i * cols + j)).sum();
                if let Some(o) = h.get_mut(c * cols + j) {
                    *o *= num / wsum;
                }
            }
        }
        product(&w, &h, &mut wh);
        for ((r, a), b) in ratio.iter_mut().zip(v).zip(&wh) {
            *r = a / b;
        }
        for c in 0..k {
            let hsum: f32 = (0..cols).map(|j| at(&h, c * cols + j)).sum::<f32>().max(1e-20);
            for i in 0..rows {
                let num: f32 = (0..cols).map(|j| at(&h, c * cols + j) * at(&ratio, i * cols + j)).sum();
                if let Some(o) = w.get_mut(i * k + c) {
                    *o *= num / hsum;
                }
            }
        }
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    /// The average magnitude spectrum of `x` (1024-point frames).
    fn spectrum(x: &[f32]) -> Vec<f32> {
        let s = Stft::new(1024, 4);
        let sp = s.analyse(x);
        (0..sp.bins).map(|k| (0..sp.frames).map(|t| sp.mag(t, k)).sum::<f32>() / sp.frames.max(1) as f32).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn a_long_gap_in_a_held_chord_is_rebuilt_with_its_notes() {
        // two held notes with a slow swell, never repeating exactly, and a 0.4 s hole
        let a = tone(|_| 220.0, 2.4, 0.3);
        let b = tone(|_| 330.0, 2.4, 0.2);
        let x: Vec<f32> = a.iter().zip(&b).enumerate().map(|(i, (p, q))| (p + q) * (0.8 + 0.2 * (i as f32 / 30_000.0).sin())).collect();
        let (s, e) = (48_000, 48_000 + 19_200);
        let mut d = x.clone();
        d[s..e].fill(0.0);
        let y = rebuild(&d, 48_000, (s, e), &|| false).unwrap();
        assert_eq!(&y[..s], &d[..s], "the audio before the gap is untouched");
        assert_eq!(&y[e..], &d[e..], "the audio after the gap is untouched");
        let (got, want) = (rms(&y[s..e]), rms(&x[s..e]));
        assert!(got > want * 0.5 && got < want * 2.0, "level {got} vs {want}");
        let c = corr(&spectrum(&y[s..e]), &spectrum(&x[s..e]));
        assert!(c > 0.8, "spectral likeness {c}");
    }

    #[test]
    fn bad_regions_are_refused_and_nothing_panics() {
        let x = noise(48_000, 0.3, 2);
        assert!(rebuild(&x, 48_000, (500, 500), &|| false).is_err());
        assert!(rebuild(&x, 48_000, (0, 48_000), &|| false).is_err(), "nothing around to learn from");
        assert!(rebuild(&x, 48_000, (10_000, 12_000), &|| true).is_err(), "cancel stops it");
        let y = rebuild(&[f32::NAN; 40_000], 48_000, (10_000, 20_000), &|| false).unwrap();
        assert!(y.iter().all(|v| v.is_finite()));
    }
}
