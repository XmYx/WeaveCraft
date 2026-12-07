//! Audio nodes: sources, gain and mixing, filters, a delay, level analysis, the poly synth and
//! the audio output. All run on the audio clock, one block per tick, mono.

use craft_audio_dsp::biquad::{Biquad, Coeffs, FilterType};
use craft_audio_dsp::generator::{Oscillator, Waveform};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, ctl, finite, input, pv, set};

const fn place(family: Family) -> Place {
    Place { family, workspace: Workspace::Live, clock: Clock::Audio }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("audio.osc", "Oscillator", place(Family::Audio), "A band-limited oscillator; its frequency follows the freq input when connected.", osc)
            .i("freq", K::Control)
            .i("fm", K::Audio)
            .o("out", K::Audio)
            .c("wave", "Wave", 0, &["Sine", "Square", "Saw", "Triangle"])
            .plog("freq", "Frequency (Hz)", 220.0, 1.0, 20_000.0)
            .p("amp", "Level", 0.5, 0.0, 1.0)
            .p("fm_depth", "FM depth (Hz)", 0.0, 0.0, 5000.0),
    );
    v.push(
        NodeDef::new("audio.noise", "Noise", place(Family::Audio), "White or pink noise.", noise)
            .i("amp", K::Control)
            .o("out", K::Audio)
            .c("color", "Colour", 0, &["White", "Pink"])
            .p("amp", "Level", 0.3, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("audio.gain", "Gain", place(Family::Audio), "Scales a signal; the gain input multiplies the parameter.", gain)
            .i("in", K::Audio)
            .i("gain", K::Control)
            .o("out", K::Audio)
            .p("gain", "Gain", 1.0, 0.0, 4.0),
    );
    v.push(
        NodeDef::new("audio.mix", "Mixer", place(Family::Audio), "Sums four signals, each with its own level.", mix)
            .i("a", K::Audio)
            .i("b", K::Audio)
            .i("c", K::Audio)
            .i("d", K::Audio)
            .o("out", K::Audio)
            .p("a", "Level A", 1.0, 0.0, 2.0)
            .p("b", "Level B", 1.0, 0.0, 2.0)
            .p("c", "Level C", 1.0, 0.0, 2.0)
            .p("d", "Level D", 1.0, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("audio.filter", "Filter", place(Family::Audio), "A resonant filter whose cutoff can be modulated.", filter)
            .i("in", K::Audio)
            .i("cutoff", K::Control)
            .o("out", K::Audio)
            .c("type", "Type", 0, &["Low-pass", "High-pass", "Band-pass", "Notch"])
            .plog("cutoff", "Cutoff (Hz)", 1200.0, 20.0, 20_000.0)
            .plog("q", "Resonance (Q)", 0.707, 0.1, 20.0),
    );
    v.push(
        NodeDef::new("audio.delay", "Echo", place(Family::Audio), "A feedback delay of up to two seconds.", delay)
            .i("in", K::Audio)
            .o("out", K::Audio)
            .p("time", "Time (s)", 0.25, 0.001, 2.0)
            .p("feedback", "Feedback", 0.4, 0.0, 0.95)
            .p("mix", "Mix", 0.35, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("audio.level", "Level", place(Family::Audio), "Follows a signal's loudness (RMS and peak) as control values.", level)
            .i("in", K::Audio)
            .o("rms", K::Control)
            .o("peak", K::Control)
            .p("release", "Release (s)", 0.15, 0.0, 5.0),
    );
    v.push(
        NodeDef::new(
            "audio.out",
            "Audio Out",
            place(Family::Audio),
            "The document's audio output: on every channel, one channel or a pair; several outputs are summed.",
            out,
        )
        .i("in", K::Audio)
        .p("volume", "Volume", 0.8, 0.0, 1.0)
        .c("route", "Channels", 0, &["All", "One", "Pair"])
        .p("channel", "First channel", 1.0, 1.0, 64.0),
    );
    v.push(
        NodeDef::new(
            "midi.synth",
            "Poly Synth",
            place(Family::Midi),
            "A synthesizer of up to sixteen voices played by MIDI notes; each voice also comes out on its own channel.",
            synth,
        )
        .i("midi", K::Midi)
        .o("out", K::Audio)
        .o("voices", K::Audio)
        .c("wave", "Wave", 2, &["Sine", "Square", "Saw", "Triangle"])
        .plog("attack", "Attack (s)", 0.005, 0.001, 5.0)
        .plog("release", "Release (s)", 0.3, 0.005, 10.0)
        .plog("tone", "Tone (Hz)", 3000.0, 50.0, 20_000.0)
        .p("gain", "Gain", 0.3, 0.0, 1.0)
        .p("voices", "Voices", 8.0, 1.0, VOICES as f64),
    );
}

fn wave(i: f64) -> Waveform {
    Waveform::from_index(crate::count(i, 3))
}

// --- oscillator ---

struct Osc(Oscillator);

fn osc(s: &Setup) -> Box<dyn Processor> {
    Box::new(Osc(Oscillator::new(s.seed as u32)))
}

impl Processor for Osc {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let w = wave(pv(p, 0));
        let freq = ctl(i, 0, pv(p, 1));
        let amp = pv(p, 2) as f32;
        let depth = pv(p, 3);
        let fm = input(i, 1).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, s) in buf.iter_mut().enumerate() {
            let m = fm.and_then(|m| m.get(k)).map_or(0.0, |m| f64::from(finite(*m)) * depth);
            *s = finite(self.0.next(w, ((freq + m) / cx.sample_rate) as f32) * amp);
        }
    }
}

