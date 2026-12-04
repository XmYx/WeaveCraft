//! The repair assistant: listens to a clip, names what is wrong with it and where, and proposes
//! a chain of repair nodes with settings, in the order they should run. Nothing is changed until
//! the user applies the chain (the vendor-neutral promise: the tool proposes, the user decides).
//!
//! It also carries the de-clipper the chain may start with, which rebuilds clipped runs by
//! linear prediction from both sides (an autoregressive model fitted to the clean neighbourhood,
//! as in Janssen, Veldhuis and Vries 1986), held to at least the clipping level.

use serde::{Deserialize, Serialize};

use crate::stft::Stft;
use crate::{at, clean, db, median};

/// A kind of problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    DcOffset,
    Clipping,
    Clicks,
    Hum,
    Noise,
    Sibilance,
    Quiet,
}

impl Problem {
    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Problem::DcOffset => "DC offset",
            Problem::Clipping => "Clipping",
            Problem::Clicks => "Clicks",
            Problem::Hum => "Hum",
            Problem::Noise => "Background noise",
            Problem::Sibilance => "Harsh sibilance",
            Problem::Quiet => "Low level",
        }
    }
}

/// One proposed step: a node type and its parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// A node type id (`fx.dehum`, `audio.filter`…), or `tool.<id>` for an offline clip tool
    /// of this crate (`tool.declip`: [`declip`]).
    pub node: String,
    pub params: Vec<(String, f64)>,
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub problem: Problem,
    /// How bad, 0..1.
    pub severity: f32,
    /// Where it happens, seconds (empty for the whole clip).
    pub regions: Vec<(f64, f64)>,
    /// A short English explanation with the measurement.
    pub detail: String,
    pub fix: Step,
}

/// Chain order: what must run before what.
fn rank(p: Problem) -> u8 {
    match p {
        Problem::DcOffset => 0,
        Problem::Clipping => 1,
        Problem::Clicks => 2,
        Problem::Hum => 3,
        Problem::Noise => 4,
        Problem::Sibilance => 5,
        Problem::Quiet => 6,
    }
}

fn step(node: &str, params: &[(&str, f64)]) -> Step {
    Step { node: node.into(), params: params.iter().map(|(k, v)| ((*k).into(), *v)).collect() }
}

