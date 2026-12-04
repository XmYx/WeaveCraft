//! Matching one recording to another: harmony-aware pitch matching of a dub to a guide, EQ and
//! ambience match, and loudness optimisation for any channel layout up to 7.1.2.

use craft_audio_dsp::loudness::LoudnessMeter;
use serde::{Deserialize, Serialize};

use crate::notes::{Edit, Notes, Op};
use crate::stft::Stft;
use crate::{at, clean};

// --- harmony-aware pitch matching ---

/// Pitch-matching settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PitchMatch {
    /// How far notes move toward the guide, 0..1.
    pub amount: f64,
    /// Intervals (semitones, folded into an octave) within this of a unison count as unisons.
    pub unison: f64,
    /// Seconds of dub time left alone.
    pub protect: Vec<(f64, f64)>,
}

impl Default for PitchMatch {
    fn default() -> Self {
        PitchMatch { amount: 1.0, unison: 1.0, protect: Vec::new() }
    }
}

/// Edits that match `dub`'s notes to `guide`'s: a dub note sounding with a guide note in unison
/// (or octaves) takes the guide's pitch centre and vibrato depth; a dub note a harmony away keeps
/// its pitch, so a harmony part stays a harmony. Notes in protected ranges are skipped.
pub fn match_pitch(guide: &Notes, dub: &Notes, m: &PitchMatch) -> Vec<Op> {
    let amount = if m.amount.is_finite() { m.amount.clamp(0.0, 1.0) } else { 1.0 };
    let unison = if m.unison.is_finite() { m.unison.clamp(0.0, 3.0) } else { 1.0 };
    let (gf, df) = (guide.fps(), dub.fps());
    let mut ops = Vec::new();
    for d in dub.notes.iter().filter(|n| n.active) {
        let (ds, de) = (d.start as f64 / df, d.end as f64 / df);
        if m.protect.iter().any(|(a, b)| ds < *b && *a < de) {
            continue;
        }
        let best = guide
            .notes
            .iter()
            .filter(|g| g.active)
            .map(|g| (g, (de.min(g.end as f64 / gf) - ds.max(g.start as f64 / gf)).max(0.0)))
            .filter(|(_, o)| *o > 0.0)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let Some((g, _)) = best else { continue };
        let target = g.pitch + g.edit.pitch;
        let interval = target - d.pitch;
        let octaves = (interval / 12.0).round();
        let folded = interval - octaves * 12.0;
        if folded.abs() > unison {
            continue; // a harmony: keep it
        }
        let vib = if d.vibrato_depth > 1e-3 { (g.vibrato_depth / d.vibrato_depth).clamp(0.0, 3.0) } else { d.edit.vibrato };
        let edit = Edit { pitch: d.edit.pitch + (folded - d.edit.pitch) * amount, vibrato: d.edit.vibrato + (vib - d.edit.vibrato) * amount, ..d.edit };
        ops.push(Op::SetEdit { id: d.id, edit });
    }
    ops
}

// --- EQ and ambience match ---

/// The long-term average magnitude spectrum of `x`.
fn ltas(stft: &Stft, x: &[f32]) -> Vec<f32> {
    let spec = stft.analyse(x);
    let mut acc = vec![0.0f32; spec.bins];
    for t in 0..spec.frames {
        for (k, a) in acc.iter_mut().enumerate() {
            *a += spec.mag(t, k).powi(2);
        }
    }
    acc.iter().map(|a| (a / spec.frames.max(1) as f32).sqrt()).collect()
}

/// Smooths a spectrum over a third of an octave.
fn third_octave(v: &[f32]) -> Vec<f32> {
    (0..v.len())
        .map(|k| {
            let (a, b) = (((k as f64) / 1.122).floor() as usize, ((k as f64 * 1.122).ceil() as usize + 1).min(v.len()));
            let s = v.get(a..b).unwrap_or_default();
            s.iter().sum::<f32>() / s.len().max(1) as f32
        })
        .collect()
}

