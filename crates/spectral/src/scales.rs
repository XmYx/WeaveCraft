//! Scales, tunings, key and chord detection, and the note macros that use them (correct pitch,
//! quantise time, level).
//!
//! A tuning is a list of pitches inside a period (12-tone equal temperament, just intonation, any
//! equal division, or a Scala `.scl` file, whose text format is public), anchored at a reference
//! frequency. A scale picks degrees of a tuning from a root. The key is found by correlating the
//! duration-weighted pitch-class profile with the Krumhansl–Kessler key profiles (1982); chords by
//! matching each span's pitch classes against triad and seventh templates.

use serde::{Deserialize, Serialize};

use crate::notes::{Edit, Notes, Op};

/// The most degrees one tuning holds.
pub const MAX_DEGREES: usize = 256;

/// Pitches inside one period, in cents above the period's start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tuning {
    pub name: String,
    /// Ascending, the first is 0.
    pub cents: Vec<f64>,
    /// The period, cents (1200 for an octave).
    pub period: f64,
    /// The frequency of MIDI note 69 (A4) in this tuning.
    pub reference: f64,
}

impl Tuning {
    /// `n` equal steps to the octave.
    pub fn equal(n: usize) -> Tuning {
        let n = n.clamp(1, MAX_DEGREES);
        Tuning { name: format!("{n}-tone equal"), cents: (0..n).map(|i| 1200.0 * i as f64 / n as f64).collect(), period: 1200.0, reference: 440.0 }
    }

    /// Five-limit just intonation on C.
    pub fn just() -> Tuning {
        let ratios = [1.0, 16.0 / 15.0, 9.0 / 8.0, 6.0 / 5.0, 5.0 / 4.0, 4.0 / 3.0, 45.0 / 32.0, 3.0 / 2.0, 8.0 / 5.0, 5.0 / 3.0, 9.0 / 5.0, 15.0 / 8.0];
        Tuning { name: "Just intonation".into(), cents: ratios.iter().map(|r: &f64| 1200.0 * r.log2()).collect(), period: 1200.0, reference: 440.0 }
    }

    /// Reads a Scala `.scl` file.
    pub fn from_scala(text: &str) -> Result<Tuning, String> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.starts_with('!'));
        let name = lines.next().unwrap_or_default().chars().take(weavecraft_core::limits::MAX_NAME).collect::<String>();
        let count: usize = lines.next().and_then(|l| l.split_whitespace().next()).and_then(|v| v.parse().ok()).ok_or("no note count")?;
        if count == 0 || count > MAX_DEGREES {
            return Err(format!("a tuning has 1 to {MAX_DEGREES} notes"));
        }
        let mut pitches = Vec::with_capacity(count);
        for l in lines.take(count) {
            let v = l.split_whitespace().next().ok_or("an empty pitch line")?;
            let cents = if v.contains('.') {
                v.parse::<f64>().map_err(|_| format!("not a pitch: {v}"))?
            } else {
                let (a, b) = v.split_once('/').unwrap_or((v, "1"));
                let (a, b): (f64, f64) = (a.parse().map_err(|_| format!("not a ratio: {v}"))?, b.parse().map_err(|_| format!("not a ratio: {v}"))?);
                if a <= 0.0 || b <= 0.0 {
                    return Err(format!("not a ratio: {v}"));
                }
                1200.0 * (a / b).log2()
            };
            if !cents.is_finite() || cents <= 0.0 || cents > 12_000.0 {
                return Err(format!("pitch out of range: {v}"));
            }
            pitches.push(cents);
        }
        if pitches.len() != count {
            return Err("fewer pitches than the count says".into());
        }
        // the last pitch is the period
        let period = pitches.pop().unwrap_or(1200.0);
        let mut cents = vec![0.0];
        cents.extend(pitches.into_iter().filter(|c| *c < period));
        cents.sort_by(f64::total_cmp);
        cents.dedup();
        Ok(Tuning { name, cents, period, reference: 440.0 })
    }
}

