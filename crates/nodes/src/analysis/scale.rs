//! Frequency scales for the spectrogram's vertical axis.

/// How frequency maps to height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreqScale {
    Linear,
    #[default]
    Log,
    /// Equivalent rectangular bandwidth rate (Glasberg and Moore): the ear's own resolution.
    Erb,
    Mel,
    /// Semitones: a piano roll's axis.
    Midi,
}

impl FreqScale {
    pub const ALL: [FreqScale; 5] = [FreqScale::Linear, FreqScale::Log, FreqScale::Erb, FreqScale::Mel, FreqScale::Midi];

    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            FreqScale::Linear => "Linear",
            FreqScale::Log => "Logarithmic",
            FreqScale::Erb => "ERB",
            FreqScale::Mel => "Mel",
            FreqScale::Midi => "MIDI",
        }
    }

    /// The lowest frequency the scale shows: a log axis cannot reach zero.
    pub fn min_hz(self) -> f64 {
        match self {
            FreqScale::Linear | FreqScale::Erb | FreqScale::Mel => 0.0,
            FreqScale::Log => 20.0,
            FreqScale::Midi => 16.35,
        }
    }

    /// `hz` on the scale's axis (a monotone, increasing number).
    pub fn warp(self, hz: f64) -> f64 {
        let f = if hz.is_finite() { hz.max(0.0) } else { 0.0 };
        match self {
            FreqScale::Linear => f,
            FreqScale::Log => f.max(1.0).ln(),
            FreqScale::Erb => 21.4 * (1.0 + 0.00437 * f).log10(),
            FreqScale::Mel => 2595.0 * (1.0 + f / 700.0).log10(),
            FreqScale::Midi => 69.0 + 12.0 * (f.max(1.0) / 440.0).log2(),
        }
    }

    /// The inverse of [`FreqScale::warp`].
    pub fn unwarp(self, v: f64) -> f64 {
        let raw = if v.is_finite() { v } else { 0.0 };
        // held to what every scale can exponentiate without overflowing
        let v = raw.clamp(-1000.0, 1000.0);
        match self {
            FreqScale::Linear => raw.clamp(0.0, 1.0e6),
            FreqScale::Log => v.min(20.0).exp(),
            FreqScale::Erb => (10f64.powf(v / 21.4) - 1.0) / 0.00437,
            FreqScale::Mel => 700.0 * (10f64.powf(v / 2595.0) - 1.0),
            FreqScale::Midi => 440.0 * 2f64.powf((v - 69.0) / 12.0),
        }
    }

    /// The frequency at fraction `t` (0 at the bottom, 1 at the top) of `fmin..=fmax`.
    pub fn at(self, t: f64, fmin: f64, fmax: f64) -> f64 {
        let (a, b) = (self.warp(fmin), self.warp(fmax));
        self.unwarp(a + (b - a) * t.clamp(0.0, 1.0))
    }

    /// Where `hz` sits (0 at the bottom, 1 at the top) in `fmin..=fmax`.
    pub fn position(self, hz: f64, fmin: f64, fmax: f64) -> f64 {
        let (a, b) = (self.warp(fmin), self.warp(fmax));
        if b <= a { 0.0 } else { ((self.warp(hz) - a) / (b - a)).clamp(0.0, 1.0) }
    }

    /// Frequencies worth a label on the axis, low to high, inside `fmin..=fmax`.
    pub fn ticks(self, fmin: f64, fmax: f64) -> Vec<f64> {
        let mut out: Vec<f64> = match self {
            FreqScale::Linear => {
                let step = if fmax > 30_000.0 {
                    10_000.0
                } else if fmax > 8_000.0 {
                    4_000.0
                } else {
                    1_000.0
                };
                (0..=40).map(|k| f64::from(k) * step).collect()
            }
            _ => [50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0].to_vec(),
        };
        out.retain(|f| *f >= fmin && *f <= fmax);
        out
    }
}

/// Short text for a frequency: `440 Hz`, `2.5 kHz`.
pub fn hz_text(hz: f64) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.05 { format!("{} kHz", k.round() as i64) } else { format!("{k:.1} kHz") }
    } else {
        format!("{} Hz", hz.round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scale_is_monotone_and_inverts() {
        for s in FreqScale::ALL {
            let mut last = f64::NEG_INFINITY;
            for hz in [s.min_hz().max(20.0), 55.0, 110.0, 440.0, 1000.0, 4000.0, 12000.0, 22050.0] {
                let w = s.warp(hz);
                assert!(w > last, "{s:?} at {hz}");
                last = w;
                assert!((s.unwarp(w) - hz).abs() < hz * 1e-6 + 1e-6, "{s:?} at {hz}: {}", s.unwarp(w));
            }
        }
    }

    #[test]
    fn midi_puts_a440_on_69_and_octaves_twelve_apart() {
        assert!((FreqScale::Midi.warp(440.0) - 69.0).abs() < 1e-9);
        assert!((FreqScale::Midi.warp(880.0) - FreqScale::Midi.warp(440.0) - 12.0).abs() < 1e-9);
    }

    #[test]
    fn the_axis_runs_from_the_bottom_to_the_top() {
        for s in FreqScale::ALL {
            let (lo, hi) = (s.min_hz(), 24_000.0);
            assert!((s.at(0.0, lo, hi) - lo).abs() < 1e-3 * (lo + 1.0), "{s:?}");
            assert!((s.at(1.0, lo, hi) - hi).abs() < 1e-3 * hi, "{s:?}");
        }
        // a log axis gives each octave the same height; a linear one gives most to the top
        let (log, lin) = (FreqScale::Log, FreqScale::Linear);
        let oct = |s: FreqScale, a: f64| s.position(a * 2.0, 20.0, 20_480.0) - s.position(a, 20.0, 20_480.0);
        assert!((oct(log, 100.0) - oct(log, 1000.0)).abs() < 1e-9);
        assert!(oct(lin, 5000.0) > oct(lin, 100.0) * 10.0);
    }

    #[test]
    fn hostile_numbers_do_not_break_the_scales() {
        for s in FreqScale::ALL {
            for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0, 1e300] {
                assert!(s.warp(v).is_finite());
                assert!(s.unwarp(v).is_finite());
                assert!(s.at(v, 20.0, 20_000.0).is_finite());
                assert!((0.0..=1.0).contains(&s.position(v, 20.0, 20_000.0)));
            }
        }
    }

    #[test]
    fn ticks_stay_inside_the_range_and_text_reads_well() {
        for s in FreqScale::ALL {
            let t = s.ticks(s.min_hz(), 24_000.0);
            assert!(t.windows(2).all(|w| w[0] < w[1]));
            assert!(t.iter().all(|f| *f >= s.min_hz() && *f <= 24_000.0));
        }
        assert_eq!(hz_text(440.0), "440 Hz");
        assert_eq!(hz_text(2000.0), "2 kHz");
        assert_eq!(hz_text(2500.0), "2.5 kHz");
    }
}
