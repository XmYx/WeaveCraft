//! Voice repair and voice effects, each allocation-free on the audio clock (buffers are made when
//! the node is built): a de-plosive that tames low-frequency bursts, a mouth de-click that
//! bridges short spikes, breath control that lowers quiet noisy stretches between phrases, a
//! creature voice rack (pitch, growl, rasp and body) for monsters, giants and small things, and a
//! machine voice rack (ring modulation, a metal comb, bit and rate reduction and a narrow band) for
//! robots, radios and announcers.

use std::f32::consts::TAU;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, finite, input, pv};

fn place(workspace: Workspace) -> Place {
    Place { family: Family::Effects, workspace, clock: Clock::Audio }
}

fn rate(s: &Setup) -> f32 {
    if s.sample_rate.is_finite() { s.sample_rate.clamp(8_000.0, 384_000.0) as f32 } else { 48_000.0 }
}

/// A one-pole smoothing coefficient for a time constant of `seconds`.
fn coef(seconds: f32, sr: f32) -> f32 {
    (-1.0 / (seconds.max(1.0e-5) * sr)).exp()
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "voice.deplosive",
            "De-plosive",
            place(Workspace::Spectral),
            "Tames the low thump of p and b sounds: lowers the bass band only while it bursts above the rest.",
            deplosive,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .plog("split", "Split frequency (Hz)", 180.0, 60.0, 500.0)
        .p("sensitivity", "Sensitivity", 0.5, 0.0, 1.0)
        .p("depth", "Reduction", 0.8, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "voice.mouth_declick",
            "Mouth De-click",
            place(Workspace::Spectral),
            "Finds short clicks and lip smacks against the sound around them and bridges them, a few samples late.",
            declick,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .p("sensitivity", "Sensitivity", 0.5, 0.0, 1.0)
        .p("width", "Click width (samples)", 8.0, 2.0, 24.0),
    );
    v.push(
        NodeDef::new(
            "voice.breath",
            "Breath Control",
            place(Workspace::Spectral),
            "Lowers breaths: quiet, noisy stretches between phrases, leaving the voice itself alone.",
            breath,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .p("threshold", "Threshold (dB)", -30.0, -70.0, -6.0)
        .p("noisiness", "Noisiness", 0.15, 0.02, 0.5)
        .p("amount", "Reduction", 0.7, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "voice.creature",
            "Creature Voice",
            place(Workspace::Foley),
            "A voice rack for monsters and small creatures: pitch shift, growl, rasp and a body resonance.",
            creature,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .p("pitch", "Pitch (semitones)", -7.0, -24.0, 12.0)
        .p("growl", "Growl", 0.4, 0.0, 1.0)
        .plog("growl_rate", "Growl rate (Hz)", 35.0, 5.0, 120.0)
        .p("rasp", "Rasp", 0.3, 0.0, 1.0)
        .p("body", "Body", 0.5, 0.0, 1.0)
        .plog("size", "Body resonance (Hz)", 450.0, 80.0, 3000.0)
        .p("mix", "Mix", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "voice.machine",
            "Machine Voice",
            place(Workspace::Foley),
            "A voice rack for robots, radios and announcers: ring modulation, a metallic comb, bit and rate reduction and a narrow band.",
            machine,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .plog("ring", "Ring frequency (Hz)", 60.0, 5.0, 2000.0)
        .p("ring_mix", "Ring", 0.5, 0.0, 1.0)
        .plog("metal", "Metal pitch (Hz)", 180.0, 40.0, 2000.0)
        .p("metal_mix", "Metal", 0.4, 0.0, 0.95)
        .p("bits", "Bits", 16.0, 2.0, 16.0)
        .plog("rate", "Sample rate (Hz)", 48_000.0, 1000.0, 48_000.0)
        .plog("band", "Band centre (Hz)", 1500.0, 200.0, 6000.0)
        .p("narrow", "Narrow band", 0.0, 0.0, 1.0)
        .p("mix", "Mix", 1.0, 0.0, 1.0),
    );
}

// --- de-plosive ---

struct Deplosive {
    sr: f32,
    low: f32,
    env_low: f32,
    slow: f32,
    env_high: f32,
    gain: f32,
}

fn deplosive(s: &Setup) -> Box<dyn Processor> {
    Box::new(Deplosive { sr: rate(s), low: 0.0, env_low: 0.0, slow: 0.0, env_high: 0.0, gain: 1.0 })
}

impl Processor for Deplosive {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let a = coef(1.0 / (TAU * pv(p, 0).clamp(20.0, 2000.0) as f32), self.sr);
        // a burst counts when the bass is this many times the treble's level, and has jumped well
        // above its own recent level (a steady low voice is not a burst)
        let ratio = 2.5 - 2.0 * pv(p, 1).clamp(0.0, 1.0) as f32;
        let slow_c = coef(0.5, self.sr);
        let depth = pv(p, 2).clamp(0.0, 1.0) as f32;
        let (att, rel) = (coef(0.001, self.sr), coef(0.06, self.sr));
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            self.low = a * self.low + (1.0 - a) * x;
            let high = x - self.low;
            let follow = |env: &mut f32, v: f32| {
                let c = if v > *env { att } else { rel };
                *env = c * *env + (1.0 - c) * v;
            };
            follow(&mut self.env_low, self.low.abs());
            follow(&mut self.env_high, high.abs());
            self.slow = slow_c * self.slow + (1.0 - slow_c) * self.env_low;
            let over = (self.env_low / (self.env_high * ratio + 1.0e-4)).min(self.env_low / (2.0 * self.slow + 1.0e-4));
            let target = if over > 1.0 { over.recip().powf(4.0 * depth) } else { 1.0 };
            let c = if target < self.gain { att } else { rel };
            self.gain = c * self.gain + (1.0 - c) * target;
            *d = finite(high + self.low * self.gain);
        }
    }
}

// --- mouth de-click ---

/// Samples of look-ahead: a click is bridged once its end has come in.
const LOOK: usize = 64;

struct Declick {
    buf: [f32; LOOK],
    n: u64,
    prev: [f32; 2],
    avg: f32,
    repair: Option<(u64, u64)>,
    a: f32,
}

fn declick(s: &Setup) -> Box<dyn Processor> {
    Box::new(Declick { buf: [0.0; LOOK], n: 0, prev: [0.0; 2], avg: 0.0, repair: None, a: coef(0.01, rate(s)) })
}

impl Declick {
    fn at(&mut self, k: u64) -> &mut f32 {
        &mut self.buf[(k % LOOK as u64) as usize]
    }

    /// Bridges samples `from..=to` with a straight line between their neighbours.
    fn bridge(&mut self, from: u64, to: u64) {
        let (a, b) = (*self.at(from - 1), *self.at(to + 1));
        let span = (to + 2 - from) as f32;
        for k in from..=to {
            let t = (k + 1 - from) as f32 / span;
            *self.at(k) = a + (b - a) * t;
        }
    }
}

impl Processor for Declick {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sens = 40.0 - 36.0 * pv(p, 0).clamp(0.0, 1.0) as f32;
        let half = (pv(p, 1).clamp(2.0, 24.0) / 2.0).round() as u64;
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            let n = self.n;
            *self.at(n) = x;
            let curve = (x - 2.0 * self.prev[0] + self.prev[1]).abs();
            self.prev = [x, self.prev[0]];
            // a click stands out against the recent average curvature; the first moments only learn it
            let click = curve > sens * self.avg && curve > 1.0e-3 && n > 2048;
            self.avg = self.a * self.avg + (1.0 - self.a) * curve.min(sens * self.avg + 1.0e-3);
            if click {
                let (from, to) = (n - half, n + half);
                self.repair = Some(match self.repair {
                    Some((f, _)) => (f.min(from), to),
                    None => (from, to),
                });
            }
            if let Some((from, to)) = self.repair
                && n == to + 1
            {
                // keep the bridge inside the look-ahead window
                let from = from.max((n + 2).saturating_sub(LOOK as u64)).max(1);
                if from <= to {
                    self.bridge(from, to);
                }
                self.repair = None;
            }
            self.n = n + 1;
            *d = if n + 1 >= LOOK as u64 { *self.at(n + 1 - LOOK as u64) } else { 0.0 };
        }
    }
}