/// Which degrees of a 12-tone tuning a named scale uses.
pub const SCALES: &[(&str, &str, &[usize])] = &[
    ("chromatic", "Chromatic", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
    ("major", "Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("minor", "Natural minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("harmonic_minor", "Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("dorian", "Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("mixolydian", "Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("pentatonic_major", "Major pentatonic", &[0, 2, 4, 7, 9]),
    ("pentatonic_minor", "Minor pentatonic", &[0, 3, 5, 7, 10]),
    ("blues", "Blues", &[0, 3, 5, 6, 7, 10]),
];

/// A scale: degrees of a tuning from a root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub tuning: Tuning,
    /// Root as a MIDI pitch class (0 = C).
    pub root: u8,
    /// Indices into `tuning.cents`.
    pub degrees: Vec<usize>,
}

impl Scale {
    /// A named scale (see [`SCALES`]) in 12-tone equal temperament.
    pub fn named(id: &str, root: u8) -> Option<Scale> {
        let (_, _, d) = SCALES.iter().find(|s| s.0 == id)?;
        Some(Scale { tuning: Tuning::equal(12), root: root % 12, degrees: d.to_vec() })
    }

    /// Every degree of a tuning (for non-12 tunings and Scala files).
    pub fn all(tuning: Tuning, root: u8) -> Scale {
        let degrees = (0..tuning.cents.len()).collect();
        Scale { tuning, root: root % 12, degrees }
    }

    /// The scale pitch nearest `midi` (fractional MIDI note).
    pub fn snap(&self, midi: f64) -> f64 {
        if !midi.is_finite() || self.degrees.is_empty() {
            return midi;
        }
        // MIDI note 60 + root sits on degree 0; the reference retunes the whole frame
        let offset = 1200.0 * (self.tuning.reference / 440.0).log2();
        let base = (60.0 + f64::from(self.root)) * 100.0 + offset;
        let rel = midi * 100.0 - base;
        let period = self.tuning.period.max(1.0);
        let k = (rel / period).floor();
        let mut best = (f64::INFINITY, midi);
        for p in [k - 1.0, k, k + 1.0] {
            for d in &self.degrees {
                if let Some(c) = self.tuning.cents.get(*d) {
                    let cand = base + p * period + c;
                    let dist = (cand - midi * 100.0).abs();
                    if dist < best.0 {
                        best = (dist, cand / 100.0);
                    }
                }
            }
        }
        best.1
    }
}

/// The Krumhansl–Kessler major and minor key profiles (C first).
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

/// A detected key.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub root: u8,
    pub minor: bool,
    /// Correlation, -1..1.
    pub score: f64,
}

/// (pitch in semitones, weight) of every active note.
fn weighted(notes: &Notes) -> Vec<(f64, f64)> {
    let fps = notes.fps();
    notes.notes.iter().filter(|n| n.active).map(|n| (n.pitch + n.edit.pitch, n.frames() as f64 / fps)).collect()
}

/// The key that best fits (pitch, weight) pairs.
pub fn key_of(pitches: &[(f64, f64)]) -> Option<Key> {
    let mut pc = [0.0f64; 12];
    for (p, w) in pitches {
        if p.is_finite() && w.is_finite() && *w > 0.0 {
            pc[(p.round() as i64).rem_euclid(12) as usize] += w;
        }
    }
    if pc.iter().sum::<f64>() <= 0.0 {
        return None;
    }
    let mut best: Option<Key> = None;
    for root in 0..12u8 {
        for (minor, prof) in [(false, &MAJOR), (true, &MINOR)] {
            let rot: Vec<f64> = (0..12).map(|i| prof[(i + 12 - usize::from(root)) % 12]).collect();
            let score = pearson(&pc, &rot);
            if best.is_none_or(|b| score > b.score) {
                best = Some(Key { root, minor, score });
            }
        }
    }
    best
}

/// The key of a clip's notes.
pub fn detect_key(notes: &Notes) -> Option<Key> {
    key_of(&weighted(notes))
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len()) as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ab += (x - ma) * (y - mb);
        aa += (x - ma) * (x - ma);
        bb += (y - mb) * (y - mb);
    }
    ab / (aa * bb).sqrt().max(1e-12)
}

