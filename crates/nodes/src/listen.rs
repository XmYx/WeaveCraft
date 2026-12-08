//! Listening nodes: octave band levels, onsets (where a new sound starts) and a beat tracker
//! that finds the tempo and the beat of what it hears. Everything runs on the audio clock with
//! state sized when the node is made, so a block never allocates (event lists reuse theirs).
//!
//! The method is ours, from the open literature on onset detection and tempo induction: eight
//! octave band-pass filters; the onset function is the summed rise of their log energies per hop
//! (a filter-bank spectral flux) against an adaptive threshold; the tempo is the strongest
//! autocorrelation lag of that function, weighted towards moderate tempos; the beat phase is the
//! comb offset that lines up best with it.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::ops_value::events_out;
use crate::value::MAX_EVENTS;
use crate::{Cx, Event, Family, NodeDef, Place, Processor, Setup, Value, input, pv, set};

/// Octave bands, centred on 62.5 Hz to 8 kHz.
pub const BANDS: usize = 8;
const CENTRES: [f64; BANDS] = [62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];
/// Samples per onset-function value.
const HOP: usize = 256;
/// Onset-function values the beat tracker keeps (about 5.5 s at 48 kHz).
const HISTORY: usize = 1024;

/// Listed with the other analysis nodes (Analyse, Pitch Detect) in the Spectral family.
fn place() -> Place {
    Place { family: Family::Spectral, workspace: Workspace::Spectral, clock: Clock::Audio }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut bands =
        NodeDef::new("audio.bands", "Bands", place(), "The level of eight octave bands of a signal, from 62.5 Hz to 8 kHz.", make_bands).i("in", K::Audio);
    for n in ["63 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz"] {
        bands = bands.o(n, K::Control);
    }
    v.push(bands.plog("release", "Release (s)", 0.1, 0.005, 2.0).p("gain", "Gain", 1.0, 0.0, 16.0));
    v.push(
        NodeDef::new("audio.onset", "Onset", place(), "Fires when a new sound starts (a hit, a note, a syllable) and says how strongly.", make_onset)
            .i("in", K::Audio)
            .o("onset", K::Events)
            .o("strength", K::Control)
            .o("novelty", K::Control)
            .p("sensitivity", "Sensitivity", 0.5, 0.0, 1.0)
            .plog("gap", "Shortest gap (s)", 0.08, 0.01, 2.0),
    );
    v.push(
        NodeDef::new(
            "audio.beat",
            "Beat Tracker",
            place(),
            "Finds the tempo and the beat of what it hears: the tempo, where in the beat it is, and a trigger on each beat.",
            make_beat,
        )
        .i("in", K::Audio)
        .o("beat", K::Events)
        .o("bpm", K::Control)
        .o("phase", K::Control)
        .o("confidence", K::Control)
        .p("min", "Slowest (BPM)", 70.0, 40.0, 200.0)
        .p("max", "Fastest (BPM)", 180.0, 60.0, 300.0)
        .p("prefer", "Likely tempo (BPM)", 120.0, 40.0, 300.0),
    );
}

/// A state-variable band-pass (topology-preserving), one per octave.
#[derive(Clone, Copy, Default)]
struct BandPass {
    g: f64,
    k: f64,
    ic1: f64,
    ic2: f64,
}

impl BandPass {
    fn new(centre: f64, sr: f64) -> BandPass {
        let f = centre.min(sr * 0.45);
        // an octave wide: Q about 1.41
        BandPass { g: (std::f64::consts::PI * f / sr).tan(), k: 1.0 / std::f64::consts::SQRT_2, ic1: 0.0, ic2: 0.0 }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let (g, k) = (self.g, self.k);
        let v1 = (self.ic1 + g * (x - self.ic2)) / (1.0 + g * (g + k));
        let v2 = self.ic2 + g * v1;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        if !self.ic1.is_finite() || !self.ic2.is_finite() {
            self.ic1 = 0.0;
            self.ic2 = 0.0;
        }
        v1 * k
    }
}

/// The eight filters and the energy each gathered over the current hop.
struct Bank {
    filters: [BandPass; BANDS],
    energy: [f64; BANDS],
    filled: usize,
    rate: f64,
}

impl Bank {
    fn new(sr: f64) -> Bank {
        let sr = if sr.is_finite() && sr > 1000.0 { sr } else { 48_000.0 };
        Bank { filters: std::array::from_fn(|k| BandPass::new(CENTRES[k], sr)), energy: [0.0; BANDS], filled: 0, rate: sr }
    }

