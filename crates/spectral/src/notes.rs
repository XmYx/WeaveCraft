//! Note objects: a monophonic clip cut into notes, each with its own pitch centre, slow pitch
//! drift, vibrato, formant, level, timing and sibilants, and the edits made to them.
//!
//! Detection follows the pYIN track ([`crate::pyin`]): a note is a run of voiced frames, split
//! where the pitch settles somewhere else or the level jumps (a new attack). Unvoiced, noisy runs
//! next to a note (s, sh, t) become that note's sibilants. The user corrects detection by hand
//! with [`Op`]s: split and join notes, reject a false note or bring it back, and say a note was
//! heard on an overtone (or below its fundamental) so its pitch reads right. Every op returns
//! its inverse, so the editor's undo is exact.
//!
//! The pitch curve of a note is read as `centre + drift(t) + vibrato(t)` in semitones: the centre
//! is the curve's median, the drift its slow movement (a 200 ms moving average) and the vibrato
//! what is left. Edits scale each part separately, which is what the renderer
//! ([`crate::render`]) plays.

use serde::{Deserialize, Serialize};

use crate::pyin::{self, Settings, Track};
use crate::{hz_to_midi, median};

/// The most notes one clip holds.
pub const MAX_NOTES: usize = 100_000;

/// What the user changed on one note. The default changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    /// Pitch move, semitones.
    pub pitch: f64,
    /// Drift kept: 1 as recorded, 0 flat, up to 2 exaggerated.
    pub drift: f64,
    /// Vibrato kept: 1 as recorded, 0 none, up to 3 deeper.
    pub vibrato: f64,
    /// Formant move, semitones (0 keeps the voice's character whatever the pitch does).
    pub formant: f64,
    /// Level change, dB.
    pub gain: f64,
    /// Time move, seconds.
    pub shift: f64,
    /// Length factor (1 unchanged).
    pub stretch: f64,
    /// Sibilant level change, dB.
    pub sibilants: f64,
}

impl Default for Edit {
    fn default() -> Self {
        Edit { pitch: 0.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain: 0.0, shift: 0.0, stretch: 1.0, sibilants: 0.0 }
    }
}

impl Edit {
    /// Every field held to its range; non-finite fields are the default.
    pub fn sanitized(self) -> Edit {
        let d = Edit::default();
        let f = |v: f64, lo: f64, hi: f64, dflt: f64| if v.is_finite() { v.clamp(lo, hi) } else { dflt };
        Edit {
            pitch: f(self.pitch, -48.0, 48.0, d.pitch),
            drift: f(self.drift, 0.0, 2.0, d.drift),
            vibrato: f(self.vibrato, 0.0, 3.0, d.vibrato),
            formant: f(self.formant, -24.0, 24.0, d.formant),
            gain: f(self.gain, -96.0, 24.0, d.gain),
            shift: f(self.shift, -60.0, 60.0, d.shift),
            stretch: f(self.stretch, 0.1, 10.0, d.stretch),
            sibilants: f(self.sibilants, -96.0, 24.0, d.sibilants),
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Edit::default()
    }

    /// Whether the edit moves the note in time.
    pub fn moves_time(&self) -> bool {
        self.shift != 0.0 || self.stretch != 1.0
    }
}

/// One note object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u32,
    /// First frame of the pitch track.
    pub start: usize,
    /// One past the last frame.
    pub end: usize,
    /// Pitch centre as detected, fractional MIDI note (after any overtone correction).
    pub pitch: f64,
    /// The span of the slow drift, semitones.
    pub drift: f64,
    /// Vibrato rate, Hz (0 for none).
    pub vibrato_rate: f64,
    /// Vibrato depth, semitones peak.
    pub vibrato_depth: f64,
    /// Level, dBFS RMS.
    pub level: f64,
    /// Unpitched frames that belong to the note (start, end).
    pub sibilants: Vec<(usize, usize)>,
    /// False for a note the user rejected: it plays as recorded and macros skip it.
    pub active: bool,
    /// The detected pitch was this partial of the real note: 1 as heard, 2 an octave too high,
    /// -2 an octave too low (the fundamental was heard as a subharmonic).
    pub partial: i32,
    pub edit: Edit,
}