// --- noise ---

struct Noise(Oscillator);

fn noise(s: &Setup) -> Box<dyn Processor> {
    Box::new(Noise(Oscillator::new(s.seed as u32 ^ 0x5eed)))
}

impl Processor for Noise {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let w = if pv(p, 0) >= 0.5 { Waveform::PinkNoise } else { Waveform::WhiteNoise };
        let amp = ctl(i, 0, pv(p, 1)).clamp(0.0, 4.0) as f32;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf {
            *s = self.0.next(w, 0.0) * amp;
        }
    }
}

// --- gain and mix ---

struct Gain;

fn gain(_: &Setup) -> Box<dyn Processor> {
    Box::new(Gain)
}

impl Processor for Gain {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let g = (pv(p, 0) * ctl(i, 1, 1.0)).clamp(-16.0, 16.0) as f32;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        if let Some(src) = src {
            for (d, s) in buf.iter_mut().zip(src) {
                *d = finite(*s * g);
            }
        }
    }
}

struct Mix;

fn mix(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mix)
}

impl Processor for Mix {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let srcs: [Option<&[f32]>; 4] = [0, 1, 2, 3].map(|k| input(i, k).audio());
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, src) in srcs.iter().enumerate() {
            let g = pv(p, k) as f32;
            if let Some(src) = src {
                for (d, s) in buf.iter_mut().zip(*src) {
                    *d += finite(*s) * g;
                }
            }
        }
    }
}

// --- filter ---

struct Filter {
    state: Biquad,
}

fn filter(_: &Setup) -> Box<dyn Processor> {
    Box::new(Filter { state: Biquad::new() })
}

impl Processor for Filter {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let kind = match crate::count(pv(p, 0), 3) {
            0 => FilterType::LowPass,
            1 => FilterType::HighPass,
            2 => FilterType::BandPass,
            _ => FilterType::Notch,
        };
        let nyquist = cx.sample_rate * 0.49;
        let cutoff = ctl(i, 1, pv(p, 1)).clamp(10.0, nyquist.max(11.0));
        let c = Coeffs::design(kind, cx.sample_rate, cutoff, pv(p, 2).max(0.05), 0.0);
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        if let Some(src) = src {
            for (d, s) in buf.iter_mut().zip(src) {
                *d = finite(*s);
            }
        }
        self.state.process(&c, buf);
        for s in buf.iter_mut() {
            *s = finite(*s);
        }
    }
}