    /// Feeds one sample; returns the hop's mean energy per band when a hop is complete.
    fn push(&mut self, x: f32) -> Option<[f64; BANDS]> {
        let x = if x.is_finite() { f64::from(x) } else { 0.0 };
        for (f, e) in self.filters.iter_mut().zip(self.energy.iter_mut()) {
            let y = f.tick(x);
            *e += y * y;
        }
        self.filled += 1;
        if self.filled < HOP {
            return None;
        }
        self.filled = 0;
        let out = self.energy.map(|e| e / HOP as f64);
        self.energy = [0.0; BANDS];
        Some(out)
    }
}

// --- bands ---

struct Bands {
    bank: Bank,
    level: [f64; BANDS],
}

fn make_bands(s: &Setup) -> Box<dyn Processor> {
    Box::new(Bands { bank: Bank::new(s.sample_rate), level: [0.0; BANDS] })
}

impl Processor for Bands {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let release = pv(p, 0).clamp(0.005, 2.0);
        let fall = (-(HOP as f64) / self.bank.rate / release).exp();
        if let Some(a) = input(i, 0).audio() {
            for s in a {
                if let Some(e) = self.bank.push(*s) {
                    for (l, e) in self.level.iter_mut().zip(e) {
                        // RMS, scaled so a full-scale sine in the band reads about 1
                        let rms = (2.0 * e).sqrt();
                        *l = if rms > *l { rms } else { *l * fall + rms * (1.0 - fall) };
                    }
                }
            }
        }
        let gain = pv(p, 1);
        for (k, l) in self.level.iter().enumerate() {
            set(o, k, Value::Control((l * gain).clamp(0.0, 64.0)));
        }
    }
}

// --- onsets ---

/// The onset function: the summed rise of the bands' log energies from one hop to the next.
#[derive(Clone, Copy)]
struct Novelty {
    last: [f64; BANDS],
}

impl Novelty {
    fn next(&mut self, e: [f64; BANDS]) -> f64 {
        let mut flux = 0.0;
        for (l, e) in self.last.iter_mut().zip(e) {
            let v = (1.0 + 1000.0 * e).ln();
            flux += (v - *l).max(0.0);
            *l = v;
        }
        flux / BANDS as f64
    }
}

struct Onset {
    bank: Bank,
    novelty: Novelty,
    /// A slow average of the onset function and of its spread, for the adaptive threshold.
    mean: f64,
    dev: f64,
    /// Seconds since the last onset.
    since: f64,
    strength: f64,
    last: f64,
}

fn make_onset(s: &Setup) -> Box<dyn Processor> {
    Box::new(Onset { bank: Bank::new(s.sample_rate), novelty: Novelty { last: [0.0; BANDS] }, mean: 0.0, dev: 0.0, since: 1.0e9, strength: 0.0, last: 0.0 })
}

impl Processor for Onset {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sensitivity = pv(p, 0).clamp(0.0, 1.0);
        let gap = pv(p, 1).clamp(0.01, 2.0);
        // 1 standard deviation over the mean at full sensitivity, 4 at none
        let k = 4.0 - 3.0 * sensitivity;
        let hop_s = HOP as f64 / self.bank.rate;
        let mut list = events_out(o, 0);
        if let Some(a) = input(i, 0).audio() {
            for (n, s) in a.iter().enumerate() {
                let Some(e) = self.bank.push(*s) else { continue };
                let f = self.novelty.next(e);
                self.last = f;
                self.since += hop_s;
                let threshold = self.mean + k * self.dev + 0.02;
                if f > threshold && self.since >= gap {
                    self.since = 0.0;
                    self.strength = ((f - self.mean) / (self.dev * 4.0 + 0.05)).clamp(0.0, 1.0);
                    if let Some(l) = list.as_mut().filter(|l| l.len() < MAX_EVENTS) {
                        l.push(Event { at: cx.time + n as f64 / self.bank.rate, value: self.strength });
                    }
                }
                // about a second of memory
                let w = hop_s.min(1.0);
                self.mean += (f - self.mean) * w;
                self.dev += ((f - self.mean).abs() - self.dev) * w;
            }
        }
        set(o, 1, Value::Control(self.strength));
        set(o, 2, Value::Control(self.last));
    }
}

