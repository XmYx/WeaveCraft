//! Loudness readings to the broadcast and streaming standards, over craft-audio-dsp's
//! BS.1770-4 / EBU R128 meter (this module adds the targets and the verdicts, not a meter).

use craft_audio_dsp::loudness::{LoudnessMeter, normalize_gain_db_peak_limited};

/// A delivery standard: where the programme's integrated loudness and true peak must land.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Target {
    pub id: &'static str,
    /// The English name (the app translates it).
    pub label: &'static str,
    /// The integrated loudness to hit, LUFS.
    pub lufs: f64,
    /// How far from it still passes, LU.
    pub tolerance: f64,
    /// The true peak that must not be exceeded, dBTP.
    pub max_true_peak: f64,
}

/// The standards offered: EBU R128 broadcast, ATSC A/85, music streaming and podcasts.
pub const TARGETS: [Target; 4] = [
    Target { id: "ebu-r128", label: "EBU R128 broadcast", lufs: -23.0, tolerance: 0.5, max_true_peak: -1.0 },
    Target { id: "atsc-a85", label: "ATSC A/85 broadcast", lufs: -24.0, tolerance: 2.0, max_true_peak: -2.0 },
    Target { id: "streaming", label: "Music streaming", lufs: -14.0, tolerance: 1.0, max_true_peak: -1.0 },
    Target { id: "podcast", label: "Podcast", lufs: -16.0, tolerance: 1.0, max_true_peak: -1.0 },
];

/// The target named `id`.
pub fn target(id: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.id == id)
}

/// What the meter reads. A silent or too-short programme reads `NEG_INFINITY` where a loudness
/// has no value yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// The last 400 ms, LUFS.
    pub momentary: f64,
    /// The last 3 s, LUFS.
    pub short_term: f64,
    /// The gated programme loudness, LUFS.
    pub integrated: f64,
    /// The loudness range, LU.
    pub range: f64,
    pub true_peak: f64,
    pub sample_peak: f64,
}

impl Reading {
    /// A reading of nothing yet.
    pub const SILENT: Reading = Reading {
        momentary: f64::NEG_INFINITY,
        short_term: f64::NEG_INFINITY,
        integrated: f64::NEG_INFINITY,
        range: 0.0,
        true_peak: f64::NEG_INFINITY,
        sample_peak: f64::NEG_INFINITY,
    };
}

/// A streaming meter for one mono signal.
#[derive(Clone, Debug)]
pub struct Meter {
    inner: LoudnessMeter,
}

impl Meter {
    pub fn new(sample_rate: f64) -> Meter {
        Meter { inner: LoudnessMeter::new(sample_rate, 1) }
    }

    /// Feeds the next samples.
    pub fn push(&mut self, samples: &[f32]) {
        let clean: Vec<f32> = samples.iter().map(|s| super::clean(*s)).collect();
        self.inner.process(&[&clean]);
    }

    /// Starts a new programme (the readings begin again).
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// The readings so far.
    pub fn reading(&self) -> Reading {
        let m = &self.inner;
        Reading {
            momentary: m.momentary(),
            short_term: m.short_term(),
            integrated: m.integrated(),
            range: m.loudness_range(),
            true_peak: m.true_peak_dbtp(),
            sample_peak: 20.0 * m.sample_peak().log10(),
        }
    }
}

/// The readings of a whole clip (a selection, say).
pub fn measure(samples: &[f32], sample_rate: f64) -> Reading {
    if samples.is_empty() {
        return Reading::SILENT;
    }
    let mut m = Meter::new(sample_rate);
    m.push(samples);
    m.inner.end_program();
    // a clip is a file: its range counts the silence after it, as EBU Tech 3342 asks
    Reading { range: m.inner.file_loudness_range(), ..m.reading() }
}

/// How a reading stands against a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    /// The integrated loudness is within the tolerance (false while there is none).
    pub loudness_ok: bool,
    pub peak_ok: bool,
    /// How far the integrated loudness is from the target, LU (positive: too loud); `None`
    /// while there is no integrated loudness.
    pub offset: Option<f64>,
}

/// Compares `r` with `t`.
pub fn verdict(r: &Reading, t: &Target) -> Verdict {
    let offset = r.integrated.is_finite().then_some(r.integrated - t.lufs);
    Verdict { loudness_ok: offset.is_some_and(|o| o.abs() <= t.tolerance), peak_ok: r.true_peak.is_finite() && r.true_peak <= t.max_true_peak, offset }
}

