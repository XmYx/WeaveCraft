//! Stem separation with soft masks that always sum to one, so the stems add back to the source
//! exactly (the stem view's promise).
//!
//! The DSP method starts from harmonic/percussive separation by median filtering (Fitzgerald
//! 2010): a bin that is steady across time is harmonic, one that is spread across frequency is
//! percussive. The song preset then takes the predominant pitch's harmonic comb as the lead voice
//! and the low harmonic content as bass. The drum preset splits the percussive part into kick,
//! snare, toms, hi-hat, ride and crash with non-negative matrix factorisation (Lee and Seung 2001,
//! KL divergence) started from band-shaped templates. The dialogue preset takes the dialogue mask
//! from [`crate::dialogue`] and splits the rest into music (harmonic) and effects (percussive).
//! A learned model ([`crate::model`]) replaces the DSP method when one is installed.

use serde::{Deserialize, Serialize};

use crate::model::AudioModel;
use crate::stft::{Spec, Stft};
use crate::{at, clean, median};

/// What to split a clip into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Vocals, drums, bass and other.
    Song,
    /// Kick, snare, toms, hi-hat, ride, crash and other.
    Drums,
    /// Dialogue, music and effects.
    Dialogue,
    /// Harmonic and percussive.
    HarmonicPercussive,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::Song, Preset::Drums, Preset::Dialogue, Preset::HarmonicPercussive];

    pub fn id(self) -> &'static str {
        match self {
            Preset::Song => "song",
            Preset::Drums => "drums",
            Preset::Dialogue => "dialogue",
            Preset::HarmonicPercussive => "harmonic_percussive",
        }
    }

    pub fn from_id(id: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.id() == id)
    }

    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Preset::Song => "Song: vocals, drums, bass, other",
            Preset::Drums => "Drums: seven stems",
            Preset::Dialogue => "Dialogue, music and effects",
            Preset::HarmonicPercussive => "Harmonic and percussive",
        }
    }

    /// The stems' ids, in order.
    pub fn stems(self) -> &'static [&'static str] {
        match self {
            Preset::Song => &["vocals", "drums", "bass", "other"],
            Preset::Drums => &["kick", "snare", "toms", "hihat", "ride", "crash", "other"],
            Preset::Dialogue => &["dialogue", "music", "effects"],
            Preset::HarmonicPercussive => &["harmonic", "percussive"],
        }
    }

    /// The model id that does this preset when installed.
    pub fn model(self) -> Option<&'static str> {
        match self {
            Preset::Song => Some("sep.song4"),
            Preset::Drums => Some("sep.drums7"),
            Preset::Dialogue => Some("sep.dme3"),
            Preset::HarmonicPercussive => None,
        }
    }
}

/// The English name of a stem id (the app translates it).
pub fn stem_label(id: &str) -> &'static str {
    match id {
        "vocals" => "Vocals",
        "drums" => "Drums",
        "bass" => "Bass",
        "kick" => "Kick",
        "snare" => "Snare",
        "toms" => "Toms",
        "hihat" => "Hi-hat",
        "ride" => "Ride",
        "crash" => "Crash",
        "dialogue" => "Dialogue",
        "music" => "Music",
        "effects" => "Effects",
        "background" => "Background",
        "harmonic" => "Harmonic",
        "percussive" => "Percussive",
        _ => "Other",
    }
}

/// One separated stem.
#[derive(Clone, Debug, PartialEq)]
pub struct Stem {
    pub id: String,
    pub samples: Vec<f32>,
}

/// A clip's stems, time-aligned with it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stems {
    pub sample_rate: u32,
    pub stems: Vec<Stem>,
    /// What made them: "dsp" or the model id.
    pub method: String,
}

impl Stems {
    /// The sum of the stems that play: with any solo, only soloed stems; otherwise every stem not
    /// muted. `mute` and `solo` are per stem (missing entries read false).
    pub fn mix(&self, mute: &[bool], solo: &[bool]) -> Vec<f32> {
        let len = self.stems.iter().map(|s| s.samples.len()).max().unwrap_or(0);
        let any_solo = solo.iter().any(|s| *s);
        let mut out = vec![0.0f32; len];
        for (i, s) in self.stems.iter().enumerate() {
            let plays = if any_solo { solo.get(i).copied().unwrap_or(false) } else { !mute.get(i).copied().unwrap_or(false) };
            if plays {
                for (o, v) in out.iter_mut().zip(&s.samples) {
                    *o += v;
                }
            }
        }
        out.iter_mut().for_each(|v| *v = clean(*v));
        out
    }

