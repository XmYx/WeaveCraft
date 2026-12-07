//! Audio generators on the audio clock: a two-oscillator synth voice with a filter and two
//! envelopes, synthesised drum hits, and a granular player over a recording of its input.
//!
//! Each allocates only when it is built (the granular player's recording); a block allocates
//! nothing, locks nothing and does no I/O.

use std::f64::consts::TAU;

use craft_audio_dsp::biquad::{Biquad, Coeffs, FilterType};
use craft_audio_dsp::generator::{Oscillator, Waveform};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::control::{is_trigger, note_hz};
use crate::{Cx, Family, NodeDef, Place, Processor, Rng, Setup, Value, audio_out, count, ctl, finite, input, pv};

const WAVES: &[&str] = &["Sine", "Saw", "Square", "Triangle"];
const DRUMS: &[&str] = &["Kick", "Snare", "Closed hat", "Open hat", "Clap", "Tom"];
/// The longest recording the granular player keeps, in seconds.
const GRAIN_SECONDS: f64 = 10.0;
/// Grains that may play at once.
const MAX_GRAINS: usize = 64;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio };
    v.push(
        NodeDef::new(
            "audio.voice",
            "Synth Voice",
            place(),
            "One synth voice: two detuned oscillators through a resonant low-pass filter, with an envelope on the filter and one on the level; each trigger plays the note for the gate time.",
            voice,
        )
        .i("trigger", K::Events)
        .i("note", K::Control)
        .o("out", K::Audio)
        .c("wave1", "Wave 1", 1, WAVES)
        .c("wave2", "Wave 2", 2, WAVES)
        .p("detune", "Detune (cents)", 7.0, 0.0, 100.0)
        .p("mix", "Wave 2 level", 0.5, 0.0, 1.0)
        .p("note", "Note", 48.0, 0.0, 127.0)
        .plog("cutoff", "Cutoff (Hz)", 900.0, 20.0, 20_000.0)
        .p("resonance", "Resonance", 1.2, 0.3, 12.0)
        .p("env", "Filter envelope (octaves)", 3.0, 0.0, 8.0)
        .plog("attack", "Attack (s)", 0.005, 0.0005, 10.0)
        .plog("decay", "Decay (s)", 0.25, 0.0005, 10.0)
        .p("sustain", "Sustain", 0.5, 0.0, 1.0)
        .plog("release", "Release (s)", 0.3, 0.0005, 20.0)
        .plog("gate", "Gate (s)", 0.25, 0.001, 60.0)
        .p("level", "Level", 0.5, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "audio.drum",
            "Drum Hit",
            place(),
            "A synthesised drum: kick, snare, closed or open hat, clap or tom, struck by each trigger (its value is the velocity), with tune, decay and tone.",
            drum,
        )
        .i("trigger", K::Events)
        .o("out", K::Audio)
        .c("kind", "Drum", 0, DRUMS)
        .plog("tune", "Tune", 1.0, 0.25, 4.0)
        .plog("decay", "Decay", 1.0, 0.1, 8.0)
        .p("tone", "Tone", 0.5, 0.0, 1.0)
        .p("level", "Level", 0.8, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "audio.granular",
            "Granular",
            place(),
            "Records its input (the last ten seconds) and plays it back as many short overlapping grains: grain size, density, how far back, spray, pitch and pitch spread; freeze stops recording.",
            granular,
        )
        .i("in", K::Audio)
        .i("position", K::Control)
        .o("out", K::Audio)
        .plog("size", "Grain size (ms)", 80.0, 5.0, 1000.0)
        .plog("density", "Grains per second", 30.0, 1.0, 400.0)
        .p("position", "Position (s back)", 0.5, 0.0, 9.0)
        .p("spray", "Spray (s)", 0.1, 0.0, 2.0)
        .p("pitch", "Pitch (semitones)", 0.0, -24.0, 24.0)
        .p("spread", "Pitch spread (semitones)", 0.0, 0.0, 12.0)
        .c("freeze", "Freeze", 0, &["Off", "On"])
        .p("mix", "Mix", 1.0, 0.0, 1.0)
        .p("level", "Level", 0.8, 0.0, 2.0),
    );
}