/// The gain, dB, that brings `r` to `t`, held back so the true peak stays under the target's
/// limit (a linear gain cannot lower peaks, so the loudness may then fall short).
pub fn gain_to(r: &Reading, t: &Target) -> f64 {
    normalize_gain_db_peak_limited(r.integrated, t.lufs, r.true_peak, t.max_true_peak)
}

/// A level for display: `-23.4`, or `-∞` while there is none.
pub fn text(v: f64) -> String {
    if v.is_finite() { format!("{v:.1}") } else { "-\u{221e}".to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, seconds: f64) -> Vec<f32> {
        (0..(48_000.0 * seconds) as usize).map(|k| amp * (std::f32::consts::TAU * 1000.0 * k as f32 / 48_000.0).sin()).collect()
    }

    #[test]
    fn a_full_scale_1k_sine_reads_minus_3_lufs() {
        // BS.1770: a 0 dBFS 997 Hz sine on one channel measures -3.01 LUFS
        let r = measure(&tone(1.0, 10.0), 48_000.0);
        assert!((r.integrated + 3.0).abs() < 0.2, "{}", r.integrated);
        assert!(r.true_peak > -0.5 && r.true_peak < 0.5, "{}", r.true_peak);
        assert!((r.sample_peak).abs() < 0.1);
    }

    #[test]
    fn halving_the_level_lowers_the_reading_six_decibels() {
        let (a, b) = (measure(&tone(0.5, 8.0), 48_000.0), measure(&tone(0.25, 8.0), 48_000.0));
        assert!((a.integrated - b.integrated - 6.02).abs() < 0.1);
    }

    #[test]
    fn silence_and_nothing_read_as_no_loudness_and_hostile_samples_are_tamed() {
        assert_eq!(measure(&[], 48_000.0), Reading::SILENT);
        let r = measure(&vec![0.0; 48_000], 48_000.0);
        assert!(!r.integrated.is_finite());
        let mut bad = tone(0.3, 4.0);
        bad[100] = f32::NAN;
        bad[200] = f32::INFINITY;
        assert!(measure(&bad, 48_000.0).integrated.is_finite());
    }

    #[test]
    fn the_verdict_checks_loudness_and_peak_against_the_target() {
        let ebu = target("ebu-r128").unwrap();
        let on = Reading { integrated: -23.2, true_peak: -3.0, ..Reading::SILENT };
        let v = verdict(&on, ebu);
        assert!(v.loudness_ok && v.peak_ok);
        assert!((v.offset.unwrap() + 0.2).abs() < 1e-9);
        let hot = Reading { integrated: -16.0, true_peak: 0.5, ..Reading::SILENT };
        let v = verdict(&hot, ebu);
        assert!(!v.loudness_ok && !v.peak_ok);
        assert_eq!(verdict(&Reading::SILENT, ebu).offset, None);
        assert!(!verdict(&Reading::SILENT, ebu).loudness_ok);
    }

    #[test]
    fn the_gain_to_a_target_is_limited_by_the_peak() {
        let stream = target("streaming").unwrap();
        let quiet = Reading { integrated: -24.0, true_peak: -12.0, ..Reading::SILENT };
        assert!((gain_to(&quiet, stream) - 10.0).abs() < 1e-9);
        let peaky = Reading { integrated: -24.0, true_peak: -3.0, ..Reading::SILENT };
        assert!((gain_to(&peaky, stream) - 2.0).abs() < 1e-9, "the peak stops it at -1 dBTP");
        assert_eq!(gain_to(&Reading::SILENT, stream), 0.0);
    }

    #[test]
    fn a_streaming_meter_agrees_with_a_whole_clip_and_resets() {
        let x = tone(0.5, 6.0);
        let mut m = Meter::new(48_000.0);
        for c in x.chunks(777) {
            m.push(c);
        }
        let whole = measure(&x, 48_000.0);
        assert!((m.reading().integrated - whole.integrated).abs() < 0.05);
        m.reset();
        assert!(!m.reading().integrated.is_finite());
        assert_eq!(text(f64::NEG_INFINITY), "-\u{221e}");
        assert_eq!(text(-23.04), "-23.0");
        assert!(target("nope").is_none());
    }
}