// --- delay ---

struct Delay {
    line: Vec<f32>,
    at: usize,
}

fn delay(s: &Setup) -> Box<dyn Processor> {
    let len = (s.sample_rate.clamp(8000.0, 384_000.0) * 2.0) as usize + 1;
    Box::new(Delay { line: vec![0.0; len], at: 0 })
}

impl Processor for Delay {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = self.line.len().max(2);
        let d = ((pv(p, 0) * cx.sample_rate) as usize).clamp(1, n - 1);
        let fb = pv(p, 1) as f32;
        let wet = pv(p, 2) as f32;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, out) in buf.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).map_or(0.0, |s| finite(*s));
            let read = (self.at + n - d) % n;
            let y = self.line.get(read).copied().unwrap_or(0.0);
            if let Some(w) = self.line.get_mut(self.at) {
                *w = finite(x + y * fb);
            }
            self.at = (self.at + 1) % n;
            *out = x * (1.0 - wet) + y * wet;
        }
    }
}

// --- level ---

struct Level {
    rms: f64,
    peak: f64,
}

fn level(_: &Setup) -> Box<dyn Processor> {
    Box::new(Level { rms: 0.0, peak: 0.0 })
}

impl Processor for Level {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (mut sum, mut peak, mut n) = (0.0f64, 0.0f64, 0usize);
        if let Some(src) = input(i, 0).audio() {
            for s in src {
                let s = f64::from(finite(*s));
                sum += s * s;
                peak = peak.max(s.abs());
                n += 1;
            }
        }
        let rms = if n > 0 { (sum / n as f64).sqrt() } else { 0.0 };
        let release = pv(p, 0);
        let fall = if release > 0.0 { (-cx.dt / release).exp() } else { 0.0 };
        self.rms = if rms >= self.rms { rms } else { rms + (self.rms - rms) * fall };
        self.peak = if peak >= self.peak { peak } else { peak + (self.peak - peak) * fall };
        set(o, 0, Value::Control(self.rms));
        set(o, 1, Value::Control(self.peak));
    }
}

// --- output ---

struct Out {
    block: Value,
    route: crate::Route,
}

fn out(_: &Setup) -> Box<dyn Processor> {
    Box::new(Out { block: Value::Audio(Vec::new()), route: crate::Route::All })
}

impl Processor for Out {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], _: &mut [Value]) {
        let vol = pv(p, 0) as f32;
        let first = (pv(p, 2).round().clamp(1.0, 64.0) as u16).saturating_sub(1);
        self.route = match crate::count(pv(p, 1), 2) {
            1 => crate::Route::One(first),
            2 => crate::Route::Pair(first),
            _ => crate::Route::All,
        };
        // a multichannel wire plays channel n on device channel n, from the route's first
        if let Some(m) = input(i, 0).multi() {
            let Some(out) = crate::multi_out(std::slice::from_mut(&mut self.block), 0, m.channels, cx.frames) else { return };
            for c in 0..m.channels {
                for (d, s) in out.channel_mut(c).iter_mut().zip(m.channel(c)) {
                    *d = finite(*s * vol).clamp(-1.0, 1.0);
                }
            }
            return;
        }
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(std::slice::from_mut(&mut self.block), 0, cx.frames) else { return };
        if let Some(src) = src {
            for (d, s) in buf.iter_mut().zip(src) {
                *d = finite(*s * vol).clamp(-1.0, 1.0);
            }
        }
    }

    fn tap(&self) -> Option<&Value> {
        Some(&self.block)
    }

    fn route(&self) -> crate::Route {
        self.route
    }
}

// --- poly synth ---

/// The most voices the Poly Synth plays at once.
pub const VOICES: usize = 16;

