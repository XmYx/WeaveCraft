//! Tempo and beats of a recording played in free time, and the tempo map the user corrects.
//!
//! The onset strength is the positive spectral flux of log magnitudes; the global tempo is the
//! autocorrelation peak of that envelope weighted towards a moderate tempo; the beats come from
//! dynamic programming that trades onset strength against steady spacing (Ellis, "Beat tracking
//! by dynamic programming", 2007). A tempo map is the list of beat times: its local tempo follows
//! the spacing, so a performance that drifts keeps its drift. Edits ([`TempoOp`]) move, add and
//! remove beats or shift them all.

use serde::{Deserialize, Serialize};

use crate::stft::Stft;

/// The slowest and fastest tempo looked for.
pub const BPM_RANGE: (f64, f64) = (40.0, 240.0);
/// The most beats a map holds.
pub const MAX_BEATS: usize = 100_000;

/// A recording's beats.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TempoMap {
    /// The overall tempo, from the median beat spacing.
    pub bpm: f64,
    /// Beat times in seconds, rising.
    pub beats: Vec<f64>,
}

/// One correction to a tempo map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TempoOp {
    /// Moves beat `index` to `to` seconds (kept between its neighbours).
    MoveBeat {
        index: usize,
        to: f64,
    },
    /// Adds a beat at `at` seconds.
    AddBeat {
        at: f64,
    },
    RemoveBeat {
        index: usize,
    },
    /// Moves every beat by `seconds`.
    Shift {
        seconds: f64,
    },
    /// Doubles the beats (a beat between each pair) or halves them (every other one).
    Double,
    Halve,
}

impl TempoMap {
    fn from_beats(mut beats: Vec<f64>) -> TempoMap {
        beats.retain(|b| b.is_finite());
        beats.sort_by(f64::total_cmp);
        beats.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        beats.truncate(MAX_BEATS);
        let mut gaps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 1e-6).collect();
        gaps.sort_by(f64::total_cmp);
        let bpm = gaps.get(gaps.len() / 2).map_or(0.0, |g| 60.0 / g);
        TempoMap { bpm, beats }
    }

    /// The local tempo at `t` seconds, from the beats around it (the overall tempo outside).
    pub fn bpm_at(&self, t: f64) -> f64 {
        let i = self.beats.partition_point(|b| *b <= t);
        match (i.checked_sub(1).and_then(|k| self.beats.get(k)), self.beats.get(i)) {
            (Some(a), Some(b)) if b - a > 1e-6 => 60.0 / (b - a),
            _ => self.bpm,
        }
    }

    /// Applies one correction; a refused one changes nothing.
    pub fn apply(&mut self, op: &TempoOp) -> Result<(), String> {
        let fin = |v: f64, what: &str| if v.is_finite() { Ok(v) } else { Err(format!("{what} must be a number")) };
        let mut beats = self.beats.clone();
        match *op {
            TempoOp::MoveBeat { index, to } => {
                let to = fin(to, "to")?;
                let lo = index.checked_sub(1).and_then(|k| beats.get(k)).copied().unwrap_or(f64::MIN) + 1e-3;
                let hi = beats.get(index + 1).copied().unwrap_or(f64::MAX) - 1e-3;
                let b = beats.get_mut(index).ok_or_else(|| format!("there is no beat {index}"))?;
                *b = to.clamp(lo.min(hi), hi.max(lo));
            }
            TempoOp::AddBeat { at } => {
                if beats.len() >= MAX_BEATS {
                    return Err("the map is full".into());
                }
                beats.push(fin(at, "at")?.max(0.0));
            }
            TempoOp::RemoveBeat { index } => {
                if index >= beats.len() {
                    return Err(format!("there is no beat {index}"));
                }
                beats.remove(index);
            }
            TempoOp::Shift { seconds } => {
                let s = fin(seconds, "seconds")?;
                for b in &mut beats {
                    *b += s;
                }
            }
            TempoOp::Double => {
                let mids: Vec<f64> = beats.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
                beats.extend(mids);
            }
            TempoOp::Halve => beats = beats.into_iter().step_by(2).collect(),
        }
        *self = TempoMap::from_beats(beats);
        Ok(())
    }
}

