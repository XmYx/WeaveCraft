//! Polyphonic note objects: the notes inside chords, each one editable on its own.
//!
//! Each frame runs iterative multi-pitch estimation (after Klapuri 2006): the whitened spectrum's
//! most salient fundamental by weighted harmonic summation is taken, its harmonics are cancelled,
//! and the search repeats while what is left is still salient. Pitches that continue across
//! frames become notes. The user corrects detection by hand: a note that is really an overtone of
//! another is assigned to it (its energy then moves with that note), a false note is rejected,
//! and notes split and join as in the monophonic editor.
//!
//! Editing a note extracts its layer with a harmonic-comb mask over its frames (shared out with
//! the other notes by a Wiener rule), moves the layer's pitch with the phase vocoder, and adds it
//! back to what remains, so untouched notes and everything between them stay as recorded.

use serde::{Deserialize, Serialize};

use crate::notes::Edit;
use crate::render::{Frame, Vocoder};
use crate::separate::comb;
use crate::stft::{Spec, Stft};
use crate::{at, hz_to_midi, median, midi_to_hz};

/// The most voices found in one frame.
pub const MAX_VOICES: usize = 6;

/// One note inside a chord.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolyNote {
    pub id: u32,
    /// First frame (of [`Poly::hop`]).
    pub start: usize,
    pub end: usize,
    /// Pitch, fractional MIDI note.
    pub pitch: f64,
    /// Salience-weighted level, dB.
    pub level: f64,
    pub active: bool,
    /// The note this one is an overtone of (its energy moves with that note).
    pub owner: Option<u32>,
    pub edit: Edit,
    /// Level changes of the note's overtones, dB, the first entry for the fundamental; empty or
    /// zero leaves the timbre as recorded.
    #[serde(default)]
    pub overtones: Vec<f64>,
}

/// The most overtones a note's timbre edit reaches.
pub const MAX_OVERTONES: usize = 16;

/// Overtone gains held to the editor's range and count.
fn clean_overtones(g: &[f64]) -> Vec<f64> {
    g.iter().take(MAX_OVERTONES).map(|v| if v.is_finite() { v.clamp(-48.0, 12.0) } else { 0.0 }).collect()
}

/// A polyphonic hand correction or edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PolyOp {
    SetActive {
        id: u32,
        active: bool,
    },
    /// Make `id` an overtone of `owner` (or free it with `None`).
    Assign {
        id: u32,
        owner: Option<u32>,
    },
    Split {
        id: u32,
        at: usize,
    },
    Join {
        id: u32,
        with: u32,
    },
    SetEdit {
        id: u32,
        edit: Edit,
    },
    /// Sets the levels of a note's overtones (dB, fundamental first).
    SetOvertones {
        id: u32,
        gains: Vec<f64>,
    },
    Restore {
        notes: Vec<PolyNote>,
        next_id: u32,
    },
}

/// A clip's polyphonic notes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Poly {
    pub sample_rate: u32,
    pub hop: usize,
    pub frames: usize,
    pub notes: Vec<PolyNote>,
    pub next_id: u32,
}