/// Chord qualities: (id, intervals from the root).
pub const CHORDS: &[(&str, &[u8])] = &[
    ("", &[0, 4, 7]),
    ("m", &[0, 3, 7]),
    ("dim", &[0, 3, 6]),
    ("aug", &[0, 4, 8]),
    ("sus4", &[0, 5, 7]),
    ("7", &[0, 4, 7, 10]),
    ("maj7", &[0, 4, 7, 11]),
    ("m7", &[0, 3, 7, 10]),
];

/// One chord on the chord track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chord {
    pub start: f64,
    pub end: f64,
    pub root: u8,
    pub quality: String,
}

impl Chord {
    /// "C", "F#m7"…
    pub fn name(&self) -> String {
        const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
        format!("{}{}", NAMES.get(usize::from(self.root % 12)).unwrap_or(&"C"), self.quality)
    }
}

/// Chords over spans of `span` seconds from (start, end, pitch) notes; spans with fewer than two
/// pitch classes, or a chord already playing, extend the previous chord.
pub fn chords(notes: &[(f64, f64, f64)], span: f64) -> Vec<Chord> {
    let span = if span.is_finite() { span.clamp(0.1, 16.0) } else { 2.0 };
    let end = notes.iter().map(|n| n.1).fold(0.0f64, f64::max).min(crate::MAX_SECONDS);
    let mut out: Vec<Chord> = Vec::new();
    let mut t = 0.0;
    while t < end {
        let mut pc = [0.0f64; 12];
        for (s, e, p) in notes {
            let overlap = e.min(t + span) - s.max(t);
            if overlap > 0.0 && p.is_finite() {
                pc[(p.round() as i64).rem_euclid(12) as usize] += overlap;
            }
        }
        let present = pc.iter().filter(|v| **v > 0.0).count();
        let mut best: Option<(f64, u8, &str)> = None;
        if present >= 2 {
            for root in 0..12u8 {
                for (q, iv) in CHORDS {
                    let inside: f64 = iv.iter().map(|i| pc[usize::from((root + i) % 12)]).sum();
                    let total: f64 = pc.iter().sum();
                    // fit: how much of the span's notes the chord explains, minus missing tones
                    let missing = iv.iter().filter(|i| pc[usize::from((root + *i) % 12)] == 0.0).count() as f64;
                    let score = inside / total.max(1e-9) - 0.15 * missing - 0.01 * iv.len() as f64 + if pc[usize::from(root)] > 0.0 { 0.05 } else { 0.0 };
                    if best.is_none_or(|b| score > b.0) {
                        best = Some((score, root, q));
                    }
                }
            }
        }
        match (best, out.last_mut()) {
            (Some((_, r, q)), Some(last)) if last.root == r && last.quality == q => last.end = t + span,
            (Some((_, r, q)), _) => out.push(Chord { start: t, end: t + span, root: r, quality: q.into() }),
            (None, Some(last)) => last.end = t + span,
            (None, None) => {}
        }
        t += span;
    }
    out
}

/// Correct-pitch macro: moves each active note's centre `centre` (0..1) of the way to the nearest
/// scale pitch and keeps `1 - drift` of its drift. Returns the ops (one undo step each).
pub fn correct_pitch(notes: &Notes, scale: &Scale, centre: f64, drift: f64) -> Vec<Op> {
    let (c, d) = (unit(centre), unit(drift));
    notes
        .notes
        .iter()
        .filter(|n| n.active)
        .map(|n| {
            let target = scale.snap(n.pitch);
            let edit = Edit { pitch: (target - n.pitch) * c, drift: 1.0 - d, ..n.edit };
            Op::SetEdit { id: n.id, edit }
        })
        .collect()
}