    /// The largest difference between the stems' sum and `source`.
    pub fn residual(&self, source: &[f32]) -> f32 {
        let sum = self.mix(&[], &[]);
        source.iter().enumerate().map(|(i, s)| (clean(*s) - at(&sum, i)).abs()).fold(0.0, f32::max)
    }
}

/// How to separate.
pub enum Method<'a> {
    /// The signal-processing method (always available).
    Dsp,
    /// A learned model; its outputs are taken in the preset's stem order.
    Model(&'a mut dyn AudioModel),
}

/// Splits `x` into the preset's stems.
pub fn separate(x: &[f32], sample_rate: u32, preset: Preset, method: Method<'_>, cancel: &dyn Fn() -> bool) -> Result<Stems, String> {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    match method {
        Method::Model(m) => model_stems(&x, sr, preset, m, cancel),
        Method::Dsp => {
            let stft = Stft::for_rate(sr);
            let spec = stft.analyse(&x);
            let masks = match preset {
                Preset::Song => song_masks(&spec, sr),
                Preset::Drums => drum_masks(&spec, sr, cancel)?,
                Preset::Dialogue => dialogue_masks(&spec, sr),
                Preset::HarmonicPercussive => {
                    let mh = hpss(&spec);
                    let mp = mh.iter().map(|h| 1.0 - h).collect();
                    vec![mh, mp]
                }
            };
            if cancel() {
                return Err("cancelled".into());
            }
            let mut stems: Vec<Stem> =
                preset.stems().iter().zip(&masks).map(|(id, m)| Stem { id: (*id).into(), samples: stft.synthesise(&spec.masked(m)) }).collect();
            settle(&x, &mut stems);
            Ok(Stems { sample_rate: sr, stems, method: "dsp".into() })
        }
    }
}

/// Puts whatever the stems miss of `x` (rounding, edges) into the last stem, so they sum to it.
fn settle(x: &[f32], stems: &mut [Stem]) {
    let n = stems.len();
    let mut sum = vec![0.0f32; x.len()];
    for s in stems.iter_mut() {
        s.samples.resize(x.len(), 0.0);
        for (a, v) in sum.iter_mut().zip(&s.samples) {
            *a += v;
        }
    }
    if let Some(last) = stems.get_mut(n.wrapping_sub(1)) {
        for ((o, v), s) in last.samples.iter_mut().zip(x).zip(&sum) {
            *o += v - s;
        }
    }
}

fn model_stems(x: &[f32], sr: u32, preset: Preset, m: &mut dyn AudioModel, cancel: &dyn Fn() -> bool) -> Result<Stems, String> {
    let out = m.run(&[x.to_vec()], sr, cancel)?;
    let ids = preset.stems();
    if out.len() + 1 < ids.len() || out.is_empty() {
        return Err(format!("the model gave {} stems, {} expected", out.len(), ids.len()));
    }
    let mut stems: Vec<Stem> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| Stem { id: (*id).into(), samples: out.get(i).map(|v| v.iter().map(|s| clean(*s)).collect()).unwrap_or_default() })
        .collect();
    settle(x, &mut stems);
    Ok(Stems { sample_rate: sr, stems, method: m.id().into() })
}

/// The harmonic mask (percussive is its complement) by median filtering across time and
/// frequency, about 200 ms and 250 Hz wide.
pub fn hpss(spec: &Spec) -> Vec<f32> {
    let (frames, bins) = (spec.frames, spec.bins);
    let mags = spec.mags();
    let tk = 8usize; // half width in frames
    let fk = 8usize; // half width in bins
    let mut harm = vec![0.0f32; mags.len()];
    let mut perc = vec![0.0f32; mags.len()];
    let mut buf = Vec::with_capacity(2 * tk.max(fk) + 1);
    for t in 0..frames {
        for k in 0..bins {
            buf.clear();
            buf.extend((t.saturating_sub(tk)..(t + tk + 1).min(frames)).map(|u| at(&mags, u * bins + k)));
            harm[t * bins + k] = median(&mut buf);
            buf.clear();
            buf.extend((k.saturating_sub(fk)..(k + fk + 1).min(bins)).map(|q| at(&mags, t * bins + q)));
            perc[t * bins + k] = median(&mut buf);
        }
    }
    harm.iter().zip(&perc).map(|(h, p)| wiener(*h, *p)).collect()
}