// --- beat tracking ---

struct Beat {
    bank: Bank,
    novelty: Novelty,
    /// The onset function, a ring of [`HISTORY`] values, and where the next goes.
    history: Vec<f64>,
    at: usize,
    seen: usize,
    /// Hops until the next tempo estimate.
    due: usize,
    /// The beat period in hops (0: no tempo yet), and how sure the estimate is.
    period: f64,
    confidence: f64,
    /// Hops since the last beat.
    phase: f64,
}

fn make_beat(s: &Setup) -> Box<dyn Processor> {
    Box::new(Beat {
        bank: Bank::new(s.sample_rate),
        novelty: Novelty { last: [0.0; BANDS] },
        history: vec![0.0; HISTORY],
        at: 0,
        seen: 0,
        due: 0,
        period: 0.0,
        confidence: 0.0,
        phase: 0.0,
    })
}

impl Beat {
    fn back(&self, k: usize) -> f64 {
        // the value `k` hops ago
        self.history.get((self.at + HISTORY - 1 - k % HISTORY) % HISTORY).copied().unwrap_or(0.0)
    }

    /// Estimates the beat period (in hops) from the history's autocorrelation, and puts the
    /// phase where a comb of that period lines up best with the most recent onsets.
    fn estimate(&mut self, min_bpm: f64, max_bpm: f64, prefer: f64) {
        let hops_per_s = self.bank.rate / HOP as f64;
        let n = self.seen.min(HISTORY);
        let lo = (60.0 / max_bpm * hops_per_s).floor().max(2.0) as usize;
        let hi = (60.0 / min_bpm * hops_per_s).ceil() as usize;
        if n < hi * 3 || lo >= hi {
            return;
        }
        let mean = (0..n).map(|k| self.back(k)).sum::<f64>() / n as f64;
        let energy: f64 = (0..n).map(|k| (self.back(k) - mean).powi(2)).sum::<f64>().max(1e-12);
        let (mut best, mut best_score, mut best_raw) = (0usize, f64::MIN, 0.0);
        let mut scores = [0.0f64; 3];
        for lag in lo..=hi {
            let mut acf = 0.0;
            for k in 0..n - lag {
                acf += (self.back(k) - mean) * (self.back(k + lag) - mean);
            }
            let raw = acf / energy;
            let bpm = 60.0 * hops_per_s / lag as f64;
            // a log-normal weight around the likely tempo, an octave wide
            let w = (-0.5 * (bpm / prefer).log2().powi(2)).exp();
            let score = raw * w;
            if score > best_score {
                (best, best_score, best_raw) = (lag, score, raw);
            }
        }
        if best == 0 || best_raw <= 0.0 {
            self.confidence *= 0.5;
            return;
        }
        // a parabola through the neighbours refines the lag between whole hops
        for (s, lag) in scores.iter_mut().zip([best - 1, best, best + 1]) {
            *s = (0..n.saturating_sub(lag)).map(|k| (self.back(k) - mean) * (self.back(k + lag) - mean)).sum();
        }
        let denom = scores[0] - 2.0 * scores[1] + scores[2];
        let shift = if denom.abs() > 1e-12 { (0.5 * (scores[0] - scores[2]) / denom).clamp(-0.5, 0.5) } else { 0.0 };
        let period = best as f64 + shift;
        self.period = if self.period > 0.0 && (period - self.period).abs() < 1.5 { self.period * 0.7 + period * 0.3 } else { period };
        self.confidence = best_raw.clamp(0.0, 1.0);
        // phase: the offset whose comb gathers the most onset energy over the last four beats
        let p = self.period.round().max(1.0) as usize;
        let (mut off, mut most) = (0usize, f64::MIN);
        for o in 0..p {
            let sum: f64 = (0..4).map(|b| self.back(o + b * p)).sum();
            if sum > most {
                (off, most) = (o, sum);
            }
        }
        self.phase = off as f64;
    }
}