// --- breath control ---

struct Breath {
    sr: f32,
    env: f32,
    zcr: f32,
    last: f32,
    gain: f32,
}

fn breath(s: &Setup) -> Box<dyn Processor> {
    Box::new(Breath { sr: rate(s), env: 0.0, zcr: 0.0, last: 0.0, gain: 1.0 })
}

impl Processor for Breath {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let thr = 10f32.powf(pv(p, 0).clamp(-70.0, -6.0) as f32 / 20.0);
        let noisy = pv(p, 1).clamp(0.02, 0.5) as f32;
        let amount = pv(p, 2).clamp(0.0, 1.0) as f32;
        let (e, z, g) = (coef(0.01, self.sr), coef(0.02, self.sr), coef(0.015, self.sr));
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            self.env = (e * self.env * self.env + (1.0 - e) * x * x).sqrt();
            let crossed = if (x >= 0.0) != (self.last >= 0.0) { 1.0 } else { 0.0 };
            self.last = x;
            self.zcr = z * self.zcr + (1.0 - z) * crossed;
            let target = if self.env < thr && self.zcr > noisy { 1.0 - amount } else { 1.0 };
            self.gain = g * self.gain + (1.0 - g) * target;
            *d = finite(x * self.gain);
        }
    }
}

// --- creature voice ---