fn wiener(a: f32, b: f32) -> f32 {
    let (a2, b2) = (a * a, b * b);
    if a2 + b2 > 1e-20 { a2 / (a2 + b2) } else { 0.5 }
}

/// The predominant pitch of each frame by harmonic summation over `mags`, with its salience
/// (0..1, the share of the frame's energy between `fmin` and 5 kHz its harmonics hold).
pub fn predominant(spec: &Spec, mags: &[f32], sr: u32, fmin: f64, fmax: f64) -> Vec<(f64, f32)> {
    let bins = spec.bins;
    let top = spec.bin(5000.0, sr).max(2);
    let steps = ((fmax / fmin).log2() * 36.0).ceil().max(1.0) as usize;
    let mut out = Vec::with_capacity(spec.frames);
    for t in 0..spec.frames {
        let row = mags.get(t * bins..(t + 1) * bins).unwrap_or_default();
        let floor_bin = spec.bin(fmin * 0.9, sr);
        let total: f32 = row.iter().take(top).skip(floor_bin).map(|m| m * m).sum();
        let mut best = (0.0f64, 0.0f32);
        for s in 0..=steps {
            let f0 = fmin * 2f64.powf(s as f64 / 36.0);
            let mut sal = 0.0f32;
            let mut w = 1.0f32;
            for h in 1..=10 {
                let k = spec.bin(f0 * h as f64, sr);
                if k >= top {
                    break;
                }
                let m = at(row, k.saturating_sub(1)).max(at(row, k)).max(at(row, k + 1));
                sal += w * m * m;
                w *= 0.85;
            }
            if sal > best.1 {
                best = (f0, sal);
            }
        }
        out.push((best.0, if total > 1e-12 { (best.1 / total).min(1.0) } else { 0.0 }));
    }
    // a voice holds its pitch for a while: keep frames whose neighbours agree
    let mut steady = out.clone();
    for t in 0..out.len() {
        let (f, s) = out.get(t).copied().unwrap_or((0.0, 0.0));
        let agree = (t.saturating_sub(2)..(t + 3).min(out.len())).filter(|u| out.get(*u).is_some_and(|o| (o.0 / f).log2().abs() < 1.0 / 12.0)).count();
        if let Some(o) = steady.get_mut(t) {
            *o = (f, if agree >= 4 { s } else { 0.0 });
        }
    }
    steady
}

/// A mask of the harmonics of `f0` (Gaussian lobes a bin or so wide) from `lo` to `hi` Hz.
pub fn comb(spec: &Spec, sr: u32, f0: f64, lo: f64, hi: f64, row: &mut [f32]) {
    row.iter_mut().for_each(|v| *v = 0.0);
    if !(f0.is_finite() && f0 > 20.0) {
        return;
    }
    let bin_hz = f64::from(sr) / spec.n.max(1) as f64;
    // at least the Hann window's main lobe, so a partial's whole peak is taken
    let sigma = (f0 * 0.02 / bin_hz).max(1.2);
    for (k, v) in row.iter_mut().enumerate() {
        let f = k as f64 * bin_hz;
        if f < lo || f > hi {
            continue;
        }
        let h = (f / f0).round().max(1.0);
        let d = (f - h * f0) / bin_hz;
        *v = (-(d * d) / (2.0 * sigma * sigma)).exp() as f32;
    }
}