/// Per-frame pitches (fractional MIDI) with salience.
fn multipitch(spec: &Spec, sr: u32) -> Vec<Vec<(f64, f32)>> {
    let bins = spec.bins;
    let mags = spec.mags();
    let lo = hz_to_midi(55.0);
    let hi = hz_to_midi(1800.0);
    let steps = ((hi - lo) * 5.0) as usize; // 20-cent grid
    let top = spec.bin(6000.0, sr).max(2);
    let mut out = Vec::with_capacity(spec.frames);
    let mut row = vec![0.0f32; bins];
    let mut env = vec![0.0f32; bins];
    for t in 0..spec.frames {
        // whiten: divide by a wide moving average so every register competes fairly
        for (k, r) in row.iter_mut().enumerate() {
            *r = at(&mags, t * bins + k);
        }
        let w = 24usize;
        for (k, e) in env.iter_mut().enumerate() {
            let (a, b) = (k.saturating_sub(w), (k + w + 1).min(bins));
            *e = row.get(a..b).map_or(0.0, |s| s.iter().sum::<f32>() / s.len().max(1) as f32);
        }
        let total: f32 = row.iter().take(top).sum();
        if total < 1e-6 {
            out.push(Vec::new());
            continue;
        }
        let floor = env.iter().take(top).sum::<f32>() / top as f32;
        for (r, e) in row.iter_mut().zip(&env) {
            *r = (*r - e.max(floor * 0.5)).max(0.0);
        }
        let mut found: Vec<(f64, f32)> = Vec::new();
        let mut first = 0.0f32;
        for _ in 0..MAX_VOICES {
            let mut best = (0.0f64, 0.0f32);
            for s in 0..=steps {
                let m = lo + s as f64 / 5.0;
                let f0 = midi_to_hz(m);
                let mut sal = 0.0f32;
                for h in 1..=12 {
                    let k = spec.bin(f0 * h as f64, sr);
                    if k >= top {
                        break;
                    }
                    let v = at(&row, k).max(at(&row, k.saturating_sub(1))).max(at(&row, k + 1));
                    // Klapuri's weights favour low harmonics of low notes
                    sal += v * ((f0 + 20.0) / (h as f64 * f0 + 320.0)) as f32;
                }
                if sal > best.1 {
                    best = (m, sal);
                }
            }
            if best.1 <= 0.0 || (first > 0.0 && best.1 < first * 0.3) {
                break;
            }
            if first == 0.0 {
                first = best.1;
            }
            found.push(best);
            // cancel its harmonics
            let f0 = midi_to_hz(best.0);
            for h in 1..=12 {
                let k = spec.bin(f0 * h as f64, sr);
                for q in k.saturating_sub(2)..=(k + 2).min(bins.saturating_sub(1)) {
                    if let Some(r) = row.get_mut(q) {
                        *r = 0.0;
                    }
                }
            }
        }
        out.push(found);
    }
    out
}

/// Scales the bins around each harmonic of `n` in its layer `spec` by the note's overtone gains,
/// over the note's frames (with the same short ramps as its mask).
fn timbre(spec: &mut Spec, sr: u32, n: &PolyNote, frames: usize) {
    if n.overtones.iter().all(|g| *g == 0.0) {
        return;
    }
    let f0 = midi_to_hz(n.pitch);
    let bins = spec.bins;
    for (h, g) in n.overtones.iter().enumerate().take(MAX_OVERTONES) {
        if *g == 0.0 {
            continue;
        }
        let k = spec.bin(f0 * (h + 1) as f64, sr);
        if k == 0 || k + 1 >= bins {
            continue;
        }
        let lin = crate::gain(*g) as f32;
        for t in n.start.saturating_sub(3)..(n.end + 3).min(frames) {
            for q in k.saturating_sub(2)..=(k + 2) {
                if let Some(i) = spec.idx(t, q) {
                    if let Some(r) = spec.re.get_mut(i) {
                        *r *= lin;
                    }
                    if let Some(m) = spec.im.get_mut(i) {
                        *m *= lin;
                    }
                }
            }
        }
    }
}