/// The pitch shifter's delay line, in samples.
const WINDOW: usize = 4096;

struct Creature {
    sr: f32,
    line: Vec<f32>,
    w: usize,
    phase: f32,
    lfo: f32,
    // state-variable filter for the body resonance
    lp: f32,
    bp: f32,
}

fn creature(s: &Setup) -> Box<dyn Processor> {
    Box::new(Creature { sr: rate(s), line: vec![0.0; WINDOW], w: 0, phase: 0.0, lfo: 0.0, lp: 0.0, bp: 0.0 })
}

impl Creature {
    fn tap(&self, delay: f32) -> f32 {
        let pos = self.w as f32 - delay;
        let pos = pos.rem_euclid(WINDOW as f32);
        let i0 = pos as usize % WINDOW;
        let i1 = (i0 + 1) % WINDOW;
        let t = pos.fract();
        self.line[i0] * (1.0 - t) + self.line[i1] * t
    }
}

impl Processor for Creature {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let ratio = 2f32.powf(pv(p, 0).clamp(-24.0, 12.0) as f32 / 12.0);
        let (growl, growl_hz, rasp, body) =
            (pv(p, 1).clamp(0.0, 1.0) as f32, pv(p, 2).clamp(1.0, 200.0) as f32, pv(p, 3).clamp(0.0, 1.0) as f32, pv(p, 4).clamp(0.0, 1.0) as f32);
        let f = 2.0 * (std::f32::consts::PI * (pv(p, 5).clamp(40.0, 6000.0) as f32 / self.sr).min(0.24)).sin();
        let mix = pv(p, 6).clamp(0.0, 1.0) as f32;
        let span = (WINDOW / 2) as f32;
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            self.line[self.w] = x;
            // two taps sweeping the delay at (1 - ratio) samples per sample, half a window apart,
            // each faded in and out by a triangle so the jumps never show
            self.phase = (self.phase + (1.0 - ratio) / span).rem_euclid(1.0);
            let ph2 = (self.phase + 0.5).rem_euclid(1.0);
            let tri = |ph: f32| 1.0 - (2.0 * ph - 1.0).abs();
            let mut y = self.tap(2.0 + self.phase * span) * tri(self.phase) + self.tap(2.0 + ph2 * span) * tri(ph2);
            self.w = (self.w + 1) % WINDOW;
            // growl: a fast, rough amplitude flutter
            self.lfo = (self.lfo + growl_hz / self.sr).fract();
            let flutter = 0.5 + 0.5 * (TAU * self.lfo).sin() * (1.0 + 0.3 * (TAU * 3.0 * self.lfo).sin());
            y *= 1.0 - growl + growl * flutter;
            // rasp: soft saturation, level kept
            if rasp > 0.0 {
                let drive = 1.0 + rasp * 12.0;
                y = (y * drive).tanh() / drive.tanh();
            }
            // body: a resonant band added over the voice
            self.lp += f * self.bp;
            let hp = y - self.lp - 0.4 * self.bp;
            self.bp += f * hp;
            if !self.bp.is_finite() || !self.lp.is_finite() {
                self.bp = 0.0;
                self.lp = 0.0;
            }
            y += body * self.bp * 1.5;
            *d = finite(x * (1.0 - mix) + y * mix);
        }
    }
}