/// The onset strength of `x`, one value per hop, and how many values per second.
pub fn onset_envelope(x: &[f32], sample_rate: u32) -> (Vec<f32>, f64) {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    let stft = Stft::new(((f64::from(sr) * 0.046) as usize).next_power_of_two(), 4);
    let (n, hop) = (stft.n(), stft.hop());
    let bins = n / 2 + 1;
    let frames = x.len() / hop + 1;
    let (mut re, mut im) = (Vec::new(), Vec::new());
    let mut last = vec![0.0f32; bins];
    let mut env = Vec::with_capacity(frames);
    for t in 0..frames {
        stft.frame_at(&x, (t * hop) as i64, &mut re, &mut im);
        let mut flux = 0.0f32;
        for ((l, r), m) in last.iter_mut().zip(&re).zip(&im) {
            let mag = (1.0 + 1000.0 * (r * r + m * m).sqrt()).ln();
            flux += (mag - *l).max(0.0);
            *l = mag;
        }
        env.push(if t == 0 { 0.0 } else { flux });
    }
    (env, f64::from(sr) / hop as f64)
}

/// The overall tempo of an onset envelope sampled at `fps`, in beats per minute (0 when there
/// is too little to tell).
pub fn estimate_bpm(env: &[f32], fps: f64) -> f64 {
    if env.len() < 8 || !(fps.is_finite() && fps > 0.0) {
        return 0.0;
    }
    let mean = env.iter().map(|v| f64::from(*v)).sum::<f64>() / env.len() as f64;
    let e: Vec<f64> = env.iter().map(|v| f64::from(*v) - mean).collect();
    let lo = ((60.0 / BPM_RANGE.1) * fps).floor().max(1.0) as usize;
    let hi = (((60.0 / BPM_RANGE.0) * fps).ceil() as usize).min(e.len() - 1);
    let ac = |lag: usize| -> f64 { e.iter().zip(e.iter().skip(lag)).map(|(a, b)| a * b).sum::<f64>() / (e.len() - lag) as f64 };
    let mut best = (0.0f64, f64::MIN);
    let mut scores = Vec::with_capacity(hi.saturating_sub(lo) + 1);
    for lag in lo..=hi {
        let bpm = 60.0 * fps / lag as f64;
        // weight towards a moderate tempo (a log-Gaussian an octave wide around 120)
        let w = (-0.5 * (bpm / 120.0).log2().powi(2)).exp();
        let s = ac(lag) * w;
        scores.push(s);
        if s > best.1 {
            best = (lag as f64, s);
        }
    }
    if scores.is_empty() {
        return 0.0;
    }
    // parabolic refinement around the peak
    let k = (best.0 as usize).saturating_sub(lo);
    let (a, b, c) = (k.checked_sub(1).and_then(|i| scores.get(i)), scores.get(k), scores.get(k + 1));
    let lag = match (a, b, c) {
        (Some(a), Some(b), Some(c)) if (a - 2.0 * b + c).abs() > 1e-12 => best.0 + 0.5 * (a - c) / (a - 2.0 * b + c),
        _ => best.0,
    };
    if lag > 0.0 { 60.0 * fps / lag } else { 0.0 }
}

/// Beats following `env` at about `bpm`: dynamic programming over onset strength and spacing.
pub fn track_beats(env: &[f32], fps: f64, bpm: f64) -> Vec<f64> {
    if env.is_empty() || !(bpm > 0.0 && fps > 0.0 && bpm.is_finite() && fps.is_finite()) {
        return Vec::new();
    }
    let period = 60.0 * fps / bpm;
    let sd = {
        let m = env.iter().map(|v| f64::from(*v)).sum::<f64>() / env.len() as f64;
        (env.iter().map(|v| (f64::from(*v) - m).powi(2)).sum::<f64>() / env.len() as f64).sqrt().max(1e-9)
    };
    let local: Vec<f64> = env.iter().map(|v| f64::from(*v) / sd).collect();
    let tight = 100.0;
    let mut score = vec![0.0f64; local.len()];
    let mut back: Vec<Option<usize>> = vec![None; local.len()];
    let (near, far) = ((period / 2.0).round().max(1.0) as usize, (period * 2.0).round().max(2.0) as usize);
    for t in 0..local.len() {
        let mut best: Option<(usize, f64)> = None;
        for tau in t.saturating_sub(far)..t.saturating_sub(near).max(t.saturating_sub(far)) {
            let gap = (t - tau) as f64;
            let s = score.get(tau).copied().unwrap_or(0.0) - tight * (gap / period).ln().powi(2);
            if best.is_none_or(|(_, b)| s > b) {
                best = Some((tau, s));
            }
        }
        let here = local.get(t).copied().unwrap_or(0.0);
        if let (Some(slot), Some(bk)) = (score.get_mut(t), back.get_mut(t)) {
            match best {
                Some((tau, s)) if s > 0.0 => {
                    *slot = here + s;
                    *bk = Some(tau);
                }
                _ => *slot = here,
            }
        }
    }
    // end on the best score in the last two periods (the earliest of equals: a frame that only
    // carries an earlier beat's score forward is never better than that beat), then follow the
    // links back
    let tail = local.len().saturating_sub((period * 2.0).round() as usize + 1);
    let mut at: Option<usize> = None;
    for t in tail..local.len() {
        if at.is_none_or(|b| score.get(t).unwrap_or(&0.0) > score.get(b).unwrap_or(&0.0)) {
            at = Some(t);
        }
    }
    let mut beats = Vec::new();
    while let Some(t) = at {
        beats.push(t as f64 / fps);
        if beats.len() >= MAX_BEATS {
            break;
        }
        at = back.get(t).copied().flatten();
    }
    beats.reverse();
    beats
}