impl Note {
    /// The note's length in frames.
    pub fn frames(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// The pitch correction the `partial` setting applies, semitones.
    pub fn partial_shift(&self) -> f64 {
        partial_shift(self.partial)
    }
}

fn partial_shift(p: i32) -> f64 {
    match p {
        p if p >= 2 => -12.0 * f64::from(p).log2(),
        p if p <= -2 => 12.0 * f64::from(-p).log2(),
        _ => 0.0,
    }
}

/// A hand correction to detection or an edit, as the editor, scripts and agents send it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Cut a note in two at a frame.
    Split { id: u32, at: usize },
    /// Join a note with the next one.
    Join { id: u32 },
    /// Reject (false) or restore (true) a note.
    SetActive { id: u32, active: bool },
    /// Say which partial the detected pitch was (see [`Note::partial`]).
    SetPartial { id: u32, partial: i32 },
    /// Make a note over frames the detector left out.
    Add { start: usize, end: usize },
    /// Remove a note (its frames play as recorded).
    Remove { id: u32 },
    /// Change a note's edit.
    SetEdit { id: u32, edit: Edit },
    /// Put back a whole note list (the inverse of `Split`, `Join`, `Add` and `Remove`).
    Restore { notes: Vec<Note>, next_id: u32 },
}

/// A clip's note objects over its pitch track.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Notes {
    pub track: Track,
    pub notes: Vec<Note>,
    pub next_id: u32,
}

/// The pitch, in semitones, of frame `t` (unvoiced frames read 0).
fn midi_at(track: &Track, t: usize) -> f64 {
    track.f0.get(t).map_or(0.0, |f| hz_to_midi(f64::from(*f)))
}

impl Notes {
    /// Detects the notes of `x`.
    pub fn detect(x: &[f32], sample_rate: u32) -> Notes {
        Notes::from_track(pyin::track(x, sample_rate, Settings::default()))
    }

    /// Cuts a pitch track into notes.
    pub fn from_track(track: Track) -> Notes {
        let mut n = Notes { track, notes: Vec::new(), next_id: 1 };
        let spans = segment(&n.track);
        for (s, e) in spans {
            n.push(s, e);
        }
        n.attach_sibilants();
        n
    }

    /// Frames per second of the track.
    pub fn fps(&self) -> f64 {
        f64::from(self.track.sample_rate.max(1)) / self.track.hop.max(1) as f64
    }