/// Quantise-time macro: moves each active note's start `amount` of the way to the nearest step of
/// a grid of `division` beats at `bpm`.
pub fn quantise_time(notes: &Notes, bpm: f64, division: f64, amount: f64) -> Vec<Op> {
    let step = 60.0 / bpm.clamp(20.0, 400.0) * if division.is_finite() { division.clamp(1.0 / 64.0, 16.0) } else { 0.25 };
    let fps = notes.fps();
    let a = unit(amount);
    notes
        .notes
        .iter()
        .filter(|n| n.active)
        .map(|n| {
            let start = n.start as f64 / fps + n.edit.shift;
            let grid = (start / step).round() * step;
            Op::SetEdit { id: n.id, edit: Edit { shift: n.edit.shift + (grid - start) * a, ..n.edit } }
        })
        .collect()
}

/// Quantise-time macro against a beat map: moves each active note's start `amount` of the way to
/// the nearest point of a grid that splits every beat into `per_beat` steps, so a performance
/// whose tempo drifts is tightened to its own beats. With fewer than two beats nothing moves.
pub fn quantise_to_beats(notes: &Notes, beats: &[f64], per_beat: u32, amount: f64) -> Vec<Op> {
    let per = per_beat.clamp(1, 16);
    let beats: Vec<f64> = beats.iter().copied().filter(|b| b.is_finite()).take(crate::tempo::MAX_BEATS).collect();
    if beats.len() < 2 {
        return Vec::new();
    }
    let mut grid: Vec<f64> = Vec::with_capacity(beats.len() * per as usize);
    for w in beats.windows(2) {
        let (a, b) = (w[0], w[1]);
        grid.extend((0..per).map(|k| a + (b - a) * f64::from(k) / f64::from(per)));
    }
    grid.extend(beats.last().copied());
    let fps = notes.fps();
    let a = unit(amount);
    notes
        .notes
        .iter()
        .filter(|n| n.active)
        .map(|n| {
            let start = n.start as f64 / fps + n.edit.shift;
            let at = grid.partition_point(|g| *g < start);
            let near = [at.checked_sub(1).and_then(|i| grid.get(i)), grid.get(at)]
                .into_iter()
                .flatten()
                .copied()
                .min_by(|x, y| (x - start).abs().total_cmp(&(y - start).abs()))
                .unwrap_or(start);
            Op::SetEdit { id: n.id, edit: Edit { shift: n.edit.shift + (near - start) * a, ..n.edit } }
        })
        .collect()
}

/// Levelling macro: moves each active note's level `amount` of the way to the mean level.
pub fn level(notes: &Notes, amount: f64) -> Vec<Op> {
    let act: Vec<_> = notes.notes.iter().filter(|n| n.active && n.level > -120.0).collect();
    if act.is_empty() {
        return Vec::new();
    }
    let mean = act.iter().map(|n| n.level).sum::<f64>() / act.len() as f64;
    let a = unit(amount);
    act.iter().map(|n| Op::SetEdit { id: n.id, edit: Edit { gain: (mean - n.level) * a, ..n.edit } }).collect()
}