/// The tempo map of a recording.
pub fn detect(x: &[f32], sample_rate: u32) -> TempoMap {
    let (env, fps) = onset_envelope(x, sample_rate);
    let bpm = estimate_bpm(&env, fps);
    TempoMap::from_beats(track_beats(&env, fps, bpm))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Short noise bursts at `times` seconds.
    fn clicks(times: &[f64], secs: f64, sr: u32) -> Vec<f32> {
        let mut x = vec![0.0f32; (secs * f64::from(sr)) as usize];
        let burst = crate::test_util::noise((f64::from(sr) * 0.01) as usize, 0.8, 7);
        for t in times {
            let at = (t * f64::from(sr)) as usize;
            for (k, s) in burst.iter().enumerate() {
                if let Some(v) = x.get_mut(at + k) {
                    *v += s * (-(k as f32) / 60.0).exp();
                }
            }
        }
        x
    }

    #[test]
    fn a_steady_click_track_gives_its_tempo_and_beats() {
        let sr = 22_050;
        let times: Vec<f64> = (0..30).map(|k| 0.25 + f64::from(k) * 0.6).collect();
        let map = detect(&clicks(&times, 18.5, sr), sr);
        assert!((map.bpm - 100.0).abs() < 2.0, "{}", map.bpm);
        assert!(map.beats.len() >= 25, "{}", map.beats.len());
        // every found beat sits on a click
        for b in &map.beats {
            assert!(times.iter().any(|t| (t - b).abs() < 0.04), "{b}");
        }
    }

    #[test]
    fn a_drifting_performance_keeps_its_drift() {
        let sr = 22_050;
        // slowing from about 120 to about 90 BPM
        let mut times = vec![0.3];
        for k in 0..30 {
            let gap = 0.5 + 0.17 * f64::from(k) / 29.0;
            times.push(times[times.len() - 1] + gap);
        }
        let map = detect(&clicks(&times, times[times.len() - 1] + 0.5, sr), sr);
        assert!(map.bpm_at(2.0) > map.bpm_at(15.0) + 10.0, "{} {}", map.bpm_at(2.0), map.bpm_at(15.0));
    }

    #[test]
    fn corrections_edit_the_map_and_refuse_nonsense() {
        let mut m = TempoMap::from_beats(vec![0.0, 0.5, 1.0, 1.5, 2.0]);
        assert!((m.bpm - 120.0).abs() < 1e-9);
        m.apply(&TempoOp::Double).unwrap();
        assert!((m.bpm - 240.0).abs() < 1e-9 && m.beats.len() == 9);
        m.apply(&TempoOp::Halve).unwrap();
        assert_eq!(m.beats.len(), 5);
        m.apply(&TempoOp::MoveBeat { index: 1, to: 9.0 }).unwrap();
        assert!(m.beats[1] < m.beats[2], "a moved beat stays between its neighbours");
        m.apply(&TempoOp::AddBeat { at: 3.0 }).unwrap();
        m.apply(&TempoOp::RemoveBeat { index: 0 }).unwrap();
        m.apply(&TempoOp::Shift { seconds: 1.0 }).unwrap();
        assert_eq!(m.beats.last().copied(), Some(4.0));
        let before = m.clone();
        assert!(m.apply(&TempoOp::RemoveBeat { index: 99 }).is_err());
        assert!(m.apply(&TempoOp::Shift { seconds: f64::NAN }).is_err());
        assert_eq!(m, before);
        let op: TempoOp = serde_json::from_str(r#"{"op":"move_beat","index":2,"to":1.25}"#).unwrap();
        assert_eq!(op, TempoOp::MoveBeat { index: 2, to: 1.25 });
    }

    #[test]
    fn silence_and_hostile_input_give_an_empty_map() {
        assert!(detect(&[], 48_000).beats.is_empty());
        assert!(detect(&vec![f32::NAN; 48_000], 48_000).bpm.is_finite());
        assert_eq!(estimate_bpm(&[1.0; 4], 100.0), 0.0);
        assert!(track_beats(&[1.0; 10], f64::NAN, 120.0).is_empty());
    }
}