    fn push(&mut self, start: usize, end: usize) -> Option<u32> {
        if self.notes.len() >= MAX_NOTES || end <= start || end > self.track.len() {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut note = Note {
            id,
            start,
            end,
            pitch: 0.0,
            drift: 0.0,
            vibrato_rate: 0.0,
            vibrato_depth: 0.0,
            level: -200.0,
            sibilants: Vec::new(),
            active: true,
            partial: 1,
            edit: Edit::default(),
        };
        self.measure(&mut note);
        let at = self.notes.partition_point(|m| m.start < start);
        self.notes.insert(at, note);
        Some(id)
    }

    /// The note with `id`.
    pub fn get(&self, id: u32) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    fn index(&self, id: u32) -> Result<usize, String> {
        self.notes.iter().position(|n| n.id == id).ok_or_else(|| format!("no note {id}"))
    }

    /// The note playing at frame `t`.
    pub fn at_frame(&self, t: usize) -> Option<&Note> {
        self.notes.iter().find(|n| n.start <= t && t < n.end)
    }

    /// The raw pitch curve of a note in semitones, unvoiced frames filled from their neighbours.
    pub fn curve(&self, note: &Note) -> Vec<f64> {
        let mut c: Vec<f64> = (note.start..note.end).map(|t| midi_at(&self.track, t)).collect();
        fill_gaps(&mut c);
        let shift = note.partial_shift();
        c.iter_mut().for_each(|v| *v += shift);
        c
    }

    /// The note's curve split into (drift, vibrato) around its centre, semitones per frame.
    pub fn parts(&self, note: &Note) -> (Vec<f64>, Vec<f64>) {
        let c = self.curve(note);
        let w = ((0.2 * self.fps()) as usize).max(1);
        let drift_full = moving_average(&c, w);
        let drift: Vec<f64> = drift_full.iter().map(|d| d - note.pitch).collect();
        let vib: Vec<f64> = c.iter().zip(&drift_full).map(|(v, d)| v - d).collect();
        (drift, vib)
    }

    /// The pitch curve the note plays with its edit, semitones per frame.
    pub fn edited_curve(&self, note: &Note) -> Vec<f64> {
        let (drift, vib) = self.parts(note);
        let e = note.edit;
        drift.iter().zip(&vib).map(|(d, v)| note.pitch + e.pitch + d * e.drift + v * e.vibrato).collect()
    }

    fn measure(&self, note: &mut Note) {
        let mut c: Vec<f64> = (note.start..note.end).map(|t| midi_at(&self.track, t)).collect();
        fill_gaps(&mut c);
        let mut v: Vec<f32> = c.iter().filter(|m| **m > 0.0).map(|m| *m as f32).collect();
        note.pitch = f64::from(median(&mut v)) + note.partial_shift();
        let (drift, vib) = self.parts(note);
        let (lo, hi) = drift.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), d| (a.min(*d), b.max(*d)));
        note.drift = if hi >= lo { hi - lo } else { 0.0 };
        let crossings = vib.windows(2).filter(|p| p.first().copied().unwrap_or(0.0).signum() != p.get(1).copied().unwrap_or(0.0).signum()).count();
        let secs = note.frames() as f64 / self.fps();
        let rms = (vib.iter().map(|v| v * v).sum::<f64>() / vib.len().max(1) as f64).sqrt();
        // a vibrato is periodic and audible: 3..10 Hz and at least 10 cents
        let rate = if secs > 0.0 { crossings as f64 / 2.0 / secs } else { 0.0 };
        (note.vibrato_rate, note.vibrato_depth) =
            if (3.0..=10.0).contains(&rate) && rms * std::f64::consts::SQRT_2 > 0.1 { (rate, rms * std::f64::consts::SQRT_2) } else { (0.0, 0.0) };
        let lv: Vec<f32> = (note.start..note.end).filter_map(|t| self.track.rms.get(t).copied()).collect();
        note.level = crate::db(f64::from(crate::rms(&lv)));
    }

    fn attach_sibilants(&mut self) {
        let tr = &self.track;
        let peak = tr.rms.iter().fold(0.0f32, |m, v| m.max(*v));
        let near = (0.15 * self.fps()) as usize;
        let mut runs = Vec::new();
        let mut start = None;
        for t in 0..=tr.len() {
            let sib = t < tr.len()
                && tr.f0.get(t).is_some_and(|f| *f == 0.0)
                && tr.zcr.get(t).is_some_and(|z| *z > 0.2)
                && tr.rms.get(t).is_some_and(|r| *r > peak * 0.01);
            match (sib, start) {
                (true, None) => start = Some(t),
                (false, Some(s)) => {
                    runs.push((s, t));
                    start = None;
                }
                _ => {}
            }
        }
        for (s, e) in runs {
            if e - s < 3 {
                continue;
            }
            let after = self.notes.iter().position(|n| n.start >= e && n.start - e <= near);
            let before = self.notes.iter().rposition(|n| n.end <= s && s - n.end <= near);
            if let Some(i) = after.or(before)
                && let Some(n) = self.notes.get_mut(i)
            {
                n.sibilants.push((s, e));
            }
        }
    }

    /// Applies `op` and returns its inverse.
    pub fn apply(&mut self, op: &Op) -> Result<Op, String> {
        let snapshot = || Op::Restore { notes: self.notes.clone(), next_id: self.next_id };
        match op {
            Op::Split { id, at } => {
                let undo = snapshot();
                let i = self.index(*id)?;
                let n = self.notes.get(i).cloned().ok_or("no note")?;
                if *at <= n.start + 1 || *at + 1 >= n.end {
                    return Err("a split must leave both halves at least two frames long".into());
                }
                if let Some(m) = self.notes.get_mut(i) {
                    m.end = *at;
                }
                let mut first = self.notes.get(i).cloned().ok_or("no note")?;
                self.measure(&mut first);
                first.sibilants.retain(|s| s.0 < *at);
                let rest: Vec<(usize, usize)> = n.sibilants.iter().copied().filter(|s| s.0 >= *at).collect();
                let edit = n.edit;
                if let Some(m) = self.notes.get_mut(i) {
                    *m = first;
                }
                let new = self.push(*at, n.end).ok_or("too many notes")?;
                if let Some(k) = self.notes.iter_mut().find(|m| m.id == new) {
                    k.edit = edit;
                    k.sibilants = rest;
                    k.partial = n.partial;
                    k.active = n.active;
                }
                self.remeasure(new);
                Ok(undo)
            }
            Op::Join { id } => {
                let undo = snapshot();
                let i = self.index(*id)?;
                let next = self.notes.get(i + 1).cloned().ok_or("the last note has nothing to join")?;
                let Some(m) = self.notes.get_mut(i) else { return Err("no note".into()) };
                m.end = next.end.max(m.end);
                m.sibilants.extend(next.sibilants);
                self.notes.remove(i + 1);
                self.remeasure(*id);
                Ok(undo)
            }
            Op::SetActive { id, active } => {
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = Op::SetActive { id: *id, active: n.active };
                n.active = *active;
                Ok(undo)
            }
            Op::SetPartial { id, partial } => {
                if !(-8..=8).contains(partial) || *partial == 0 || *partial == -1 {
                    return Err("a partial is 1..8 or -2..-8".into());
                }
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = Op::SetPartial { id: *id, partial: n.partial };
                n.partial = *partial;
                self.remeasure(*id);
                Ok(undo)
            }
            Op::Add { start, end } => {
                if *end <= start + 1 || *end > self.track.len() {
                    return Err("a note needs at least two frames inside the clip".into());
                }
                if self.notes.iter().any(|n| n.start < *end && *start < n.end) {
                    return Err("the new note would overlap another".into());
                }
                let undo = snapshot();
                self.push(*start, *end).ok_or("too many notes")?;
                Ok(undo)
            }
            Op::Remove { id } => {
                let undo = snapshot();
                let i = self.index(*id)?;
                self.notes.remove(i);
                Ok(undo)
            }
            Op::SetEdit { id, edit } => {
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = Op::SetEdit { id: *id, edit: n.edit };
                n.edit = edit.sanitized();
                Ok(undo)
            }
            Op::Restore { notes, next_id } => {
                let undo = snapshot();
                let mut notes: Vec<Note> = notes.iter().take(MAX_NOTES).cloned().collect();
                let len = self.track.len();
                notes.retain(|n| n.start < n.end && n.end <= len);
                notes.iter_mut().for_each(|n| n.edit = n.edit.sanitized());
                notes.sort_by_key(|n| n.start);
                self.notes = notes;
                self.next_id = (*next_id).max(self.notes.iter().map(|n| n.id.saturating_add(1)).max().unwrap_or(1));
                Ok(undo)
            }
        }
    }

    fn remeasure(&mut self, id: u32) {
        if let Ok(i) = self.index(id)
            && let Some(mut n) = self.notes.get(i).cloned()
        {
            self.measure(&mut n);
            if let Some(m) = self.notes.get_mut(i) {
                *m = n;
            }
        }
    }
}