/// `target` filtered so its average spectrum takes on `reference`'s, `amount` (0..1) of the way,
/// at most ±12 dB per band.
pub fn eq_match(reference: &[f32], target: &[f32], sample_rate: u32, amount: f64) -> Vec<f32> {
    let sr = crate::rate(sample_rate);
    let (reference, target) = (crate::clip(reference, sr), crate::clip(target, sr));
    let stft = Stft::for_rate(sr);
    let (r, t) = (third_octave(&ltas(&stft, &reference)), third_octave(&ltas(&stft, &target)));
    let a = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 1.0 } as f32;
    let curve: Vec<f32> = r.iter().zip(&t).map(|(r, t)| if *t > 1e-9 && *r > 1e-9 { (r / t).clamp(0.25, 4.0).powf(a) } else { 1.0 }).collect();
    let spec = stft.analyse(&target);
    let mask: Vec<f32> = (0..spec.frames * spec.bins).map(|i| at(&curve, i % spec.bins.max(1))).collect();
    let mut out = stft.synthesise(&spec.masked(&mask));
    out.resize(target.len(), 0.0);
    out
}

/// The background floor of `x` per bin: the 10th percentile of each bin's magnitude, scaled to
/// the RMS magnitude of noise with that percentile (a Rayleigh distribution's 10th percentile is
/// 0.325 of its RMS).
fn floor_of(stft: &Stft, x: &[f32]) -> Vec<f32> {
    let spec = stft.analyse(x);
    (0..spec.bins)
        .map(|k| {
            let mut v: Vec<f32> = (0..spec.frames).map(|t| spec.mag(t, k)).collect();
            if v.is_empty() {
                return 0.0;
            }
            let i = v.len() / 10;
            v.select_nth_unstable_by(i, |a, b| a.total_cmp(b));
            at(&v, i) / 0.325
        })
        .collect()
}

/// `target` with room tone added where its background is quieter than `reference`'s, so cuts
/// between the two recordings do not reveal a change of room. Returns (result, the tone added).
pub fn ambience_match(reference: &[f32], target: &[f32], sample_rate: u32, seed: u64) -> (Vec<f32>, Vec<f32>) {
    let sr = crate::rate(sample_rate);
    let (reference, target) = (crate::clip(reference, sr), crate::clip(target, sr));
    let stft = Stft::for_rate(sr);
    let (rf, tf) = (floor_of(&stft, &reference), floor_of(&stft, &target));
    let missing: Vec<f32> = rf.iter().zip(&tf).map(|(r, t)| (r * r - t * t).max(0.0).sqrt()).collect();
    // random-phase noise with that magnitude in every frame
    let mut spec = stft.analyse(&vec![0.0; target.len()]);
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for t in 0..spec.frames {
        for k in 0..spec.bins {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            let ph = (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f32 / (1u64 << 53) as f32 * std::f32::consts::TAU;
            if let Some(i) = spec.idx(t, k) {
                let m = at(&missing, k);
                if let (Some(r), Some(im)) = (spec.re.get_mut(i), spec.im.get_mut(i)) {
                    *r = m * ph.cos();
                    *im = m * ph.sin();
                }
            }
        }
    }
    let mut tone = stft.synthesise(&spec);
    tone.resize(target.len(), 0.0);
    // independent random-phase frames through the normalised overlap-add come out sqrt(n / hop)
    // too quiet (each frame's variance is |X|² / n, averaged over the n / hop frames that overlap)
    let k = (stft.n() as f32 / stft.hop().max(1) as f32).sqrt();
    tone.iter_mut().for_each(|v| *v *= k);
    let out = target.iter().zip(&tone).map(|(a, b)| clean(a + b)).collect();
    (out, tone)
}

// --- loudness ---

/// Channel layouts up to 7.1.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Mono,
    Stereo,
    Surround51,
    Surround71,
    Immersive712,
}

impl Layout {
    pub const ALL: [Layout; 5] = [Layout::Mono, Layout::Stereo, Layout::Surround51, Layout::Surround71, Layout::Immersive712];

    pub fn channels(self) -> usize {
        match self {
            Layout::Mono => 1,
            Layout::Stereo => 2,
            Layout::Surround51 => 6,
            Layout::Surround71 => 8,
            Layout::Immersive712 => 10,
        }
    }