// --- machine voice ---

/// The longest comb delay, in samples (40 Hz at 384 kHz fits).
const COMB: usize = 9600;

struct Machine {
    sr: f32,
    comb: Vec<f32>,
    w: usize,
    ring: f32,
    held: f32,
    hold: f32,
    lp: f32,
    bp: f32,
}

fn machine(s: &Setup) -> Box<dyn Processor> {
    Box::new(Machine { sr: rate(s), comb: vec![0.0; COMB], w: 0, ring: 0.0, held: 0.0, hold: 1.0, lp: 0.0, bp: 0.0 })
}

impl Processor for Machine {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let ring_hz = pv(p, 0).clamp(1.0, 4000.0) as f32;
        let ring_mix = pv(p, 1).clamp(0.0, 1.0) as f32;
        let delay = ((self.sr / pv(p, 2).clamp(20.0, 4000.0) as f32) as usize).clamp(1, COMB - 1);
        let feedback = pv(p, 3).clamp(0.0, 0.95) as f32;
        let levels = 2f32.powf(pv(p, 4).clamp(2.0, 16.0) as f32 - 1.0);
        let step = (pv(p, 5).clamp(100.0, 384_000.0) as f32 / self.sr).clamp(0.0, 1.0);
        let f = 2.0 * (std::f32::consts::PI * (pv(p, 6).clamp(40.0, 12_000.0) as f32 / self.sr).min(0.24)).sin();
        let narrow = pv(p, 7).clamp(0.0, 1.0) as f32;
        let mix = pv(p, 8).clamp(0.0, 1.0) as f32;
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            // ring modulation: the voice times a sine, blended with itself
            self.ring = (self.ring + ring_hz / self.sr).fract();
            let mut y = x * (1.0 - ring_mix + ring_mix * (TAU * self.ring).sin());
            // a metal comb: a short delay fed back on itself
            let back = self.comb.get((self.w + COMB - delay) % COMB).copied().unwrap_or(0.0);
            let c = y + back * feedback;
            if let Some(slot) = self.comb.get_mut(self.w) {
                *slot = finite(c);
            }
            self.w = (self.w + 1) % COMB;
            y = c * (1.0 - feedback * 0.5);
            // rate reduction: hold a sample until the slower clock ticks
            self.hold += step;
            if self.hold >= 1.0 {
                self.hold -= 1.0;
                self.held = y;
            }
            // bit reduction
            y = (self.held.clamp(-1.0, 1.0) * levels).round() / levels;
            // a narrow band, like a small speaker
            self.lp += f * self.bp;
            let hp = y - self.lp - 0.7 * self.bp;
            self.bp += f * hp;
            if !self.bp.is_finite() || !self.lp.is_finite() {
                self.bp = 0.0;
                self.lp = 0.0;
            }
            y = y * (1.0 - narrow) + self.bp * narrow * 1.4;
            *d = finite(x * (1.0 - mix) + y * mix);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn run(kind: &str, params: &[(&str, f64)], input_sig: &[f32]) -> Vec<f32> {
        let d = crate::def(kind).unwrap();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let map: BTreeMap<String, f64> = params.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let p = d.resolve(&map);
        let mut out = Vec::new();
        let mut o = vec![Value::None];
        for (b, chunk) in input_sig.chunks(256).enumerate() {
            let v = Value::Audio(chunk.to_vec());
            node.process(&Cx::at(b as f64 * 256.0 / 48_000.0, 256.0 / 48_000.0, chunk.len()), &p, &[&v], &mut o);
            out.extend_from_slice(o[0].audio().unwrap());
        }
        out
    }