fn song_masks(spec: &Spec, sr: u32) -> Vec<Vec<f32>> {
    let (frames, bins) = (spec.frames, spec.bins);
    let mh = hpss(spec);
    let harm_mags: Vec<f32> = spec.mags().iter().zip(&mh).map(|(m, h)| m * h).collect();
    let lead = predominant(spec, &harm_mags, sr, 110.0, 1100.0);
    let size = frames * bins;
    let (mut v, mut d, mut b) = (vec![0.0f32; size], vec![0.0f32; size], vec![0.0f32; size]);
    let mut row = vec![0.0f32; bins];
    for t in 0..frames {
        let (f0, sal) = lead.get(t).copied().unwrap_or((0.0, 0.0));
        if sal > 0.25 {
            comb(spec, sr, f0, 100.0, 9000.0, &mut row);
        } else {
            row.iter_mut().for_each(|r| *r = 0.0);
        }
        for k in 0..bins {
            let i = t * bins + k;
            let h = at(&mh, i);
            let f = spec.freq(k, sr);
            let low = 1.0 / (1.0 + (f / 180.0).powi(8)) as f32;
            let voc = h * at(&row, k) * (1.0 - low);
            let bass = (h - voc) * low;
            v[i] = voc;
            d[i] = 1.0 - h;
            b[i] = bass;
        }
    }
    let other: Vec<f32> = (0..size).map(|i| (1.0 - v[i] - d[i] - b[i]).max(0.0)).collect();
    vec![v, d, b, other]
}

/// (centre Hz, width in octaves, weight) bumps that make each drum's starting template.
const DRUMS: [&[(f64, f64, f32)]; 6] = [
    &[(60.0, 0.8, 1.0), (3500.0, 1.0, 0.05)],  // kick
    &[(200.0, 0.6, 0.8), (2500.0, 2.0, 0.5)],  // snare
    &[(130.0, 0.9, 1.0), (400.0, 0.8, 0.3)],   // toms
    &[(10_000.0, 0.8, 1.0)],                   // hi-hat
    &[(5000.0, 0.9, 0.8), (2500.0, 0.4, 0.4)], // ride
    &[(7000.0, 1.8, 1.0)],                     // crash
];

/// Log-spaced bands: (first bin, end bin).
fn bands(spec: &Spec, sr: u32, count: usize) -> Vec<(usize, usize)> {
    let lo = 30.0f64;
    let hi = (f64::from(sr) / 2.0).min(20_000.0);
    let mut out = Vec::with_capacity(count);
    let mut prev = 0usize;
    for b in 1..=count {
        let f = lo * (hi / lo).powf(b as f64 / count as f64);
        let e = (spec.bin(f, sr) + 1).max(prev + 1).min(spec.bins);
        if e > prev {
            out.push((prev, e));
            prev = e;
        }
    }
    if prev < spec.bins {
        out.push((prev, spec.bins));
    }
    out
}