    /// The layout with `n` channels.
    pub fn of(n: usize) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.channels() == n)
    }

    /// Channel names (SMPTE order: L R C LFE Ls Rs Lrs Rrs Ltf Rtf).
    pub fn names(self) -> &'static [&'static str] {
        const ALL: [&str; 10] = ["L", "R", "C", "LFE", "Ls", "Rs", "Lrs", "Rrs", "Ltf", "Rtf"];
        match self {
            Layout::Mono => &["M"],
            other => ALL.get(..other.channels()).unwrap_or(&ALL),
        }
    }

    /// BS.1770 channel weights: LFE excluded, surrounds +1.5 dB.
    fn weights(self) -> Vec<f64> {
        self.names()
            .iter()
            .map(|n| {
                if *n == "LFE" {
                    0.0
                } else if n.contains('s') || n.ends_with("tf") {
                    1.41
                } else {
                    1.0
                }
            })
            .collect()
    }
}

/// What loudness optimisation did.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    /// Integrated loudness before, LUFS.
    pub before: f64,
    /// After, LUFS.
    pub after: f64,
    /// Gain applied, dB.
    pub gain: f64,
    /// True peak after, dBTP.
    pub peak: f64,
}

/// Integrated loudness of `channels` in `layout`, LUFS.
pub fn integrated(channels: &[Vec<f32>], sample_rate: u32, layout: Layout) -> f64 {
    let mut m = LoudnessMeter::new(f64::from(crate::rate(sample_rate)), channels.len().max(1));
    m.set_channel_weights(&layout.weights());
    let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    m.process(&refs);
    m.integrated()
}

/// The true peak (4× oversampled by cubic interpolation) of `channels`, dBTP.
pub fn true_peak(channels: &[Vec<f32>]) -> f64 {
    let mut peak = 0.0f32;
    for c in channels {
        for k in 0..c.len() {
            let (y0, y1, y2, y3) = (at(c, k.wrapping_sub(1)), at(c, k), at(c, k + 1), at(c, k + 2));
            for q in 0..4 {
                let t = q as f32 / 4.0;
                // Catmull-Rom
                let v = 0.5 * (2.0 * y1 + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t * t + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t * t * t);
                peak = peak.max(v.abs());
            }
        }
    }
    crate::db(f64::from(peak))
}