/// Note spans (start, end) in a pitch track.
fn segment(tr: &Track) -> Vec<(usize, usize)> {
    let fps = f64::from(tr.sample_rate.max(1)) / tr.hop.max(1) as f64;
    let min_len = ((0.06 * fps) as usize).max(3);
    let bridge = ((0.016 * fps) as usize).max(1);
    let settle = ((0.02 * fps) as usize).max(2);
    let voiced = |t: usize| tr.f0.get(t).is_some_and(|f| *f > 0.0);
    // voiced runs, short gaps bridged
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut t = 0;
    while t < tr.len() {
        if !voiced(t) {
            t += 1;
            continue;
        }
        let s = t;
        let mut e = t;
        while e < tr.len() {
            // a voiced frame, or a short unvoiced gap with voicing right after it
            if voiced(e) || ((e..(e + bridge + 1).min(tr.len())).any(voiced) && e + bridge <= tr.len()) {
                e += 1;
            } else {
                break;
            }
        }
        runs.push((s, e));
        t = e.max(s + 1);
    }
    // split runs where the pitch settles elsewhere or a new attack comes
    let mut out = Vec::new();
    for (s, e) in runs {
        let mut start = s;
        let mut hist: Vec<f32> = Vec::new();
        let mut away = 0usize;
        let mut t = s;
        while t < e {
            let m = midi_at(tr, t) as f32;
            if m > 0.0 {
                let mut h = hist.clone();
                let centre = median(&mut h);
                let jump = !hist.is_empty() && (m - centre).abs() > 0.8;
                away = if jump { away + 1 } else { 0 };
                let r = tr.rms.get(t).copied().unwrap_or(0.0);
                let floor = (t.saturating_sub(6)..t).filter_map(|k| tr.rms.get(k)).fold(f32::INFINITY, |a, b| a.min(*b));
                let attack = t > start + min_len && floor.is_finite() && r > floor * 2.5 && r > 1e-4;
                if (away >= settle && t + 1 - away > start + min_len) || attack {
                    let cut = if attack { t } else { t + 1 - away };
                    out.push((start, cut));
                    start = cut;
                    hist.clear();
                    away = 0;
                }
                hist.push(m);
                if hist.len() > 12 {
                    hist.remove(0);
                }
            }
            t += 1;
        }
        out.push((start, e));
    }
    // fold notes that are too short into a touching neighbour, drop isolated blips
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in out {
        if e - s >= min_len {
            merged.push((s, e));
        } else if let Some(last) = merged.last_mut()
            && last.1 == s
        {
            last.1 = e;
        }
    }
    merged
}