    fn sine(f: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|k| amp * (TAU * f * k as f32 / 48_000.0).sin()).collect()
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
    }

    #[test]
    fn the_deplosive_lowers_a_bass_burst_and_keeps_the_voice() {
        let n = 48_000;
        let voice = sine(1000.0, 0.2, n);
        let burst: Vec<f32> = (0..n).map(|k| if (20_000..24_000).contains(&k) { 0.9 * (TAU * 60.0 * k as f32 / 48_000.0).sin() } else { 0.0 }).collect();
        let mixed: Vec<f32> = voice.iter().zip(&burst).map(|(a, b)| a + b).collect();
        let out = run("voice.deplosive", &[], &mixed);
        // the burst's stretch comes out quieter; a stretch with only the voice is untouched
        assert!(rms(&out[21_000..24_000]) < 0.6 * rms(&mixed[21_000..24_000]));
        let (a, b) = (rms(&out[5_000..15_000]), rms(&voice[5_000..15_000]));
        assert!((a - b).abs() < 0.05 * b, "{a} vs {b}");
    }

    #[test]
    fn mouth_clicks_are_bridged() {
        let clean = sine(440.0, 0.5, 24_000);
        let mut clicky = clean.clone();
        for at in [5_000, 11_000, 17_000] {
            clicky[at] += 0.8;
            clicky[at + 1] -= 0.6;
        }
        let out = run("voice.mouth_declick", &[], &clicky);
        // output runs LOOK samples late
        let err = |sig: &[f32], late: usize| (2_000..23_000).map(|k| (sig[k] - clean[k - late]).abs()).fold(0.0f32, f32::max);
        assert!(err(&clicky, 0) > 0.5);
        assert!(err(&out, LOOK - 1) < 0.1, "{}", err(&out, LOOK - 1));
    }

    #[test]
    fn breaths_are_lowered_and_the_voice_is_kept() {
        let mut sig = sine(220.0, 0.5, 24_000);
        let mut seed = 7u32;
        sig.extend((0..24_000).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.04 - 0.02
        }));
        let out = run("voice.breath", &[], &sig);
        assert!(rms(&out[30_000..48_000]) < 0.5 * rms(&sig[30_000..48_000]));
        let (a, b) = (rms(&out[4_000..20_000]), rms(&sig[4_000..20_000]));
        assert!((a - b).abs() < 0.05 * b);
    }

    #[test]
    fn the_creature_voice_shifts_pitch_down_an_octave() {
        let sig = sine(440.0, 0.5, 48_000);
        let out = run("voice.creature", &[("pitch", -12.0), ("growl", 0.0), ("rasp", 0.0), ("body", 0.0)], &sig);
        // positive-going crossings with a little hysteresis, over the last half second
        let mut armed = false;
        let mut ups = 0;
        for &x in &out[24_000..] {
            if x < -0.05 {
                armed = true;
            } else if x > 0.05 && armed {
                armed = false;
                ups += 1;
            }
        }
        assert!((180..270).contains(&(ups * 2)), "{} Hz", ups * 2);
    }

    #[test]
    fn the_machine_voice_rings_and_reduces() {
        let n = 24_000;
        let sig = sine(300.0, 0.5, n);
        let clean = run("voice.machine", &[("ring_mix", 0.0), ("metal_mix", 0.0), ("narrow", 0.0)], &sig);
        // nothing on: the voice comes through
        assert!((rms(&clean[4000..]) - rms(&sig[4000..])).abs() < 0.02);
        // full ring modulation by 300 Hz moves the energy to 0 and 600 Hz: the 300 Hz sine is gone
        let ringed = run("voice.machine", &[("ring", 300.0), ("ring_mix", 1.0), ("metal_mix", 0.0), ("narrow", 0.0)], &sig);
        let at300 = |x: &[f32]| {
            let (mut c, mut s) = (0.0f32, 0.0f32);
            for (k, v) in x.iter().enumerate() {
                c += v * (TAU * 300.0 * k as f32 / 48_000.0).cos();
                s += v * (TAU * 300.0 * k as f32 / 48_000.0).sin();
            }
            (c * c + s * s).sqrt() / x.len() as f32
        };
        assert!(at300(&ringed[4000..]) < at300(&clean[4000..]) * 0.1);
        let crushed = run("voice.machine", &[("ring_mix", 0.0), ("metal_mix", 0.0), ("bits", 2.0), ("narrow", 0.0)], &sig);
        let levels: std::collections::BTreeSet<i32> = crushed[4000..].iter().map(|v| (v * 1000.0).round() as i32).collect();
        assert!(levels.len() <= 3, "two bits leave a few levels: {levels:?}");
    }
}