/// The velocity of the strongest trigger in a block: its value held to 0..1, or `None`.
fn strike(v: &Value) -> Option<f32> {
    v.events().iter().filter(|e| is_trigger(e)).map(|e| e.value.min(1.0) as f32).reduce(f32::max)
}

fn sane_rate(sr: f64) -> f64 {
    if sr.is_finite() { sr.clamp(1000.0, 768_000.0) } else { 48_000.0 }
}

fn wave(v: f64) -> Waveform {
    match count(v, WAVES.len() - 1) {
        0 => Waveform::Sine,
        1 => Waveform::Saw,
        2 => Waveform::Square,
        _ => Waveform::Triangle,
    }
}

// --- synth voice ---

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Release,
}

/// A linear-attack, exponential decay and release envelope.
#[derive(Clone, Copy)]
struct Env {
    stage: Stage,
    level: f32,
}

impl Env {
    fn next(&mut self, attack: f32, decay: f32, sustain: f32, release: f32, gate: bool) -> f32 {
        if !gate && matches!(self.stage, Stage::Attack | Stage::Decay) {
            self.stage = Stage::Release;
        }
        match self.stage {
            Stage::Idle => {}
            Stage::Attack => {
                self.level += attack;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => self.level = sustain + (self.level - sustain) * decay,
            Stage::Release => {
                self.level *= release;
                if self.level < 1e-5 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

struct Voice {
    osc: [Oscillator; 2],
    filter: Biquad,
    amp: Env,
    mod_env: Env,
    /// Samples the gate stays open.
    gate: f64,
    velocity: f32,
}

fn voice(s: &Setup) -> Box<dyn Processor> {
    let idle = Env { stage: Stage::Idle, level: 0.0 };
    Box::new(Voice {
        osc: [Oscillator::new(s.seed as u32), Oscillator::new(s.seed as u32 ^ 0x9e37)],
        filter: Biquad::new(),
        amp: idle,
        mod_env: idle,
        gate: 0.0,
        velocity: 1.0,
    })
}

impl Processor for Voice {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sr = sane_rate(cx.sample_rate);
        if let Some(v) = strike(input(i, 0)) {
            self.velocity = v;
            self.gate = pv(p, 12).clamp(0.001, 60.0) * sr;
            self.amp.stage = Stage::Attack;
            self.mod_env.stage = Stage::Attack;
        }
        let note = ctl(i, 1, pv(p, 4)).clamp(0.0, 127.0);
        let hz = note_hz(note);
        let detune = 2f64.powf(pv(p, 2).clamp(0.0, 100.0) / 1200.0);
        let steps = [(hz / sr) as f32, (hz * detune / sr) as f32];
        let waves = [wave(pv(p, 0)), wave(pv(p, 1))];
        let mix = pv(p, 3).clamp(0.0, 1.0) as f32;
        let per = |secs: f64| (secs.clamp(0.0005, 60.0) * sr) as f32;
        let attack = 1.0 / per(pv(p, 8));
        let decay = (-5.0 / per(pv(p, 9))).exp();
        let sustain = pv(p, 10).clamp(0.0, 1.0) as f32;
        let release = (-5.0 / per(pv(p, 11))).exp();
        let (cutoff, q, depth) = (pv(p, 5).clamp(20.0, 20_000.0), pv(p, 6).clamp(0.3, 12.0), pv(p, 7).clamp(0.0, 8.0));
        let level = pv(p, 13).clamp(0.0, 1.0) as f32 * self.velocity;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        let mut coeffs = Coeffs::design(FilterType::LowPass, sr, cutoff, q, 0.0);
        for (k, s) in buf.iter_mut().enumerate() {
            let open = self.gate > 0.0;
            self.gate -= 1.0;
            let a = self.amp.next(attack, decay, sustain, release, open);
            let m = self.mod_env.next(attack, decay, sustain, release, open);
            if self.amp.stage == Stage::Idle {
                *s = 0.0;
                continue;
            }
            if k % 32 == 0 {
                // the filter follows its envelope every 32 samples
                coeffs = Coeffs::design(FilterType::LowPass, sr, cutoff * 2f64.powf(depth * f64::from(m)), q, 0.0);
            }
            let raw = self.osc[0].next(waves[0], steps[0]) * (1.0 - mix * 0.5) + self.osc[1].next(waves[1], steps[1]) * mix;
            let y = self.filter.tick(&coeffs, f64::from(raw)) as f32;
            *s = finite(y * a * level);
        }
        if self.amp.stage == Stage::Idle {
            self.filter.reset();
        }
    }
}

// --- drum hits ---

struct Drum {
    /// Samples since the hit; `None` while silent.
    age: Option<f64>,
    velocity: f32,
    phase: f64,
    rng: Rng,
    noise_filter: Biquad,
    coeffs: Coeffs,
}

fn drum(s: &Setup) -> Box<dyn Processor> {
    Box::new(Drum {
        age: None,
        velocity: 1.0,
        phase: 0.0,
        rng: Rng::new(s.seed ^ 0xd2),
        noise_filter: Biquad::new(),
        coeffs: Coeffs::design(FilterType::HighPass, 48_000.0, 7000.0, 0.7, 0.0),
    })
}

impl Processor for Drum {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sr = sane_rate(cx.sample_rate);
        let kind = count(pv(p, 0), DRUMS.len() - 1);
        let tune = pv(p, 1).clamp(0.25, 4.0);
        let stretch = pv(p, 2).clamp(0.1, 8.0);
        let tone = pv(p, 3).clamp(0.0, 1.0) as f32;
        let level = pv(p, 4).clamp(0.0, 1.0) as f32;
        if let Some(v) = strike(input(i, 0)) {
            self.age = Some(0.0);
            self.velocity = v;
            self.phase = 0.0;
            self.noise_filter.reset();
            let (shape, freq, q) = match kind {
                1 => (FilterType::HighPass, 1500.0, 0.7),
                2 | 3 => (FilterType::HighPass, 7000.0, 0.7),
                4 => (FilterType::BandPass, 1100.0, 1.5),
                _ => (FilterType::HighPass, 3000.0, 0.7),
            };
            self.coeffs = Coeffs::design(shape, sr, freq * tune, q, 0.0);
        }
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            let Some(age) = self.age else {
                *s = 0.0;
                continue;
            };
            let t = age / sr;
            // an exponential fall to 1/e over `tau` seconds, stretched by the decay
            let env = |tau: f64| (-t / (tau * stretch)).exp() as f32;
            let noise = self.noise_filter.tick(&self.coeffs, self.rng.signed()) as f32;
            let phase = &mut self.phase;
            let mut sine = |hz: f64| {
                *phase = (*phase + hz / sr).fract();
                (*phase * TAU).sin() as f32
            };
            let (v, tail) = match kind {
                0 => {
                    let f = 45.0 * tune * (1.0 + 3.0 * (-t / 0.03).exp());
                    let click = (-t / 0.002).exp() as f32 * tone;
                    (sine(f) * env(0.45) + noise * click, env(0.45))
                }
                1 => {
                    let body = sine(185.0 * tune) * env(0.08);
                    (body * (1.0 - tone) + noise * env(0.18) * (0.4 + tone), env(0.18))
                }
                2 => (noise * env(0.04) * (0.6 + tone), env(0.04)),
                3 => (noise * env(0.35) * (0.6 + tone), env(0.35)),
                4 => {
                    // three quick claps, then the room
                    let burst = [0.0, 0.011, 0.022].iter().filter(|b| t >= **b).map(|b| (-(t - b) / 0.004).exp()).sum::<f64>() as f32;
                    (noise * (burst + env(0.15) * 0.6) * (0.8 + tone), env(0.15))
                }
                _ => {
                    let f = 110.0 * tune * (1.0 + 0.5 * (-t / 0.05).exp());
                    (sine(f) * env(0.3) + noise * env(0.02) * tone * 0.3, env(0.3))
                }
            };
            *s = finite(v * level * self.velocity);
            self.age = if tail < 1e-4 && t > 0.05 { None } else { Some(age + 1.0) };
        }
    }
}

// --- granular ---

#[derive(Clone, Copy, Default)]
struct Grain {
    /// Where in the recording the grain reads, in samples.
    at: f64,
    /// Samples read per output sample.
    step: f64,
    age: f64,
    length: f64,
    live: bool,
}

struct Granular {
    /// The recording, a ring; `write` is the next sample to fill.
    tape: Vec<f32>,
    write: usize,
    grains: [Grain; MAX_GRAINS],
    /// Fraction of a grain owed to the next sample.
    due: f64,
    rng: Rng,
}

fn granular(s: &Setup) -> Box<dyn Processor> {
    let len = (sane_rate(s.sample_rate) * GRAIN_SECONDS) as usize;
    Box::new(Granular { tape: vec![0.0; len.max(1)], write: 0, grains: [Grain::default(); MAX_GRAINS], due: 0.0, rng: Rng::new(s.seed ^ 0x6a) })
}

impl Granular {
    /// The recording at fractional position `at`, wrapped and interpolated.
    fn read(&self, at: f64) -> f32 {
        let n = self.tape.len();
        let at = at.rem_euclid(n as f64);
        let k = at.floor();
        let frac = (at - k) as f32;
        let k = k as usize;
        let a = self.tape.get(k).copied().unwrap_or(0.0);
        let b = self.tape.get((k + 1) % n).copied().unwrap_or(0.0);
        a + (b - a) * frac
    }
}

impl Processor for Granular {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sr = sane_rate(cx.sample_rate);
        let length = pv(p, 0).clamp(5.0, 1000.0) * 0.001 * sr;
        let density = pv(p, 1).clamp(1.0, 400.0);
        let back = ctl(i, 1, pv(p, 2)).clamp(0.0, 9.0);
        let spray = pv(p, 3).clamp(0.0, 2.0);
        let (pitch, spread) = (pv(p, 4).clamp(-24.0, 24.0), pv(p, 5).clamp(0.0, 12.0));
        let frozen = pv(p, 6) >= 0.5;
        let mix = pv(p, 7).clamp(0.0, 1.0) as f32;
        let level = pv(p, 8).clamp(0.0, 2.0) as f32;
        // overlapping grains add up: scale by the square root of how many overlap
        let norm = (1.0 / (density * length / sr).max(1.0).sqrt()) as f32;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        let n = self.tape.len();
        for (k, s) in buf.iter_mut().enumerate() {
            let dry = src.and_then(|a| a.get(k)).copied().map_or(0.0, finite);
            if !frozen {
                if let Some(slot) = self.tape.get_mut(self.write) {
                    *slot = dry;
                }
                self.write = (self.write + 1) % n;
            }
            self.due += density / sr;
            while self.due >= 1.0 {
                self.due -= 1.0;
                let step = 2f64.powf((pitch + spread * self.rng.signed()) / 12.0);
                // start far enough back that a grain read faster than real time never passes
                // the write head
                let reach = length * step.max(1.0);
                let behind = ((back + spray * self.rng.unit()) * sr + reach).min(n as f64 - 1.0);
                if let Some(g) = self.grains.iter_mut().find(|g| !g.live) {
                    *g = Grain { at: self.write as f64 - behind, step, age: 0.0, length, live: true };
                }
            }
            let mut wet = 0.0;
            for g in 0..MAX_GRAINS {
                let grain = self.grains[g];
                if !grain.live {
                    continue;
                }
                let window = 0.5 - 0.5 * (TAU * grain.age / grain.length).cos();
                wet += self.read(grain.at) * window as f32;
                let next = &mut self.grains[g];
                next.at += next.step;
                next.age += 1.0;
                next.live = next.age < next.length;
            }
            *s = finite((dry * (1.0 - mix) + wet * norm * mix) * level);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Event;

    fn params(kind: &str, set: &[(&str, f64)]) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect())
    }

    /// Runs node `kind` for `seconds` in 256-sample blocks; `inputs(block)` gives each block's inputs.
    fn play(kind: &str, set: &[(&str, f64)], seconds: f64, inputs: impl Fn(usize) -> Vec<Value>) -> Vec<f32> {
        let d = crate::def(kind).unwrap();
        let p = params(kind, set);
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 4 });
        let mut o = vec![Value::None];
        let mut out = Vec::new();
        for b in 0..(seconds * 48_000.0 / 256.0) as usize {
            let ins = inputs(b);
            let refs: Vec<&Value> = ins.iter().collect();
            n.process(&Cx::at(b as f64 * 256.0 / 48_000.0, 256.0 / 48_000.0, 256), &p, &refs, &mut o);
            out.extend_from_slice(o[0].audio().unwrap());
        }
        out
    }

    fn hit_at(b: usize, value: f64) -> Value {
        if b == 0 { Value::Events(vec![Event { at: 0.0, value }]) } else { Value::None }
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn a_voice_sounds_for_its_gate_then_falls_silent() {
        let x = play("audio.voice", &[("gate", 0.3), ("release", 0.1)], 1.5, |b| vec![hit_at(b, 1.0), Value::None]);
        assert!(rms(&x[..9600]) > 0.02, "it plays");
        assert!(rms(&x[48_000..]) < 1e-4, "it is silent after the release");
        let silent = play("audio.voice", &[], 0.3, |_| vec![Value::None, Value::None]);
        assert!(silent.iter().all(|s| *s == 0.0), "no trigger, no sound");
        // an octave up crosses zero about twice as often
        let pitch = |note: f64| {
            let x = play("audio.voice", &[("wave1", 0.0), ("mix", 0.0), ("cutoff", 20_000.0), ("env", 0.0), ("gate", 2.0)], 1.0, move |b| {
                vec![hit_at(b, 1.0), Value::Control(note)]
            });
            crossings(&x[4800..])
        };
        let (low, high) = (pitch(48.0), pitch(60.0));
        assert!((high as f32 / low as f32 - 2.0).abs() < 0.1, "{low} {high}");
    }

    #[test]
    fn every_drum_strikes_decays_and_follows_velocity() {
        for (kind, name) in DRUMS.iter().enumerate() {
            let x = play("audio.drum", &[("kind", kind as f64)], 5.0, |b| vec![hit_at(b, 1.0)]);
            let head = rms(&x[..4800]);
            assert!(head > 0.01, "{name} is too quiet: {head}");
            assert!(rms(&x[216_000..]) < head * 0.01, "{name} does not die away");
            let soft = play("audio.drum", &[("kind", kind as f64)], 0.1, |b| vec![hit_at(b, 0.3)]);
            assert!(rms(&soft[..4800]) < head * 0.5, "{name} ignores velocity");
        }
        // a hat is brighter than a kick
        let kick = play("audio.drum", &[("kind", 0.0)], 0.1, |b| vec![hit_at(b, 1.0)]);
        let hat = play("audio.drum", &[("kind", 2.0)], 0.1, |b| vec![hit_at(b, 1.0)]);
        assert!(crossings(&hat[..2400]) > crossings(&kick[..2400]) * 10);
    }

    #[test]
    fn granular_plays_its_input_back_shifted_and_frozen() {
        let tone = |b: usize| -> Vec<f32> { (0..256).map(|k| (((b * 256 + k) as f64 / 48_000.0) * 440.0 * TAU).sin() as f32 * 0.5).collect() };
        let feed = |b: usize| vec![Value::Audio(tone(b)), Value::None];
        let base = play("audio.granular", &[("position", 0.2), ("spray", 0.0)], 2.0, feed);
        assert!(rms(&base[48_000..]) > 0.05, "grains sound");
        let up = play("audio.granular", &[("position", 0.2), ("spray", 0.0), ("pitch", 12.0)], 2.0, feed);
        let ratio = crossings(&up[48_000..]) as f32 / crossings(&base[48_000..]) as f32;
        assert!((ratio - 2.0).abs() < 0.3, "an octave up: {ratio}");
        // frozen from the start the recording stays silent
        let frozen = play("audio.granular", &[("freeze", 1.0)], 1.0, feed);
        assert!(rms(&frozen) < 1e-6);
        assert!(play("audio.granular", &[], 0.5, |_| vec![Value::None, Value::None]).iter().all(|s| *s == 0.0));
    }
}