fn drum_masks(spec: &Spec, sr: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Vec<f32>>, String> {
    let (frames, bins) = (spec.frames, spec.bins);
    let mh = hpss(spec);
    let mags = spec.mags();
    let bands = bands(spec, sr, 96);
    let nb = bands.len();
    // V: bands × frames of the percussive magnitudes
    let mut v = vec![0.0f32; nb * frames];
    for t in 0..frames {
        for (j, (a, e)) in bands.iter().enumerate() {
            v[j * frames + t] = (*a..*e).map(|k| at(&mags, t * bins + k) * (1.0 - at(&mh, t * bins + k))).sum::<f32>() + 1e-9;
        }
    }
    let kc = DRUMS.len() + 1; // and a free component for everything else
    let mut w = vec![0.0f32; nb * kc];
    for (j, (a, e)) in bands.iter().enumerate() {
        let f = spec.freq((a + e) / 2, sr).max(1.0);
        for (c, bumps) in DRUMS.iter().enumerate() {
            let g: f32 = bumps.iter().map(|(fc, width, wt)| wt * (-((f / fc).log2() / width).powi(2) * 2.0).exp() as f32).sum();
            w[j * kc + c] = g + 1e-3;
        }
        w[j * kc + DRUMS.len()] = 0.3;
    }
    let mut h = vec![1.0f32; kc * frames];
    nmf_kl(&v, &mut w, &mut h, nb, frames, kc, 60, cancel)?;
    // per-component masks in band space, spread back to bins, times the percussive mask
    let mut masks = vec![vec![0.0f32; frames * bins]; kc];
    for t in 0..frames {
        for (j, (a, e)) in bands.iter().enumerate() {
            let parts: Vec<f32> = (0..kc).map(|c| at(&w, j * kc + c) * at(&h, c * frames + t)).collect();
            let total: f32 = parts.iter().sum::<f32>().max(1e-20);
            for k in *a..*e {
                let p = 1.0 - at(&mh, t * bins + k);
                for (c, m) in masks.iter_mut().enumerate() {
                    m[t * bins + k] = p * at(&parts, c) / total;
                }
            }
        }
    }
    // the harmonic part joins "other"
    if let Some(other) = masks.last_mut() {
        for (o, hm) in other.iter_mut().zip(&mh) {
            *o += hm;
        }
    }
    Ok(masks)
}

/// Non-negative matrix factorisation V ≈ W·H under the KL divergence (multiplicative updates).
/// `v` is rows × cols, `w` rows × k, `h` k × cols, all row-major. W is held for the first half
/// of the iterations so the templates keep their meaning.
#[allow(clippy::too_many_arguments)]
pub fn nmf_kl(v: &[f32], w: &mut [f32], h: &mut [f32], rows: usize, cols: usize, k: usize, iters: usize, cancel: &dyn Fn() -> bool) -> Result<(), String> {
    if v.len() != rows * cols || w.len() != rows * k || h.len() != k * cols {
        return Err("matrix sizes disagree".into());
    }
    let mut wh = vec![0.0f32; rows * cols];
    let mut ratio = vec![0.0f32; rows * cols];
    for it in 0..iters.min(500) {
        if cancel() {
            return Err("cancelled".into());
        }
        product(w, h, &mut wh, rows, cols, k);
        for ((r, a), b) in ratio.iter_mut().zip(v).zip(&wh) {
            *r = a / b.max(1e-20);
        }
        // H ← H ⊙ (Wᵀ (V/WH)) / (Wᵀ 1)
        for c in 0..k {
            let wsum: f32 = (0..rows).map(|i| w[i * k + c]).sum::<f32>().max(1e-20);
            for j in 0..cols {
                let num: f32 = (0..rows).map(|i| w[i * k + c] * ratio[i * cols + j]).sum();
                h[c * cols + j] *= num / wsum;
            }
        }
        if it >= iters / 2 {
            product(w, h, &mut wh, rows, cols, k);
            for ((r, a), b) in ratio.iter_mut().zip(v).zip(&wh) {
                *r = a / b.max(1e-20);
            }
            for c in 0..k {
                let hsum: f32 = (0..cols).map(|j| h[c * cols + j]).sum::<f32>().max(1e-20);
                for i in 0..rows {
                    let num: f32 = (0..cols).map(|j| h[c * cols + j] * ratio[i * cols + j]).sum();
                    w[i * k + c] *= num / hsum;
                }
            }
        }
    }
    Ok(())
}

fn product(w: &[f32], h: &[f32], out: &mut [f32], rows: usize, cols: usize, k: usize) {
    for i in 0..rows {
        for j in 0..cols {
            out[i * cols + j] = (0..k).map(|c| w[i * k + c] * h[c * cols + j]).sum();
        }
    }
}

fn dialogue_masks(spec: &Spec, sr: u32) -> Vec<Vec<f32>> {
    let d = crate::dialogue::mask(spec, sr, 1.0);
    let mh = hpss(spec);
    let music: Vec<f32> = d.iter().zip(&mh).map(|(d, h)| (1.0 - d) * h).collect();
    let fx: Vec<f32> = d.iter().zip(&mh).map(|(d, h)| (1.0 - d) * (1.0 - h)).collect();
    vec![d, music, fx]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    /// A steady chord pad plus a click every 0.25 s.
    fn mix() -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let pad: Vec<f32> = sine(330.0, 2.0, 0.3).iter().zip(sine(440.0, 2.0, 0.2)).map(|(a, b)| a + b).collect();
        let mut clicks = vec![0.0f32; pad.len()];
        for c in (0..pad.len()).step_by(12_000) {
            for (i, v) in noise(300, 0.8, c as u64 + 1).iter().enumerate() {
                if let Some(s) = clicks.get_mut(c + 2000 + i) {
                    *s = v * (-(i as f32) / 60.0).exp();
                }
            }
        }
        let x = pad.iter().zip(&clicks).map(|(a, b)| a + b).collect();
        (x, pad, clicks)
    }

    #[test]
    fn harmonic_and_percussive_parts_split_and_sum_back() {
        let (x, pad, clicks) = mix();
        let s = separate(&x, 48_000, Preset::HarmonicPercussive, Method::Dsp, &|| false).unwrap();
        assert!(s.residual(&x) < 1e-3, "{}", s.residual(&x));
        assert!(corr(&s.stems[0].samples, &pad) > 0.9, "{}", corr(&s.stems[0].samples, &pad));
        assert!(corr(&s.stems[1].samples, &clicks) > 0.6, "{}", corr(&s.stems[1].samples, &clicks));
    }

    #[test]
    fn every_preset_sums_back_to_the_source() {
        let (x, ..) = mix();
        for p in Preset::ALL {
            let s = separate(&x, 48_000, p, Method::Dsp, &|| false).unwrap();
            assert_eq!(s.stems.len(), p.stems().len());
            assert!(s.residual(&x) < 1e-3, "{p:?} {}", s.residual(&x));
        }
    }

    #[test]
    fn the_song_preset_finds_a_lead_voice_and_bass() {
        let voice = tone(|t| 300.0 * 2f64.powf(0.3 / 12.0 * (std::f64::consts::TAU * 5.0 * t).sin()), 2.0, 0.4);
        let bass = sine(65.0, 2.0, 0.4);
        let x: Vec<f32> = voice.iter().zip(&bass).map(|(a, b)| a + b).collect();
        let s = separate(&x, 48_000, Preset::Song, Method::Dsp, &|| false).unwrap();
        assert!(corr(&s.stems[0].samples, &voice) > 0.8, "vocals {}", corr(&s.stems[0].samples, &voice));
        assert!(corr(&s.stems[2].samples, &bass) > 0.8, "bass {}", corr(&s.stems[2].samples, &bass));
    }

    #[test]
    fn drum_stems_put_low_hits_in_the_kick_and_high_hiss_in_the_hihat() {
        let mut kick = vec![0.0f32; 96_000];
        let mut hat = vec![0.0f32; 96_000];
        for c in (0..96_000).step_by(24_000) {
            for i in 0..6000 {
                kick[c + i] = (std::f32::consts::TAU * 55.0 * i as f32 / 48_000.0).sin() * (-(i as f32) / 1500.0).exp() * 0.8;
            }
        }
        let n = noise(96_000, 1.0, 7);
        let hp: Vec<f32> = n.windows(2).map(|w| (w[1] - w[0]) * 0.5).collect();
        for c in (12_000..96_000).step_by(24_000) {
            for i in 0..2000 {
                hat[c + i] = hp[c + i] * (-(i as f32) / 400.0).exp();
            }
        }
        let x: Vec<f32> = kick.iter().zip(&hat).map(|(a, b)| a + b).collect();
        let s = separate(&x, 48_000, Preset::Drums, Method::Dsp, &|| false).unwrap();
        let energy = |v: &[f32]| v.iter().map(|s| s * s).sum::<f32>();
        let k = &s.stems[0].samples;
        let h = &s.stems[3].samples;
        assert!(corr(k, &kick) > 0.7, "kick {}", corr(k, &kick));
        assert!(corr(h, &hat) > 0.5, "hat {}", corr(h, &hat));
        assert!(energy(&k[12_000..14_000]) < energy(&hat[12_000..14_000]) * 0.2);
    }

    #[test]
    fn mute_and_solo_pick_what_plays() {
        let s = Stems {
            sample_rate: 48_000,
            stems: vec![Stem { id: "a".into(), samples: vec![1.0; 4] }, Stem { id: "b".into(), samples: vec![2.0; 4] }],
            method: "dsp".into(),
        };
        assert_eq!(s.mix(&[], &[]), vec![3.0; 4]);
        assert_eq!(s.mix(&[true], &[]), vec![2.0; 4]);
        assert_eq!(s.mix(&[true, false], &[true]), vec![1.0; 4]);
    }

    #[test]
    fn hostile_input_and_cancel() {
        assert!(separate(&[f32::NAN; 100], 0, Preset::Drums, Method::Dsp, &|| false).is_ok());
        assert!(separate(&noise(48_000, 0.1, 1), 48_000, Preset::Drums, Method::Dsp, &|| true).is_err());
        let (mut w, mut h) = (vec![1.0; 2], vec![1.0; 2]);
        assert!(nmf_kl(&[1.0; 3], &mut w, &mut h, 2, 2, 1, 5, &|| false).is_err());
    }
}