fn unit(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn snapping_follows_the_scale_and_the_tuning() {
        let c = Scale::named("major", 0).unwrap();
        assert_eq!(c.snap(61.3), 62.0);
        assert_eq!(c.snap(60.4), 60.0);
        assert_eq!(c.snap(48.2), 48.0);
        let d = Scale::named("minor", 9).unwrap();
        assert_eq!(d.snap(68.4), 69.0);
        let q = Scale::all(Tuning::equal(24), 0);
        assert!((q.snap(60.26) - 60.5).abs() < 1e-9);
        let j = Scale::all(Tuning::just(), 0);
        assert!((j.snap(64.0) - (60.0 + 3.8631)).abs() < 1e-3);
    }

    #[test]
    fn scala_files_parse_and_bad_ones_fail() {
        let t = Tuning::from_scala("! test.scl\nPelog-ish\n 5\n!\n 120.0\n 270.\n 6/4\n 800.0\n 2/1\n").unwrap();
        assert_eq!(t.cents.len(), 5);
        assert!((t.period - 1200.0).abs() < 1e-9);
        assert!((t.cents[3] - 701.955).abs() < 1e-2);
        assert!(Tuning::from_scala("x\n 3\n 100.0\n").is_err());
        assert!(Tuning::from_scala("x\n 99999\n").is_err());
        assert!(Tuning::from_scala("x\n 1\n -5/4\n").is_err());
    }

    #[test]
    fn keys_and_chords_are_found() {
        let c_major = [(60.0, 2.0), (62.0, 1.0), (64.0, 1.5), (65.0, 1.0), (67.0, 2.0), (69.0, 1.0), (71.0, 0.5), (72.0, 1.0)];
        let k = key_of(&c_major).unwrap();
        assert_eq!((k.root, k.minor), (0, false));
        let a_minor = [(57.0, 3.0), (60.0, 1.5), (64.0, 2.0), (59.0, 1.0), (62.0, 1.0), (65.0, 1.0), (68.0, 0.7)];
        let k = key_of(&a_minor).unwrap();
        assert_eq!((k.root, k.minor), (9, true));
        let ch = chords(&[(0.0, 2.0, 60.0), (0.0, 2.0, 64.0), (0.0, 2.0, 67.0), (2.0, 4.0, 57.0), (2.0, 4.0, 60.0), (2.0, 4.0, 64.0)], 2.0);
        let names: Vec<String> = ch.iter().map(Chord::name).collect();
        assert_eq!(names, ["C", "Am"]);
        assert!(key_of(&[]).is_none());
    }

    #[test]
    fn macros_make_undoable_edits() {
        let x = tone(|_| 440.0 * 2f64.powf(0.3 / 12.0), 0.5, 0.5);
        let mut n = Notes::detect(&x, 48_000);
        let ops = correct_pitch(&n, &Scale::named("chromatic", 0).unwrap(), 1.0, 1.0);
        assert_eq!(ops.len(), 1);
        let undo = n.apply(&ops[0]).unwrap();
        let note = &n.notes[0];
        assert!((note.pitch + note.edit.pitch - 69.0).abs() < 0.05, "{}", note.pitch + note.edit.pitch);
        assert_eq!(note.edit.drift, 0.0);
        n.apply(&undo).unwrap();
        assert!(n.notes[0].edit.is_identity());
        let q = quantise_time(&n, 120.0, 1.0, 1.0);
        assert_eq!(q.len(), 1);
        assert!(level(&n, 1.0).len() == 1);
    }

    #[test]
    fn quantising_to_a_drifting_beat_map_lands_on_its_own_grid() {
        let x = tone(|_| 440.0, 0.5, 1.0);
        let n = Notes::detect(&x, 48_000);
        let start = n.notes[0].start as f64 / n.fps();
        // beats that do not sit on any fixed tempo, one 30 ms from the note
        let beats = [start - 0.73, start + 0.03, start + 0.61];
        let ops = quantise_to_beats(&n, &beats, 1, 1.0);
        let Op::SetEdit { edit, .. } = &ops[0] else { panic!("a timing edit") };
        assert!((edit.shift - 0.03).abs() < 1e-9, "{}", edit.shift);
        let half = quantise_to_beats(&n, &beats, 2, 0.5);
        let Op::SetEdit { edit, .. } = &half[0] else { panic!("a timing edit") };
        assert!((edit.shift - 0.015).abs() < 1e-9, "half the way to the nearer grid point");
        assert!(quantise_to_beats(&n, &[1.0], 4, 1.0).is_empty(), "one beat is no grid");
    }
}