/// Brings `channels` to `target` LUFS without the true peak passing `ceiling` dBTP: a gain, then
/// a look-ahead limiter on all channels together where peaks would pass.
pub fn optimise(channels: &mut [Vec<f32>], sample_rate: u32, layout: Layout, target: f64, ceiling: f64) -> Result<Loudness, String> {
    if channels.len() != layout.channels() {
        return Err(format!("{} channels given for a {}-channel layout", channels.len(), layout.channels()));
    }
    let sr = crate::rate(sample_rate);
    let target = if target.is_finite() { target.clamp(-70.0, 0.0) } else { -23.0 };
    let ceiling = if ceiling.is_finite() { ceiling.clamp(-20.0, 0.0) } else { -1.0 };
    for c in channels.iter_mut() {
        *c = crate::clip(c, sr);
    }
    let before = integrated(channels, sr, layout);
    if !before.is_finite() || before < -69.0 {
        return Err("the clip is silent".into());
    }
    let g = target - before;
    let lin = crate::gain(g) as f32;
    channels.iter_mut().for_each(|c| c.iter_mut().for_each(|v| *v *= lin));
    // limiter: gain = min over a 5 ms look-ahead of ceiling / |x|, with a 50 ms release
    let ceil = crate::gain(ceiling - 0.3) as f32;
    let len = channels.iter().map(Vec::len).max().unwrap_or(0);
    let look = (f64::from(sr) * 0.005) as usize;
    let mut need = vec![1.0f32; len];
    for c in channels.iter() {
        for (k, v) in c.iter().enumerate() {
            if v.abs() > ceil
                && let Some(n) = need.get_mut(k)
            {
                *n = n.min(ceil / v.abs());
            }
        }
    }
    // spread each reduction back over the look-ahead, then release smoothly
    let mut env = vec![1.0f32; len];
    let mut q: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for k in 0..len + look {
        if k < len {
            while q.back().is_some_and(|b| at(&need, *b) >= at(&need, k)) {
                q.pop_back();
            }
            q.push_back(k);
        }
        if k >= look {
            let i = k - look;
            while q.front().is_some_and(|f| *f + look < i) {
                q.pop_front();
            }
            // window [i, i + look]
            if let Some(e) = env.get_mut(i) {
                *e = q.front().map_or(1.0, |f| at(&need, *f));
            }
        }
    }
    let rel = (-1.0 / (f64::from(sr) * 0.05)).exp() as f32;
    let mut g_now = 1.0f32;
    for e in env.iter_mut() {
        g_now = if *e < g_now { *e } else { *e + (g_now - *e) * rel };
        *e = g_now;
    }
    for c in channels.iter_mut() {
        for (v, e) in c.iter_mut().zip(&env) {
            *v = clean(*v * e);
        }
    }
    Ok(Loudness { before, after: integrated(channels, sr, layout), gain: g, peak: true_peak(channels) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn eq_match_moves_the_spectrum_toward_the_reference() {
        let bright: Vec<f32> = noise(48_000, 0.3, 1).windows(2).map(|w| w[1] - w[0]).collect();
        let dull: Vec<f32> = noise(48_000, 0.3, 2).windows(2).map(|w| w[1] + w[0]).collect();
        let y = eq_match(&bright, &dull, 48_000, 1.0);
        let stft = Stft::for_rate(48_000);
        let hi = |x: &[f32]| {
            let l = ltas(&stft, x);
            l[700..900].iter().sum::<f32>() / l[20..60].iter().sum::<f32>()
        };
        assert!(hi(&y) > hi(&dull) * 2.5, "{} {}", hi(&y), hi(&dull));
    }

    #[test]
    fn ambience_fills_a_quieter_room() {
        let room = noise(96_000, 0.02, 3);
        let dry = vec![0.0f32; 96_000];
        let (out, tone) = ambience_match(&room, &dry, 48_000, 9);
        let d = crate::db(f64::from(crate::rms(&out[4800..90_000]) / crate::rms(&room[4800..90_000])));
        assert!(d.abs() < 3.0, "{d}");
        assert_eq!(tone.len(), dry.len());
    }

    #[test]
    fn loudness_lands_on_target_under_the_ceiling() {
        let mut ch = vec![tone(|_| 220.0, 3.0, 0.05), tone(|_| 330.0, 3.0, 0.05)];
        let r = optimise(&mut ch, 48_000, Layout::Stereo, -14.0, -1.0).unwrap();
        assert!((r.after - -14.0).abs() < 1.0, "{r:?}");
        assert!(r.peak <= -0.9, "{r:?}");
        let mut loud = vec![tone(|_| 220.0, 3.0, 0.9)];
        let r = optimise(&mut loud, 48_000, Layout::Mono, -5.0, -1.0).unwrap();
        assert!(r.peak <= -0.9, "{r:?}");
    }

    #[test]
    fn layouts_up_to_7_1_2() {
        assert_eq!(Layout::Immersive712.channels(), 10);
        assert_eq!(Layout::of(6), Some(Layout::Surround51));
        assert_eq!(Layout::Surround51.names()[3], "LFE");
        let mut ch: Vec<Vec<f32>> = (0..10).map(|i| sine(200.0 + 50.0 * i as f64, 2.0, 0.05)).collect();
        assert!(optimise(&mut ch, 48_000, Layout::Immersive712, -23.0, -2.0).is_ok());
        let mut wrong = vec![vec![0.0f32; 10]; 3];
        assert!(optimise(&mut wrong, 48_000, Layout::Stereo, -23.0, -1.0).is_err());
        let mut silent = vec![vec![0.0f32; 48_000]];
        assert!(optimise(&mut silent, 48_000, Layout::Mono, -23.0, -1.0).is_err());
    }

    #[test]
    fn unisons_follow_the_guide_and_harmonies_keep_their_pitch() {
        let guide = Notes::detect(&tone(|_| 220.0, 0.8, 0.4), 48_000);
        let flat = Notes::detect(&tone(|_| 220.0 * 2f64.powf(-0.4 / 12.0), 0.8, 0.4), 48_000);
        let third = Notes::detect(&tone(|_| 277.18, 0.8, 0.4), 48_000);
        let ops = match_pitch(&guide, &flat, &PitchMatch::default());
        assert_eq!(ops.len(), 1);
        let Op::SetEdit { edit, .. } = &ops[0] else { panic!() };
        assert!((edit.pitch - 0.4).abs() < 0.1, "{}", edit.pitch);
        assert!(match_pitch(&guide, &third, &PitchMatch::default()).is_empty());
        let protect = PitchMatch { protect: vec![(0.0, 10.0)], ..PitchMatch::default() };
        assert!(match_pitch(&guide, &flat, &protect).is_empty());
    }
}