impl Poly {
    /// Finds the notes of a polyphonic clip.
    pub fn detect(x: &[f32], sample_rate: u32) -> Poly {
        let sr = crate::rate(sample_rate);
        let x = crate::clip(x, sr);
        let stft = Self::stft(sr);
        let spec = stft.analyse(&x);
        let mp = multipitch(&spec, sr);
        let fps = f64::from(sr) / stft.hop() as f64;
        let min_len = ((0.08 * fps) as usize).max(3);
        // continue pitches across frames: (pitch history, start, last frame, saliences)
        struct Open {
            p: Vec<f32>,
            start: usize,
            last: usize,
            sal: Vec<f32>,
        }
        let mut open: Vec<Open> = Vec::new();
        let mut done: Vec<(usize, usize, f64, f64)> = Vec::new();
        for (t, cands) in mp.iter().enumerate() {
            let mut used = vec![false; cands.len()];
            for o in open.iter_mut() {
                let mut h = o.p.clone();
                let centre = f64::from(median(&mut h));
                if let Some((i, c)) = cands
                    .iter()
                    .enumerate()
                    .filter(|(i, c)| !used.get(*i).copied().unwrap_or(true) && (c.0 - centre).abs() < 0.5)
                    .min_by(|a, b| (a.1.0 - centre).abs().total_cmp(&(b.1.0 - centre).abs()))
                {
                    if let Some(u) = used.get_mut(i) {
                        *u = true;
                    }
                    o.p.push(c.0 as f32);
                    o.sal.push(c.1);
                    o.last = t;
                }
            }
            let (keep, closed): (Vec<Open>, Vec<Open>) = open.into_iter().partition(|o| t.saturating_sub(o.last) <= 2);
            for o in closed {
                if o.last + 1 - o.start >= min_len {
                    let mut p = o.p.clone();
                    let level = crate::db(f64::from(o.sal.iter().sum::<f32>() / o.sal.len().max(1) as f32));
                    done.push((o.start, o.last + 1, f64::from(median(&mut p)), level));
                }
            }
            open = keep;
            for (i, c) in cands.iter().enumerate() {
                if !used.get(i).copied().unwrap_or(true) {
                    open.push(Open { p: vec![c.0 as f32], start: t, last: t, sal: vec![c.1] });
                }
            }
        }
        for o in open {
            if o.last + 1 - o.start >= min_len {
                let mut p = o.p.clone();
                let level = crate::db(f64::from(o.sal.iter().sum::<f32>() / o.sal.len().max(1) as f32));
                done.push((o.start, o.last + 1, f64::from(median(&mut p)), level));
            }
        }
        done.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.total_cmp(&b.2)));
        let notes: Vec<PolyNote> = done
            .into_iter()
            .take(crate::notes::MAX_NOTES)
            .enumerate()
            .map(|(i, (s, e, p, l))| PolyNote {
                id: i as u32 + 1,
                start: s,
                end: e,
                pitch: p,
                level: l,
                active: true,
                owner: None,
                edit: Edit::default(),
                overtones: Vec::new(),
            })
            .collect();
        let next_id = notes.len() as u32 + 1;
        Poly { sample_rate: sr, hop: stft.hop(), frames: spec.frames, notes, next_id }
    }

    fn stft(sr: u32) -> Stft {
        // twice the monophonic window: chords need the finer frequency resolution
        let n = (f64::from(sr) * 0.085) as usize;
        Stft::new(n.next_power_of_two(), 4)
    }

    pub fn fps(&self) -> f64 {
        f64::from(self.sample_rate.max(1)) / self.hop.max(1) as f64
    }

    fn index(&self, id: u32) -> Result<usize, String> {
        self.notes.iter().position(|n| n.id == id).ok_or_else(|| format!("no note {id}"))
    }

    /// Applies `op` and returns its inverse.
    pub fn apply(&mut self, op: &PolyOp) -> Result<PolyOp, String> {
        let snapshot = PolyOp::Restore { notes: self.notes.clone(), next_id: self.next_id };
        match op {
            PolyOp::SetActive { id, active } => {
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = PolyOp::SetActive { id: *id, active: n.active };
                n.active = *active;
                Ok(undo)
            }
            PolyOp::Assign { id, owner } => {
                if let Some(o) = owner {
                    if o == id {
                        return Err("a note cannot be its own overtone".into());
                    }
                    let (a, b) = (self.notes.get(self.index(*id)?).cloned().ok_or("no note")?, self.notes.get(self.index(*o)?).cloned().ok_or("no note")?);
                    if a.pitch <= b.pitch {
                        return Err("an overtone sits above its fundamental".into());
                    }
                    if b.owner.is_some() {
                        return Err("the fundamental is itself assigned to another note".into());
                    }
                }
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = PolyOp::Assign { id: *id, owner: n.owner };
                n.owner = *owner;
                Ok(undo)
            }
            PolyOp::Split { id, at } => {
                let i = self.index(*id)?;
                let n = self.notes.get(i).cloned().ok_or("no note")?;
                if *at <= n.start || *at >= n.end {
                    return Err("the split point is outside the note".into());
                }
                let new = PolyNote { id: self.next_id, start: *at, ..n.clone() };
                self.next_id = self.next_id.saturating_add(1);
                if let Some(m) = self.notes.get_mut(i) {
                    m.end = *at;
                }
                self.notes.insert(i + 1, new);
                Ok(snapshot)
            }
            PolyOp::Join { id, with } => {
                let (i, j) = (self.index(*id)?, self.index(*with)?);
                if i == j {
                    return Err("a note cannot join itself".into());
                }
                let other = self.notes.get(j).cloned().ok_or("no note")?;
                if let Some(m) = self.notes.get_mut(i) {
                    m.start = m.start.min(other.start);
                    m.end = m.end.max(other.end);
                }
                self.notes.remove(j);
                Ok(snapshot)
            }
            PolyOp::SetEdit { id, edit } => {
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = PolyOp::SetEdit { id: *id, edit: n.edit };
                n.edit = edit.sanitized();
                Ok(undo)
            }
            PolyOp::SetOvertones { id, gains } => {
                let i = self.index(*id)?;
                let n = self.notes.get_mut(i).ok_or("no note")?;
                let undo = PolyOp::SetOvertones { id: *id, gains: n.overtones.clone() };
                n.overtones = clean_overtones(gains);
                Ok(undo)
            }
            PolyOp::Restore { notes, next_id } => {
                let mut notes: Vec<PolyNote> = notes.iter().take(crate::notes::MAX_NOTES).cloned().collect();
                notes.retain(|n| n.start < n.end && n.end <= self.frames);
                notes.iter_mut().for_each(|n| {
                    n.edit = n.edit.sanitized();
                    n.overtones = clean_overtones(&n.overtones);
                });
                self.notes = notes;
                self.next_id = *next_id;
                Ok(snapshot)
            }
        }
    }

    /// Plays the clip with the notes' pitch, level and overtone edits (time edits are for the
    /// monophonic editor).
    pub fn render(&self, x: &[f32]) -> Vec<f32> {
        let sr = self.sample_rate;
        let x = crate::clip(x, sr);
        let edited: Vec<&PolyNote> = self
            .notes
            .iter()
            .filter(|n| n.active && n.owner.is_none() && (n.edit.pitch != 0.0 || n.edit.gain != 0.0 || n.overtones.iter().any(|g| *g != 0.0)))
            .collect();
        if edited.is_empty() {
            return x;
        }
        let stft = Self::stft(sr);
        let spec = stft.analyse(&x);
        let (frames, bins) = (spec.frames, spec.bins);
        // every active note's comb weight (with its assigned overtones) over its frames
        let weight = |n: &PolyNote| -> Vec<f32> {
            let mut w = vec![0.0f32; frames * bins];
            let mut row = vec![0.0f32; bins];
            let members: Vec<&PolyNote> = std::iter::once(n).chain(self.notes.iter().filter(|m| m.owner == Some(n.id))).collect();
            for m in members {
                comb(&spec, sr, midi_to_hz(m.pitch), 30.0, 12_000.0, &mut row);
                let ramp = 3usize;
                for t in m.start.saturating_sub(ramp)..(m.end + ramp).min(frames) {
                    let edge = if t < m.start {
                        (ramp - (m.start - t)) as f32 / ramp as f32
                    } else if t >= m.end {
                        (ramp - (t + 1 - m.end)) as f32 / ramp as f32
                    } else {
                        1.0
                    };
                    for k in 0..bins {
                        let v = &mut w[t * bins + k];
                        *v = v.max(at(&row, k) * edge);
                    }
                }
            }
            w
        };
        let all: Vec<&PolyNote> = self.notes.iter().filter(|n| n.active && n.owner.is_none()).collect();
        let weights: Vec<Vec<f32>> = all.iter().map(|n| weight(n)).collect();
        let mut total = vec![0.0f32; frames * bins];
        for w in &weights {
            for (t, v) in total.iter_mut().zip(w) {
                *t += v * v;
            }
        }
        let mut rest = vec![1.0f32; frames * bins];
        let mut out = vec![0.0f32; x.len()];
        let v = Vocoder::new(sr);
        for (n, w) in all.iter().zip(&weights) {
            if !edited.iter().any(|e| e.id == n.id) {
                continue;
            }
            // Wiener share of each bin among the notes, times the bin's own weight
            let mask: Vec<f32> = w.iter().zip(&total).map(|(a, t)| if *t > 1e-9 { a * a / t * a.min(1.0) } else { 0.0 }).collect();
            for (r, m) in rest.iter_mut().zip(&mask) {
                *r -= m;
            }
            let mut part = spec.masked(&mask);
            timbre(&mut part, sr, n, frames);
            let layer = stft.synthesise(&part);
            let ratio = 2f64.powf(n.edit.pitch / 12.0);
            let g = crate::gain(n.edit.gain);
            let hop = self.hop as f64;
            let (s, e) = (n.start as f64 * hop, n.end as f64 * hop);
            let moved = v.render(&layer, layer.len(), |c| {
                let inside = c >= s - hop * 4.0 && c <= e + hop * 4.0;
                Frame { src: c, ratio: if inside { ratio } else { 1.0 }, formant: 1.0 / ratio.max(1e-3), gain: g, f0: midi_to_hz(n.pitch) }
            });
            for (o, m) in out.iter_mut().zip(&moved) {
                *o += m;
            }
        }
        let rest_sig = stft.synthesise(&spec.masked(&rest));
        for (o, r) in out.iter_mut().zip(&rest_sig) {
            *o = crate::clean(*o + r);
        }
        out
    }

    /// Per-note pitch track of the active notes, for the editor: (id, start s, end s, pitch).
    pub fn spans(&self) -> Vec<(u32, f64, f64, f64)> {
        let fps = self.fps();
        self.notes.iter().filter(|n| n.active).map(|n| (n.id, n.start as f64 / fps, n.end as f64 / fps, n.pitch + n.edit.pitch)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn chord(notes: &[f64], secs: f64) -> Vec<f32> {
        let parts: Vec<Vec<f32>> = notes.iter().map(|m| tone(|_| midi_to_hz(*m), secs, 0.3)).collect();
        (0..parts[0].len()).map(|i| parts.iter().map(|p| p[i]).sum()).collect()
    }

    fn pitches(p: &Poly) -> Vec<i64> {
        let mut v: Vec<i64> = p.notes.iter().filter(|n| n.active).map(|n| n.pitch.round() as i64).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    #[test]
    fn the_notes_of_a_chord_are_found() {
        let p = Poly::detect(&chord(&[57.0, 61.0, 64.0], 1.0), 48_000);
        assert_eq!(pitches(&p), [57, 61, 64], "{:?}", p.notes);
    }

    #[test]
    fn one_note_of_a_chord_moves_and_the_others_stay() {
        let x = chord(&[57.0, 64.0], 1.0);
        let mut p = Poly::detect(&x, 48_000);
        let id = p.notes.iter().find(|n| n.pitch.round() as i64 == 64).unwrap().id;
        let undo = p.apply(&PolyOp::SetEdit { id, edit: Edit { pitch: 1.0, ..Edit::default() } }).unwrap();
        let y = p.render(&x);
        assert_eq!(pitches(&Poly::detect(&y, 48_000)), [57, 65]);
        p.apply(&undo).unwrap();
        assert_eq!(p.render(&x), x);
    }

    #[test]
    fn overtone_assignment_and_checks() {
        let mut p = Poly::detect(&chord(&[48.0, 60.0], 0.6), 48_000);
        let low = p.notes.iter().find(|n| n.pitch.round() as i64 == 48).map(|n| n.id);
        let high = p.notes.iter().find(|n| n.pitch.round() as i64 == 60).map(|n| n.id);
        if let (Some(low), Some(high)) = (low, high) {
            assert!(p.apply(&PolyOp::Assign { id: low, owner: Some(high) }).is_err());
            let undo = p.apply(&PolyOp::Assign { id: high, owner: Some(low) }).unwrap();
            assert_eq!(p.notes.iter().find(|n| n.id == high).unwrap().owner, Some(low));
            p.apply(&undo).unwrap();
        }
        assert!(p.apply(&PolyOp::SetActive { id: 999, active: false }).is_err());
    }

    #[test]
    fn one_overtone_of_a_note_is_turned_down_and_its_fundamental_stays() {
        let sr = 48_000.0;
        let x: Vec<f32> = (0..48_000)
            .map(|k| {
                let ph = std::f64::consts::TAU * 220.0 * k as f64 / sr;
                (0.3 * ph.sin() + 0.2 * (2.0 * ph).sin() + 0.1 * (3.0 * ph).sin()) as f32
            })
            .collect();
        let mut p = Poly::detect(&x, 48_000);
        let id = p.notes.iter().find(|n| n.pitch.round() as i64 == 57).map(|n| n.id).expect("the note");
        p.apply(&PolyOp::SetOvertones { id, gains: vec![0.0, -30.0, f64::NAN] }).unwrap();
        assert_eq!(p.notes.iter().find(|n| n.id == id).map(|n| n.overtones.clone()), Some(vec![0.0, -30.0, 0.0]), "a bad value reads as no change");
        let y = p.render(&x);
        let level = |v: &[f32], hz: f64| {
            let (mut c, mut s) = (0.0f64, 0.0f64);
            for (k, a) in v.iter().enumerate().skip(12_000).take(24_000) {
                let ph = std::f64::consts::TAU * hz * k as f64 / sr;
                c += f64::from(*a) * ph.cos();
                s += f64::from(*a) * ph.sin();
            }
            2.0 * (c * c + s * s).sqrt() / 24_000.0
        };
        assert!(level(&y, 440.0) < 0.5 * level(&x, 440.0), "{} against {}", level(&y, 440.0), level(&x, 440.0));
        assert!(level(&y, 220.0) > 0.8 * level(&x, 220.0), "the fundamental stays");
    }
}