#[derive(Clone, Copy)]
struct Voice {
    key: u8,
    osc: Oscillator,
    level: f32,
    target: f32,
    velocity: f32,
    low: f32,
    age: u64,
}

struct Synth {
    voices: [Voice; VOICES],
    clock: u64,
}

fn synth(s: &Setup) -> Box<dyn Processor> {
    let v = Voice { key: 0, osc: Oscillator::new(s.seed as u32), level: 0.0, target: 0.0, velocity: 0.0, low: 0.0, age: 0 };
    Box::new(Synth { voices: [v; VOICES], clock: 0 })
}

impl Synth {
    fn note(&mut self, key: u8, velocity: f32, on: bool, poly: usize) {
        self.clock += 1;
        if on {
            // a free voice, else the oldest one, among the first `poly`
            let voices = self.voices.get(..poly.clamp(1, VOICES)).unwrap_or(&self.voices);
            let free = voices.iter().position(|v| v.level < 1e-4 && v.target == 0.0);
            let pick = free.unwrap_or_else(|| voices.iter().enumerate().min_by_key(|(_, v)| v.age).map_or(0, |(k, _)| k));
            if let Some(v) = self.voices.get_mut(pick) {
                v.key = key;
                v.target = 1.0;
                v.velocity = velocity.clamp(0.0, 1.0);
                v.age = self.clock;
            }
        } else {
            for v in self.voices.iter_mut().filter(|v| v.key == key && v.target > 0.0) {
                v.target = 0.0;
            }
        }
    }
}

impl Processor for Synth {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let poly = crate::count(p.get(5).copied().unwrap_or(8.0).round(), VOICES).max(1);
        for n in input(i, 0).notes() {
            self.note(n.key.min(127), if n.velocity.is_finite() { n.velocity } else { 0.0 }, n.on, poly);
        }
        // voices past a lowered polyphony let go
        for v in self.voices.iter_mut().skip(poly) {
            v.target = 0.0;
        }
        let w = wave(pv(p, 0));
        let sr = cx.sample_rate;
        let attack = (1.0 / (pv(p, 1).max(1e-3) * sr)) as f32;
        let release = (1.0 / (pv(p, 2).max(1e-3) * sr)) as f32;
        let tone = (1.0 - (-std::f64::consts::TAU * pv(p, 3).min(sr * 0.45) / sr).exp()) as f32;
        let g = pv(p, 4) as f32;
        let (mix, rest) = o.split_at_mut(1.min(o.len()));
        let Some(buf) = audio_out(mix, 0, cx.frames) else { return };
        let mut each = crate::multi_out(rest, 0, poly, cx.frames);
        for (k, v) in self.voices.iter_mut().enumerate() {
            if v.level < 1e-5 && v.target == 0.0 {
                v.level = 0.0;
                continue;
            }
            let step = (440.0 * 2f64.powf((f64::from(v.key) - 69.0) / 12.0) / sr) as f32;
            let mut own = each.as_mut().map(|m| m.channel_mut(k));
            for (f, s) in buf.iter_mut().enumerate() {
                v.level = if v.target > v.level { (v.level + attack).min(1.0) } else { (v.level - release).max(0.0) };
                let x = v.osc.next(w, step);
                v.low += (x - v.low) * tone;
                let y = finite(v.low * v.level * v.velocity * g);
                *s += y;
                if let Some(d) = own.as_mut().and_then(|c| c.get_mut(f)) {
                    *d = y;
                }
            }
        }
        for s in buf.iter_mut() {
            *s = finite(*s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Note;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn run(p: &mut dyn Processor, params: &[f64], ins: &[&Value], outs: usize) -> Vec<Value> {
        let mut o = vec![Value::None; outs];
        p.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), params, ins, &mut o);
        o
    }

    fn peak(v: &Value) -> f32 {
        v.audio().map_or(0.0, |a| a.iter().fold(0.0, |m, s| m.max(s.abs())))
    }