/// Fills zero entries from the nearest voiced neighbours (linear between, held at the ends).
fn fill_gaps(c: &mut [f64]) {
    let known: Vec<usize> = (0..c.len()).filter(|i| c.get(*i).is_some_and(|v| *v > 0.0)).collect();
    if known.is_empty() {
        return;
    }
    for i in 0..c.len() {
        if c.get(i).is_some_and(|v| *v > 0.0) {
            continue;
        }
        let after = known.partition_point(|k| *k < i);
        let v = match (after.checked_sub(1).and_then(|b| known.get(b)), known.get(after)) {
            (Some(&a), Some(&b)) => {
                let (va, vb) = (c.get(a).copied().unwrap_or(0.0), c.get(b).copied().unwrap_or(0.0));
                va + (vb - va) * (i - a) as f64 / (b - a).max(1) as f64
            }
            (Some(&a), None) => c.get(a).copied().unwrap_or(0.0),
            (None, Some(&b)) => c.get(b).copied().unwrap_or(0.0),
            (None, None) => 0.0,
        };
        if let Some(x) = c.get_mut(i) {
            *x = v;
        }
    }
}

/// A centred moving average of width `w` (edges average what exists).
pub(crate) fn moving_average(c: &[f64], w: usize) -> Vec<f64> {
    let half = w / 2;
    let mut prefix = vec![0.0f64; c.len() + 1];
    for (i, v) in c.iter().enumerate() {
        prefix[i + 1] = prefix[i] + v;
    }
    (0..c.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(c.len()));
            (prefix.get(b).copied().unwrap_or(0.0) - prefix.get(a).copied().unwrap_or(0.0)) / (b - a).max(1) as f64
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    /// Three notes, A3 C4 E4, with a short gap of silence before the last.
    fn melody() -> Vec<f32> {
        let mut x = tone(|_| 220.0, 0.4, 0.5);
        x.extend(tone(|_| 261.63, 0.4, 0.5));
        x.extend(vec![0.0; 4800]);
        x.extend(tone(|t| 329.63 * 2f64.powf(0.5 / 12.0 * (std::f64::consts::TAU * 5.5 * t).sin()), 0.6, 0.5));
        x
    }

    #[test]
    fn a_melody_becomes_three_notes_with_their_pitches_and_vibrato() {
        let n = Notes::detect(&melody(), 48_000);
        assert_eq!(n.notes.len(), 3, "{:?}", n.notes.iter().map(|n| (n.start, n.end, n.pitch)).collect::<Vec<_>>());
        for (note, want) in n.notes.iter().zip([57.0, 60.0, 64.0]) {
            assert!((note.pitch - want).abs() < 0.2, "{} vs {want}", note.pitch);
        }
        let last = &n.notes[2];
        assert!((last.vibrato_rate - 5.5).abs() < 1.5, "{}", last.vibrato_rate);
        assert!((last.vibrato_depth - 0.5).abs() < 0.25, "{}", last.vibrato_depth);
        assert_eq!(n.notes[0].vibrato_depth, 0.0);
    }

    #[test]
    fn split_join_reject_and_partials_round_trip_through_undo() {
        let mut n = Notes::detect(&melody(), 48_000);
        let before = n.clone();
        let first = n.notes[0].clone();
        let undo = n.apply(&Op::Split { id: first.id, at: first.start + first.frames() / 2 }).unwrap();
        assert_eq!(n.notes.len(), 4);
        n.apply(&undo).unwrap();
        assert_eq!(n, before);

        let undo = n.apply(&Op::Join { id: first.id }).unwrap();
        assert_eq!(n.notes.len(), 2);
        n.apply(&undo).unwrap();
        assert_eq!(n, before);

        let undo = n.apply(&Op::SetPartial { id: first.id, partial: 2 }).unwrap();
        assert!((n.notes[0].pitch - 45.0).abs() < 0.2);
        n.apply(&undo).unwrap();
        assert!((n.notes[0].pitch - 57.0).abs() < 0.2);

        n.apply(&Op::SetActive { id: first.id, active: false }).unwrap();
        assert!(!n.notes[0].active);
        assert!(n.apply(&Op::Split { id: 999, at: 3 }).is_err());
        assert!(n.apply(&Op::SetPartial { id: first.id, partial: 0 }).is_err());
    }

    #[test]
    fn removed_frames_can_be_added_back_as_a_note() {
        let mut n = Notes::detect(&melody(), 48_000);
        let last = n.notes[2].clone();
        n.apply(&Op::Remove { id: last.id }).unwrap();
        assert!(n.apply(&Op::Add { start: last.start - 5, end: last.end }).is_err() || n.notes.len() == 3);
        let mut n = Notes::detect(&melody(), 48_000);
        n.apply(&Op::Remove { id: last.id }).unwrap();
        n.apply(&Op::Add { start: last.start, end: last.end }).unwrap();
        assert!((n.notes[2].pitch - 64.0).abs() < 0.2);
    }

    #[test]
    fn edited_curves_flatten_vibrato_and_move_pitch() {
        let mut n = Notes::detect(&melody(), 48_000);
        let id = n.notes[2].id;
        n.apply(&Op::SetEdit { id, edit: Edit { pitch: 2.0, vibrato: 0.0, drift: 0.0, ..Edit::default() } }).unwrap();
        let c = n.edited_curve(&n.notes[2]);
        assert!(c.iter().all(|v| (v - 66.0).abs() < 0.25), "{:?}", &c[..5]);
        let hostile = Edit { pitch: f64::NAN, stretch: 1e9, ..Edit::default() }.sanitized();
        assert_eq!(hostile.pitch, 0.0);
        assert_eq!(hostile.stretch, 10.0);
    }

    #[test]
    fn sibilants_join_the_next_note() {
        let mut x = noise(9600, 0.3, 2);
        x.extend(tone(|_| 220.0, 0.4, 0.5));
        let n = Notes::detect(&x, 48_000);
        assert!(!n.notes.is_empty());
        assert!(!n.notes[0].sibilants.is_empty(), "{:?}", n.notes[0]);
    }

    #[test]
    fn ops_survive_a_json_round_trip() {
        let op = Op::SetEdit { id: 3, edit: Edit { pitch: 1.0, ..Edit::default() } };
        let s = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<Op>(&s).unwrap(), op);
        let partial: Op = serde_json::from_str(r#"{"op":"set_edit","id":1,"edit":{"gain":-3}}"#).unwrap();
        assert!(matches!(partial, Op::SetEdit { edit, .. } if edit.stretch == 1.0 && edit.gain == -3.0));
    }
}