/// Runs of samples at the clip's peak (three or more in a row).
fn clipped_runs(x: &[f32]) -> (f32, Vec<(usize, usize)>) {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let mut runs = Vec::new();
    if peak < 0.05 {
        return (peak, runs);
    }
    let level = peak * 0.999;
    let mut start = None;
    for (i, v) in x.iter().chain(std::iter::once(&0.0)).enumerate() {
        match (v.abs() >= level, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= 3 {
                    runs.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    (peak, runs)
}

/// Every problem found in `x`, in the order the fixes should run.
pub fn diagnose(x: &[f32], sample_rate: u32) -> Vec<Finding> {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    let secs = |i: usize| i as f64 / f64::from(sr);
    let mut out = Vec::new();
    if x.len() < 64 {
        return out;
    }
    let mean = x.iter().map(|v| f64::from(*v)).sum::<f64>() / x.len() as f64;
    if mean.abs() > 0.005 {
        out.push(Finding {
            problem: Problem::DcOffset,
            severity: (mean.abs() * 20.0).min(1.0) as f32,
            regions: Vec::new(),
            detail: format!("the signal sits {:.1} % off centre", mean * 100.0),
            fix: step("audio.filter", &[("type", 1.0), ("cutoff", 20.0), ("q", 0.707)]),
        });
    }
    let (_, runs) = clipped_runs(&x);
    if !runs.is_empty() {
        let clipped: usize = runs.iter().map(|r| r.1 - r.0).sum();
        out.push(Finding {
            problem: Problem::Clipping,
            severity: (runs.len() as f32 / 50.0).min(1.0),
            regions: runs.iter().take(200).map(|r| (secs(r.0), secs(r.1))).collect(),
            detail: format!("{} clipped runs, {clipped} samples", runs.len()),
            fix: step("tool.declip", &[]),
        });
    }
    // clicks: second-difference spikes far above the median absolute deviation
    let d2: Vec<f32> = x.windows(3).map(|w| at(w, 0) - 2.0 * at(w, 1) + at(w, 2)).collect();
    let mut mag: Vec<f32> = d2.iter().map(|v| v.abs()).collect();
    let mad = median(&mut mag.clone()).max(1e-6);
    mag.clear();
    let mut clicks = Vec::new();
    let mut last = 0usize;
    for (i, v) in d2.iter().enumerate() {
        if v.abs() > mad * 40.0 && v.abs() > 0.02 && (clicks.is_empty() || i > last + sr as usize / 100) && !runs.iter().any(|r| i + 4 >= r.0 && i <= r.1 + 4) {
            clicks.push(i);
            last = i;
        }
    }
    if clicks.len() >= 2 {
        out.push(Finding {
            problem: Problem::Clicks,
            severity: (clicks.len() as f32 / 30.0).min(1.0),
            regions: clicks.iter().take(200).map(|i| (secs(*i), secs(*i + 3))).collect(),
            detail: format!("{} clicks", clicks.len()),
            fix: step("fx.click_remover", &[("threshold", 30.0)]),
        });
    }
    // spectrum statistics
    let stft = Stft::new((f64::from(sr) * 0.17) as usize, 4);
    let spec = stft.analyse(&x);
    let bins = spec.bins;
    let mut ltas = vec![0.0f32; bins];
    let mut frame_rms = Vec::with_capacity(spec.frames);
    for t in 0..spec.frames {
        let mut e = 0.0f32;
        for (k, l) in ltas.iter_mut().enumerate() {
            let m = spec.mag(t, k);
            *l += m * m;
            e += m * m;
        }
        frame_rms.push(e.sqrt());
    }
    let ltas: Vec<f32> = ltas.iter().map(|v| (v / spec.frames.max(1) as f32).sqrt()).collect();
    // hum: 50 or 60 Hz and its harmonics standing out from their neighbourhood
    let prominence = |f: f64| -> f64 {
        let k = spec.bin(f, sr);
        let peak = (k.saturating_sub(1)..=k + 1).map(|q| at(&ltas, q)).fold(0.0f32, f32::max);
        let mut around: Vec<f32> = (k.saturating_sub(12)..k.saturating_sub(3)).chain(k + 4..k + 13).map(|q| at(&ltas, q)).collect();
        db(f64::from(peak) / f64::from(median(&mut around)).max(1e-9))
    };
    for base in [50.0, 60.0] {
        let p: Vec<f64> = (1..=4).map(|h| prominence(base * h as f64)).collect();
        let strong = p.iter().filter(|v| **v > 15.0).count();
        if strong >= 2 {
            out.push(Finding {
                problem: Problem::Hum,
                severity: ((p.iter().sum::<f64>() / 4.0 - 10.0) / 30.0).clamp(0.1, 1.0) as f32,
                regions: Vec::new(),
                detail: format!("{base} Hz hum with {strong} strong harmonics"),
                fix: step("fx.dehum", &[("frequency", if base == 50.0 { 0.0 } else { 1.0 }), ("harmonics", 6.0)]),
            });
            break;
        }
    }
    // noise: the quietest tenth of frames against the loudest tenth
    let mut sorted = frame_rms.clone();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    if n >= 10 {
        let quiet = at(&sorted, n / 10);
        let loud = at(&sorted, n - 1 - n / 10);
        let snr = db(f64::from(loud) / f64::from(quiet).max(1e-9));
        if quiet > 1e-4 && snr < 35.0 {
            out.push(Finding {
                problem: Problem::Noise,
                severity: ((35.0 - snr) / 30.0).clamp(0.1, 1.0) as f32,
                regions: Vec::new(),
                detail: format!("background noise {snr:.0} dB under the programme"),
                fix: step("fx.denoise", &[("reduction", (35.0 - snr).clamp(6.0, 30.0))]),
            });
        }
    }
    // sibilance: 5-9 kHz energy far above 1-4 kHz
    let band = |a: f64, b: f64| -> f32 { (spec.bin(a, sr)..spec.bin(b, sr)).map(|k| at(&ltas, k).powi(2)).sum::<f32>().sqrt() };
    let (ess, body) = (band(5000.0, 9000.0), band(1000.0, 4000.0));
    if body > 1e-6 && ess / body > 1.2 {
        out.push(Finding {
            problem: Problem::Sibilance,
            severity: ((ess / body - 1.0) / 2.0).clamp(0.1, 1.0),
            regions: Vec::new(),
            detail: "strong energy between 5 and 9 kHz".into(),
            fix: step("fx.deesser", &[("frequency", 6500.0), ("threshold", -24.0), ("reduction", 8.0)]),
        });
    }
    let lufs = crate::matching::integrated(std::slice::from_ref(&x), sr, crate::matching::Layout::Mono);
    if lufs.is_finite() && lufs < -30.0 {
        out.push(Finding {
            problem: Problem::Quiet,
            severity: ((-30.0 - lufs) / 20.0).clamp(0.1, 1.0) as f32,
            regions: Vec::new(),
            detail: format!("integrated loudness {lufs:.1} LUFS"),
            fix: step("fx.amplify", &[("gain", (-23.0 - lufs).clamp(0.0, 24.0))]),
        });
    }
    out.sort_by_key(|f| rank(f.problem));
    out
}

/// The proposed chain: one step per finding, in order.
pub fn chain(findings: &[Finding]) -> Vec<Step> {
    findings.iter().map(|f| f.fix.clone()).collect()
}

/// Least-squares autoregressive coefficients of order `p` over `x` (normal equations, Gaussian
/// elimination with partial pivoting).
/// Autoregressive coefficients of order `p` fitted to `x` (all zero when `x` is too short).
pub(crate) fn ar(x: &[f32], p: usize) -> Vec<f64> {
    ar_fit(x, p).unwrap_or_else(|| vec![0.0; p])
}

fn ar_fit(x: &[f32], p: usize) -> Option<Vec<f64>> {
    if x.len() <= p * 2 || p == 0 {
        return None;
    }
    let r: Vec<f64> = (0..=p).map(|l| x.iter().zip(x.iter().skip(l)).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum()).collect();
    let mut m = vec![vec![0.0f64; p + 1]; p];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate().take(p) {
            *v = r.get(i.abs_diff(j)).copied().unwrap_or(0.0);
        }
        row[p] = r.get(i + 1).copied().unwrap_or(0.0);
        row[i] += 1e-6 * r.first().copied().unwrap_or(0.0) + 1e-12; // regularise
    }
    for c in 0..p {
        let piv = (c..p).max_by(|a, b| m[*a][c].abs().total_cmp(&m[*b][c].abs()))?;
        m.swap(c, piv);
        let d = m[c][c];
        if d.abs() < 1e-15 {
            return None;
        }
        let pivot = m[c].clone();
        for (r2, row) in m.iter_mut().enumerate() {
            if r2 != c {
                let f = row[c] / d;
                for (v, pv) in row.iter_mut().zip(&pivot).skip(c) {
                    *v -= f * pv;
                }
            }
        }
    }
    Some((0..p).map(|i| m[i][p] / m[i][i]).collect())
}

/// `x` with its clipped runs rebuilt.
pub fn declip(x: &[f32]) -> Vec<f32> {
    let mut y: Vec<f32> = x.iter().map(|v| clean(*v)).collect();
    let (peak, runs) = clipped_runs(&y);
    let order = 16;
    for (s, e) in runs.into_iter().take(100_000) {
        let len = e - s;
        if len > 2000 {
            continue;
        }
        let ctx = (len * 4).clamp(64, 1024);
        let before: Vec<f32> = y.get(s.saturating_sub(ctx)..s).unwrap_or_default().to_vec();
        let after: Vec<f32> = y.get(e..(e + ctx).min(y.len())).unwrap_or_default().to_vec();
        let mut fwd = before.clone();
        let mut bwd: Vec<f32> = after.iter().rev().copied().collect();
        let (Some(af), Some(ab)) = (ar_fit(&before, order), ar_fit(&bwd, order)) else { continue };
        for _ in 0..len {
            let p: f64 = af.iter().enumerate().map(|(i, c)| c * f64::from(at(&fwd, fwd.len().wrapping_sub(1 + i)))).sum();
            fwd.push(p.clamp(-4.0, 4.0) as f32);
            let q: f64 = ab.iter().enumerate().map(|(i, c)| c * f64::from(at(&bwd, bwd.len().wrapping_sub(1 + i)))).sum();
            bwd.push(q.clamp(-4.0, 4.0) as f32);
        }
        let sign = at(&y, s).signum();
        // a cubic through the run's edges with the slopes the signal enters and leaves with: on
        // heavy clipping the prediction sees too much plateau, the cubic still finds the crest
        let (y0, y1) = (at(&y, s.wrapping_sub(1)), at(&y, e));
        let m0 = y0 - at(&y, s.wrapping_sub(2));
        let m1 = at(&y, e + 1) - y1;
        let h = (len + 1) as f32;
        for i in 0..len {
            let w = (i as f32 + 0.5) / len as f32;
            let f = at(&fwd, before.len() + i);
            let b = at(&bwd, after.len() + (len - 1 - i));
            let ar = f * (1.0 - w) + b * w;
            let t = (i + 1) as f32 / h;
            let (t2, t3) = (t * t, t * t * t);
            let cubic = (2.0 * t3 - 3.0 * t2 + 1.0) * y0 + (t3 - 2.0 * t2 + t) * h * m0 + (-2.0 * t3 + 3.0 * t2) * y1 + (t3 - t2) * h * m1;
            let mut v = if (cubic * sign).abs() > (ar * sign).abs() && cubic * sign > 0.0 { cubic } else { ar };
            // the true signal was at least as loud as the clip level
            if v * sign < peak {
                v = sign * peak;
            }
            if let Some(o) = y.get_mut(s + i) {
                *o = clean(v);
            }
        }
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn a_damaged_clip_gets_a_diagnosis_and_a_chain_in_order() {
        let mut x: Vec<f32> = sine(440.0, 3.0, 0.3);
        let hum = sine(60.0, 3.0, 0.05);
        let hum2 = sine(120.0, 3.0, 0.03);
        let hiss = noise(x.len(), 0.01, 3);
        for i in 0..x.len() {
            x[i] += hum[i] + hum2[i] + hiss[i] + 0.02;
        }
        for c in [10_000, 50_000, 90_000] {
            x[c] += 0.8;
        }
        let f = diagnose(&x, 48_000);
        let kinds: Vec<Problem> = f.iter().map(|f| f.problem).collect();
        assert!(kinds.contains(&Problem::DcOffset), "{kinds:?}");
        assert!(kinds.contains(&Problem::Hum), "{kinds:?}");
        assert!(kinds.contains(&Problem::Clicks), "{kinds:?}");
        let hum = f.iter().find(|f| f.problem == Problem::Hum).unwrap();
        assert_eq!(hum.fix.params[0], ("frequency".to_string(), 1.0));
        let c = chain(&f);
        assert_eq!(c.first().unwrap().node, "audio.filter");
        assert!(diagnose(&sine(440.0, 1.0, 0.3), 48_000).iter().all(|f| f.problem != Problem::Hum));
    }

    #[test]
    fn clipping_is_found_and_rebuilt() {
        let clean_sig = sine(200.0, 0.5, 1.0);
        let clipped: Vec<f32> = clean_sig.iter().map(|v| v.clamp(-0.7, 0.7)).collect();
        let f = diagnose(&clipped, 48_000);
        assert!(f.iter().any(|f| f.problem == Problem::Clipping));
        let y = declip(&clipped);
        let err = |a: &[f32]| a.iter().zip(&clean_sig).map(|(a, b)| (a - b).powi(2)).sum::<f32>();
        assert!(err(&y) < err(&clipped) * 0.2, "{} vs {}", err(&y), err(&clipped));
    }

    #[test]
    fn hostile_input() {
        assert!(diagnose(&[f32::NAN; 10_000], 0).len() <= 7);
        assert_eq!(declip(&[f32::INFINITY; 5]).len(), 5);
        assert!(ar_fit(&[0.0; 4], 16).is_none());
    }
}