    #[test]
    fn an_oscillator_sounds_and_a_gain_scales_it() {
        let o = run(&mut *osc(&setup()), &[0.0, 440.0, 0.5, 0.0], &[], 1);
        assert!((peak(&o[0]) - 0.5).abs() < 0.05);
        let g = run(&mut *gain(&setup()), &[0.5], &[&o[0]], 1);
        assert!((peak(&g[0]) - 0.25).abs() < 0.03);
    }

    #[test]
    fn the_synth_plays_a_note_and_releases_it() {
        let mut syn = synth(&setup());
        let params = [2.0, 0.001, 0.01, 8000.0, 0.5];
        let on = Value::Midi(vec![Note { at: 0.0, key: 69, velocity: 1.0, on: true }]);
        let o = run(&mut *syn, &params, &[&on], 1);
        assert!(peak(&o[0]) > 0.1);
        let off = Value::Midi(vec![Note { at: 0.0, key: 69, velocity: 0.0, on: false }]);
        run(&mut *syn, &params, &[&off], 1);
        for _ in 0..10 {
            run(&mut *syn, &params, &[&Value::None], 1);
        }
        let o = run(&mut *syn, &params, &[&Value::None], 1);
        assert!(peak(&o[0]) < 1e-3);
    }

    /// The windowed magnitude of `x` at `hz` (48 kHz).
    fn tone_at(x: &[f32], hz: f64) -> f64 {
        let n = x.len() as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (k, s) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * k as f64 / n).cos();
            let ph = std::f64::consts::TAU * hz * k as f64 / 48_000.0;
            re += f64::from(*s) * w * ph.cos();
            im += f64::from(*s) * w * ph.sin();
        }
        (re * re + im * im).sqrt()
    }

    #[test]
    fn the_synth_holds_a_chord_on_separate_voices() {
        let mut syn = synth(&setup());
        let params = [0.0, 0.001, 0.05, 8000.0, 0.5];
        let chord = Value::Midi(vec![Note { at: 0.0, key: 60, velocity: 1.0, on: true }, Note { at: 0.0, key: 67, velocity: 1.0, on: true }]);
        let mut x = Vec::new();
        for k in 0..8 {
            let o = run(&mut *syn, &params, &[if k == 0 { &chord } else { &Value::None }], 1);
            x.extend_from_slice(o[0].audio().unwrap());
        }
        let (c, g, other) = (tone_at(&x, 261.63), tone_at(&x, 392.0), tone_at(&x, 330.0));
        assert!(c > other * 10.0 && g > other * 10.0, "both notes sound at once: {c} {g} {other}");
    }

    #[test]
    fn each_voice_comes_out_on_its_own_channel_and_polyphony_steals() {
        let mut syn = synth(&setup());
        let chord = Value::Midi(vec![Note { at: 0.0, key: 60, velocity: 1.0, on: true }, Note { at: 0.0, key: 67, velocity: 1.0, on: true }]);
        let o = run(&mut *syn, &[0.0, 0.001, 0.05, 8000.0, 0.5, 4.0], &[&chord], 2);
        let voices = &o[1];
        assert_eq!(voices.channels(), 4, "one channel per voice");
        let loud: Vec<bool> = (0..4).map(|c| voices.channel(c).unwrap().iter().any(|s| s.abs() > 0.01)).collect();
        assert_eq!(loud, vec![true, true, false, false], "two notes, two voices");
        // with one voice the second note takes the first's place
        let mut mono = synth(&setup());
        let o = run(&mut *mono, &[0.0, 0.001, 0.05, 8000.0, 0.5, 1.0], &[&chord], 2);
        assert_eq!(o[1].channels(), 1);
    }

    #[test]
    fn level_follows_loudness() {
        let block = Value::Audio(vec![0.5; 256]);
        let o = run(&mut *level(&setup()), &[0.1], &[&block], 2);
        assert!((o[0].control().unwrap() - 0.5).abs() < 1e-6);
        assert!((o[1].control().unwrap() - 0.5).abs() < 1e-6);
    }
}