impl Processor for Beat {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (min, max) = (pv(p, 0).clamp(40.0, 300.0), pv(p, 1).clamp(40.0, 300.0));
        let (min, max) = if min < max { (min, max) } else { (max, min + 1.0) };
        let prefer = pv(p, 2).clamp(40.0, 300.0);
        let hops_per_s = self.bank.rate / HOP as f64;
        let mut list = events_out(o, 0);
        if let Some(a) = input(i, 0).audio() {
            for (n, s) in a.iter().enumerate() {
                let Some(e) = self.bank.push(*s) else { continue };
                let f = self.novelty.next(e);
                if let Some(h) = self.history.get_mut(self.at) {
                    *h = f;
                }
                self.at = (self.at + 1) % HISTORY;
                self.seen = self.seen.saturating_add(1);
                if self.due == 0 {
                    // twice a second
                    self.due = (hops_per_s / 2.0) as usize;
                    self.estimate(min, max, prefer);
                } else {
                    self.due -= 1;
                }
                if self.period > 0.0 {
                    self.phase += 1.0;
                    if self.phase >= self.period {
                        self.phase -= self.period;
                        if let Some(l) = list.as_mut().filter(|l| l.len() < MAX_EVENTS) {
                            l.push(Event { at: cx.time + n as f64 / self.bank.rate, value: self.confidence });
                        }
                    }
                }
            }
        }
        let bpm = if self.period > 0.0 { 60.0 * hops_per_s / self.period } else { 0.0 };
        set(o, 1, Value::Control(bpm));
        set(o, 2, Value::Control(if self.period > 0.0 { (self.phase / self.period).clamp(0.0, 1.0) } else { 0.0 }));
        set(o, 3, Value::Control(self.confidence));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    fn setup() -> Setup {
        Setup { sample_rate: SR, frame_rate: 60.0, seed: 1 }
    }

    /// Clicks (short noise bursts) at `bpm` for `secs`, in 512-sample blocks.
    fn clicks(bpm: f64, secs: f64) -> Vec<Vec<f32>> {
        let period = (60.0 / bpm * SR) as usize;
        let total = (secs * SR) as usize;
        let mut rng = crate::Rng::new(3);
        let x: Vec<f32> = (0..total).map(|k| if k % period < 200 { rng.signed() as f32 * 0.8 } else { 0.0 }).collect();
        x.chunks(512).map(<[f32]>::to_vec).collect()
    }

    fn run(p: &mut dyn Processor, params: &[f64], blocks: &[Vec<f32>], outs: usize) -> (Vec<Value>, usize) {
        let mut o = vec![Value::None; outs];
        let mut events = 0;
        for (k, b) in blocks.iter().enumerate() {
            let cx = Cx::at(k as f64 * 512.0 / SR, 512.0 / SR, 512);
            p.process(&cx, params, &[&Value::Audio(b.clone())], &mut o);
            events += o[0].events().len();
        }
        (o, events)
    }

    #[test]
    fn onsets_fire_once_per_click() {
        let (_, n) = run(&mut *make_onset(&setup()), &[0.5, 0.08], &clicks(120.0, 4.0), 3);
        assert!((7..=9).contains(&n), "eight clicks in four seconds at 120 BPM, got {n}");
        let (_, quiet) = run(&mut *make_onset(&setup()), &[0.5, 0.08], &vec![vec![0.0f32; 512]; 200], 3);
        assert_eq!(quiet, 0, "silence has no onsets");
    }

    #[test]
    fn the_beat_tracker_finds_the_tempo() {
        let (o, beats) = run(&mut *make_beat(&setup()), &[70.0, 180.0, 120.0], &clicks(132.0, 12.0), 4);
        let bpm = o[1].control().unwrap();
        assert!((bpm - 132.0).abs() < 4.0, "{bpm}");
        assert!(beats > 10, "it fired beats: {beats}");
    }

    #[test]
    fn bands_hear_where_the_energy_is() {
        let tone: Vec<f32> = (0..48_000).map(|k| (std::f64::consts::TAU * 1000.0 * k as f64 / SR).sin() as f32 * 0.5).collect();
        let blocks: Vec<Vec<f32>> = tone.chunks(512).map(<[f32]>::to_vec).collect();
        let mut o = vec![Value::None; BANDS];
        let mut p = make_bands(&setup());
        for (k, b) in blocks.iter().enumerate() {
            p.process(&Cx::at(k as f64 * 512.0 / SR, 512.0 / SR, 512), &[0.1, 1.0], &[&Value::Audio(b.clone())], &mut o);
        }
        let l: Vec<f64> = o.iter().map(|v| v.control().unwrap()).collect();
        assert!(l[4] > l[1] * 10.0 && l[4] > l[7] * 3.0, "1 kHz lands in its band: {l:?}");
    }
}
