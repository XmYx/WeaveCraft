//! Procedural sound nodes on the audio clock: modal impacts, footsteps, whooshes, engines, debris,
//! wind, rain, fire and water.
//!
//! Impacts and debris are modal synthesis (a bank of decaying sinusoids whose frequency ratios and
//! decay come from the material, the method in van den Doel's and Cook's published work); the
//! engine is a train of firing pulses through a body resonance; water is a stream of resonating
//! bubbles whose pitch rises as they close (Minnaert's bubble); the others shape filtered noise.
//! Triggers come in as events, so a physics contact, a sequencer or an OSC message can play them.
//! Every voice lives in a fixed pool made when the node is built, so nothing allocates on the
//! audio clock.

use craft_audio_dsp::biquad::{Biquad, Coeffs, FilterType};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::control::is_trigger;
use crate::{Cx, Family, NodeDef, Place, Processor, Rng, Setup, Value, audio_out, count, ctl, finite, input, pv};

const fn place() -> Place {
    Place { family: Family::Foley, workspace: Workspace::Foley, clock: Clock::Audio }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("foley.impact", "Impact", place(), "A struck object of wood, metal, glass or stone; each trigger hits it as hard as its value.", impact)
            .i("trigger", K::Events)
            .o("out", K::Audio)
            .c("material", "Material", 0, &["Wood", "Metal", "Glass", "Stone"])
            .plog("pitch", "Size (Hz)", 400.0, 30.0, 8000.0)
            .plog("decay", "Ring time", 1.0, 0.05, 20.0)
            .p("brightness", "Brightness", 0.5, 0.0, 1.0)
            .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("foley.footstep", "Footsteps", place(), "Heel-and-toe steps on a surface, one per trigger.", footstep)
            .i("trigger", K::Events)
            .o("out", K::Audio)
            .c("surface", "Surface", 0, &["Gravel", "Wood", "Snow", "Concrete"])
            .p("weight", "Weight", 0.6, 0.0, 1.0)
            .p("gain", "Gain", 0.7, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("foley.wind", "Wind", place(), "Wind with gusts.", wind)
            .i("strength", K::Control)
            .o("out", K::Audio)
            .p("strength", "Strength", 0.5, 0.0, 1.0)
            .p("gusts", "Gustiness", 0.5, 0.0, 1.0)
            .plog("pitch", "Pitch (Hz)", 500.0, 80.0, 4000.0)
            .p("gain", "Gain", 0.5, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("foley.rain", "Rain", place(), "Raindrops over a soft hiss.", rain)
            .i("density", K::Control)
            .o("out", K::Audio)
            .plog("density", "Drops per second", 60.0, 1.0, 5000.0)
            .p("hiss", "Hiss", 0.15, 0.0, 1.0)
            .p("gain", "Gain", 0.5, 0.0, 2.0),
    );
    v.push(
        NodeDef::new(
            "foley.whoosh",
            "Whoosh",
            place(),
            "Air rushing past: each trigger is one pass, as strong as its value; the speed input sweeps it by hand.",
            whoosh,
        )
        .i("trigger", K::Events)
        .i("speed", K::Control)
        .o("out", K::Audio)
        .p("length", "Pass length (s)", 0.6, 0.05, 5.0)
        .p("peak", "Closest at", 0.6, 0.05, 0.95)
        .plog("pitch", "Pitch (Hz)", 900.0, 100.0, 8000.0)
        .p("sweep", "Sweep", 0.6, 0.0, 1.0)
        .p("whistle", "Whistle", 0.15, 0.0, 1.0)
        .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
    v.push(
        NodeDef::new(
            "foley.engine",
            "Engine",
            place(),
            "A combustion engine: firing pulses at its revs through the body's resonance; load makes it bark.",
            engine,
        )
        .i("rpm", K::Control)
        .i("load", K::Control)
        .o("out", K::Audio)
        .c("cylinders", "Cylinders", 2, &["1", "2", "4", "6", "8"])
        .plog("rpm", "Revs per minute", 1500.0, 300.0, 12_000.0)
        .p("load", "Load", 0.5, 0.0, 1.0)
        .p("rough", "Roughness", 0.3, 0.0, 1.0)
        .plog("body", "Body (Hz)", 140.0, 40.0, 1200.0)
        .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
    v.push(
        NodeDef::new(
            "foley.debris",
            "Debris",
            place(),
            "A scatter of small pieces: each trigger breaks loose a shower that thins out; each hit on the pieces input is one more piece.",
            debris,
        )
        .i("trigger", K::Events)
        .i("pieces", K::Events)
        .o("out", K::Audio)
        .c("material", "Material", 0, &["Stone", "Wood", "Glass", "Metal"])
        .p("count", "Pieces per trigger", 24.0, 1.0, 200.0)
        .p("spread", "Spread (s)", 0.8, 0.05, 5.0)
        .plog("size", "Size (Hz)", 2500.0, 200.0, 10_000.0)
        .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("foley.fire", "Fire", place(), "A fire: a low roar with crackles and the odd pop.", fire)
            .i("intensity", K::Control)
            .o("out", K::Audio)
            .p("intensity", "Intensity", 0.5, 0.0, 1.0)
            .p("crackle", "Crackles per second", 12.0, 0.0, 200.0)
            .p("roar", "Roar", 0.5, 0.0, 1.0)
            .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
    v.push(
        NodeDef::new("foley.water", "Water", place(), "Running water: a stream of bubbles over a wash; flow sets how many.", water)
            .i("flow", K::Control)
            .o("out", K::Audio)
            .p("flow", "Flow", 0.5, 0.0, 1.0)
            .plog("size", "Bubble pitch (Hz)", 700.0, 100.0, 4000.0)
            .p("wash", "Wash", 0.3, 0.0, 1.0)
            .p("gain", "Gain", 0.6, 0.0, 2.0),
    );
}

// --- impact ---

/// Mode frequency ratios, amplitudes and decay time (seconds) per material.
type Material = (&'static [f32], &'static [f32], f32);

const MATERIALS: [Material; 4] = [
    (&[1.0, 2.57, 4.12, 5.95, 8.1], &[1.0, 0.6, 0.35, 0.2, 0.1], 0.09),
    (&[1.0, 2.76, 5.40, 8.93, 13.34, 18.64], &[1.0, 0.8, 0.6, 0.45, 0.3, 0.2], 1.6),
    (&[1.0, 2.32, 4.25, 6.63, 9.38], &[1.0, 0.7, 0.5, 0.3, 0.2], 0.7),
    (&[1.0, 1.93, 3.41, 5.12], &[1.0, 0.4, 0.25, 0.15], 0.04),
];

const MODES: usize = 6;

struct Impact {
    phase: [f32; MODES],
    amp: [f32; MODES],
    click: f32,
    low: f32,
    rng: Rng,
}

fn impact(s: &Setup) -> Box<dyn Processor> {
    Box::new(Impact { phase: [0.0; MODES], amp: [0.0; MODES], click: 0.0, low: 0.0, rng: Rng::new(s.seed ^ 0x1a) })
}

impl Processor for Impact {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (ratios, weights, ring) = MATERIALS.get(count(pv(p, 0), 3)).copied().unwrap_or(MATERIALS[0]);
        let base = pv(p, 1) as f32;
        let decay_scale = pv(p, 2) as f32;
        let bright = pv(p, 3) as f32;
        let gain = pv(p, 4) as f32;
        let sr = cx.sample_rate as f32;
        for e in input(i, 0).events().iter().filter(|e| is_trigger(e)).take(16) {
            let v = e.value.min(1.0) as f32;
            for (k, (a, w)) in self.amp.iter_mut().zip(weights).enumerate() {
                // harder hits excite the upper modes more
                let tilt = (bright * 0.5 + v * 0.5).powf(k as f32 * 0.5);
                *a = (*a + w * v * tilt).min(4.0);
            }
            self.click = self.click.max(v);
        }
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, ((ratio, ph), a)) in ratios.iter().zip(self.phase.iter_mut()).zip(self.amp.iter_mut()).enumerate() {
            let f = base * ratio;
            if f >= sr * 0.45 || *a < 1e-6 {
                *a = if f >= sr * 0.45 { 0.0 } else { *a };
                continue;
            }
            let step = f / sr;
            // higher modes die faster
            let t60 = (ring * decay_scale / (1.0 + k as f32 * 0.6)).max(1e-3);
            let fall = (-6.9 / (t60 * sr)).exp();
            for s in buf.iter_mut() {
                *s += (*ph * std::f32::consts::TAU).sin() * *a;
                *ph = (*ph + step).fract();
                *a *= fall;
            }
        }
        // the contact click: a few milliseconds of filtered noise
        let click_fall = (-1.0 / (0.002 * sr)).exp();
        let lp = 0.2 + 0.7 * bright;
        for s in buf.iter_mut() {
            if self.click > 1e-5 {
                self.low += (self.rng.signed() as f32 - self.low) * lp;
                *s += self.low * self.click * 0.5;
                self.click *= click_fall;
            }
            *s = finite(*s * gain * 0.4).clamp(-1.0, 1.0);
        }
    }
}

// --- footsteps ---

/// One noise burst in progress.
#[derive(Clone, Copy)]
struct Burst {
    delay: usize,
    level: f32,
    fall: f32,
}

struct Footstep {
    bursts: Vec<Burst>,
    filter: Biquad,
    rng: Rng,
}

fn footstep(s: &Setup) -> Box<dyn Processor> {
    Box::new(Footstep { bursts: Vec::new(), filter: Biquad::new(), rng: Rng::new(s.seed ^ 0xf007) })
}

impl Processor for Footstep {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let surface = count(pv(p, 0), 3);
        let (weight, gain) = (pv(p, 1) as f32, pv(p, 2) as f32);
        let sr = cx.sample_rate as f32;
        // (centre Hz, Q, burst length s, grain density)
        let (f, q, len, grain) = match surface {
            0 => (2500.0, 0.7, 0.09, 0.35),
            1 => (420.0, 2.0, 0.05, 1.0),
            2 => (1200.0, 0.5, 0.16, 0.8),
            _ => (900.0, 1.2, 0.035, 1.0),
        };
        for e in input(i, 0).events().iter().filter(|e| is_trigger(e)).take(8) {
            if self.bursts.len() < 32 {
                let v = e.value.min(1.0) as f32 * (0.5 + 0.5 * weight);
                let fall = (-6.9 / (len * sr)).exp();
                self.bursts.push(Burst { delay: 0, level: v, fall });
                // the toe, a moment after the heel
                self.bursts.push(Burst { delay: (0.06 * sr) as usize, level: v * 0.6, fall });
            }
        }
        let centre = (f * f64::from(0.8 + 0.4 * weight)).min(cx.sample_rate * 0.45);
        let c = Coeffs::design(FilterType::BandPass, cx.sample_rate, centre, q, 0.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            let mut x = 0.0;
            for b in self.bursts.iter_mut() {
                if b.delay > 0 {
                    b.delay -= 1;
                    continue;
                }
                // gravel crunches: noise in sparse grains
                let n = self.rng.signed() as f32;
                let g = if self.rng.unit() < grain { 1.0 } else { 0.15 };
                x += n * g * b.level;
                b.level *= b.fall;
            }
            *s = x;
        }
        self.bursts.retain(|b| b.delay > 0 || b.level > 1e-4);
        self.filter.process(&c, buf);
        for s in buf.iter_mut() {
            *s = finite(*s * gain * 2.0).clamp(-1.0, 1.0);
        }
    }
}

// --- wind ---

struct Wind {
    rng: Rng,
    gust: f32,
    gust_target: f32,
    pink: [f32; 3],
    filter: Biquad,
}

fn wind(s: &Setup) -> Box<dyn Processor> {
    Box::new(Wind { rng: Rng::new(s.seed ^ 0x3d), gust: 0.5, gust_target: 0.5, pink: [0.0; 3], filter: Biquad::new() })
}

impl Processor for Wind {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let strength = ctl(i, 0, pv(p, 0)).clamp(0.0, 2.0) as f32;
        let (gusts, pitch, gain) = (pv(p, 1) as f32, pv(p, 2), pv(p, 3) as f32);
        // a slow random walk for the gusts, retargeted a few times a second
        if self.rng.unit() < cx.dt * 2.0 {
            self.gust_target = self.rng.unit() as f32;
        }
        let k = (cx.dt as f32 * 1.5).clamp(0.0, 1.0);
        self.gust += (self.gust_target - self.gust) * k;
        let level = strength * (1.0 - gusts + gusts * self.gust);
        let centre = (pitch * f64::from(0.6 + 0.8 * self.gust * gusts + 0.4 * strength)).min(cx.sample_rate * 0.45);
        let c = Coeffs::design(FilterType::BandPass, cx.sample_rate, centre, 1.2, 0.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            // a cheap pink-ish noise: three one-pole stages
            let w = self.rng.signed() as f32;
            self.pink[0] = 0.997 * self.pink[0] + 0.029 * w;
            self.pink[1] = 0.985 * self.pink[1] + 0.032 * w;
            self.pink[2] = 0.950 * self.pink[2] + 0.048 * w;
            *s = (self.pink.iter().sum::<f32>() + w * 0.02) * 3.0;
        }
        self.filter.process(&c, buf);
        for s in buf.iter_mut() {
            *s = finite(*s * level * gain * 2.0).clamp(-1.0, 1.0);
        }
    }
}

// --- rain ---

#[derive(Clone, Copy)]
struct Droplet {
    phase: f32,
    step: f32,
    level: f32,
    fall: f32,
}

struct Rain {
    drops: Vec<Droplet>,
    rng: Rng,
    hiss: Biquad,
}

fn rain(s: &Setup) -> Box<dyn Processor> {
    Box::new(Rain { drops: Vec::new(), rng: Rng::new(s.seed ^ 0x4a1), hiss: Biquad::new() })
}

impl Processor for Rain {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let density = ctl(i, 0, pv(p, 0)).clamp(0.0, 5000.0);
        let (hiss, gain) = (pv(p, 1) as f32, pv(p, 2) as f32);
        let sr = cx.sample_rate as f32;
        let chance = density / cx.sample_rate.max(1.0);
        let c = Coeffs::design(FilterType::HighPass, cx.sample_rate, 3000.0_f64.min(cx.sample_rate * 0.4), 0.7, 0.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            *s = self.rng.signed() as f32 * hiss * 0.3;
        }
        self.hiss.process(&c, buf);
        for s in buf.iter_mut() {
            if self.rng.unit() < chance && self.drops.len() < 64 {
                let f = 1500.0 + 4500.0 * self.rng.unit() as f32;
                self.drops.push(Droplet {
                    phase: 0.0,
                    step: f.min(sr * 0.45) / sr,
                    level: 0.1 + 0.4 * self.rng.unit() as f32,
                    fall: (-6.9 / (0.012 * sr)).exp(),
                });
            }
            for d in self.drops.iter_mut() {
                *s += (d.phase * std::f32::consts::TAU).sin() * d.level;
                d.phase = (d.phase + d.step).fract();
                // drops rise in pitch as their bubble closes
                d.step *= 1.0002;
                d.level *= d.fall;
            }
            *s = finite(*s * gain).clamp(-1.0, 1.0);
        }
        self.drops.retain(|d| d.level > 1e-4 && d.step < 0.45);
    }
}

// --- whoosh ---

/// Samples between filter updates in the swept models.
const SWEEP_STEP: usize = 32;

struct Whoosh {
    rng: Rng,
    /// Seconds into the current pass, or negative when none is running.
    at: f64,
    strength: f32,
    pink: [f32; 3],
    body: Biquad,
    tone: Biquad,
}

fn whoosh(s: &Setup) -> Box<dyn Processor> {
    Box::new(Whoosh { rng: Rng::new(s.seed ^ 0x5005), at: -1.0, strength: 0.0, pink: [0.0; 3], body: Biquad::new(), tone: Biquad::new() })
}

/// How close a pass is at `x` (0..1 of its length), peaking at `peak`: 0 far away, 1 closest.
fn pass_shape(x: f64, peak: f64) -> f64 {
    if !(0.0..=1.0).contains(&x) {
        return 0.0;
    }
    let peak = peak.clamp(0.05, 0.95);
    let y = if x < peak { x / peak } else { (1.0 - x) / (1.0 - peak) };
    y * y
}

impl Processor for Whoosh {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (length, peak, pitch) = (pv(p, 0).max(0.05), pv(p, 1), pv(p, 2));
        let (sweep, whistle, gain) = (pv(p, 3), pv(p, 4) as f32, pv(p, 5) as f32);
        if let Some(e) = input(i, 0).events().iter().rev().find(|e| is_trigger(e)) {
            self.at = 0.0;
            self.strength = e.value.min(1.0) as f32;
        }
        let held = input(i, 1).control().map_or(0.0, |v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
        let sr = cx.sample_rate.max(1.0);
        let top = sr * 0.45;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for chunk in buf.chunks_mut(SWEEP_STEP) {
            let pass = if self.at >= 0.0 { pass_shape(self.at / length, peak) * f64::from(self.strength) } else { 0.0 };
            let near = pass.max(held);
            // closer is louder and higher; a pass falls in pitch once it has gone by
            let gone = if self.at >= 0.0 && self.at / length > peak { 1.0 - 0.5 * sweep } else { 1.0 };
            let centre = (pitch * (0.4 + 1.2 * near * sweep + (1.0 - sweep)) * gone).clamp(40.0, top);
            let cb = Coeffs::design(FilterType::BandPass, sr, centre, 0.8, 0.0);
            let ct = Coeffs::design(FilterType::BandPass, sr, (centre * 1.5).min(top), 12.0, 0.0);
            let level = (near * near.sqrt()) as f32;
            for s in chunk.iter_mut() {
                let w = self.rng.signed() as f32;
                self.pink[0] = 0.997 * self.pink[0] + 0.029 * w;
                self.pink[1] = 0.985 * self.pink[1] + 0.032 * w;
                self.pink[2] = 0.950 * self.pink[2] + 0.048 * w;
                let n = self.pink.iter().sum::<f32>() * 2.0 + w * 0.2;
                let air = self.body.tick(&cb, f64::from(n)) as f32;
                let tone = self.tone.tick(&ct, f64::from(n)) as f32;
                *s = finite((air + tone * whistle * 4.0) * level * gain * 2.0).clamp(-1.0, 1.0);
            }
            if self.at >= 0.0 {
                self.at += chunk.len() as f64 / sr;
                if self.at > length {
                    self.at = -1.0;
                }
            }
        }
    }
}

// --- engine ---

struct Engine {
    rng: Rng,
    phase: f64,
    pulse: f32,
    pulse_fall: f32,
    rpm: f64,
    body: Biquad,
    intake: Biquad,
}

fn engine(s: &Setup) -> Box<dyn Processor> {
    Box::new(Engine { rng: Rng::new(s.seed ^ 0xe9), phase: 0.0, pulse: 0.0, pulse_fall: 0.0, rpm: 0.0, body: Biquad::new(), intake: Biquad::new() })
}

const CYLINDERS: [f64; 5] = [1.0, 2.0, 4.0, 6.0, 8.0];

impl Processor for Engine {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let cylinders = CYLINDERS.get(count(pv(p, 0), 4)).copied().unwrap_or(4.0);
        let target = ctl(i, 0, pv(p, 1));
        let target = if target.is_finite() { target.clamp(0.0, 20_000.0) } else { 0.0 };
        let load = ctl(i, 1, pv(p, 2));
        let load = if load.is_finite() { load.clamp(0.0, 1.0) as f32 } else { 0.0 };
        let (rough, body, gain) = (pv(p, 3) as f32, pv(p, 4), pv(p, 5) as f32);
        let sr = cx.sample_rate.max(1.0);
        // a flywheel: the revs follow their target over a fraction of a second
        let k = (cx.dt * 6.0).clamp(0.0, 1.0);
        self.rpm += (target - self.rpm) * k;
        // a four-stroke cylinder fires every second turn
        let fires = self.rpm / 60.0 * cylinders / 2.0;
        let step = (fires / sr).min(0.5);
        let cb = Coeffs::design(FilterType::LowPass, sr, body.min(sr * 0.45), 3.0 + f64::from(load) * 3.0, 0.0);
        let ci = Coeffs::design(FilterType::BandPass, sr, (body * 6.0).min(sr * 0.45), 1.0, 0.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            self.phase += step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                // each firing a little different: rough engines misfire and lope
                let jitter = 1.0 - rough * self.rng.unit() as f32 * 0.8;
                self.pulse = (0.4 + 0.6 * load) * jitter;
                let ms = 6.0 - 4.0 * load;
                self.pulse_fall = (-1.0 / (ms * 0.001 * sr as f32)).exp();
                self.phase += f64::from(rough) * 0.15 * self.rng.signed() * step.min(0.1);
            }
            let x = self.pulse;
            self.pulse *= self.pulse_fall;
            let thump = self.body.tick(&cb, f64::from(x)) as f32;
            let hiss = self.intake.tick(&ci, self.rng.signed() * f64::from(x)) as f32;
            let y = thump * 2.0 + hiss * (0.3 + load);
            *s = finite((y * (1.0 + load)).tanh() * gain).clamp(-1.0, 1.0);
        }
    }
}

// --- debris ---

/// The most pieces sounding at once.
const PIECES: usize = 48;

/// One piece: two decaying modes.
#[derive(Clone, Copy, Default)]
struct Piece {
    phase: [f32; 2],
    step: [f32; 2],
    amp: [f32; 2],
    fall: [f32; 2],
}

struct Debris {
    rng: Rng,
    pieces: [Piece; PIECES],
    next: usize,
    /// Pieces of the current shower still to fall.
    left: f64,
    /// Seconds since the shower started.
    at: f64,
    strength: f32,
}

fn debris(s: &Setup) -> Box<dyn Processor> {
    Box::new(Debris { rng: Rng::new(s.seed ^ 0xdeb), pieces: [Piece::default(); PIECES], next: 0, left: 0.0, at: 0.0, strength: 0.0 })
}

impl Debris {
    fn spawn(&mut self, material: usize, size: f32, level: f32, sr: f32) {
        let (ratios, _, ring) = MATERIALS_BY_DEBRIS.get(material).copied().unwrap_or(MATERIALS_BY_DEBRIS[0]);
        let f = size * (0.5 + 1.5 * self.rng.unit() as f32);
        let level = level * (0.3 + 0.7 * self.rng.unit() as f32);
        let t60 = (ring * (0.3 + 0.7 * self.rng.unit() as f32)).max(0.005);
        let mut piece = Piece::default();
        for k in 0..2 {
            let fk = f * ratios.get(k).copied().unwrap_or(1.0);
            if fk < sr * 0.45 {
                piece.step[k] = fk / sr;
                piece.amp[k] = level / (1.0 + k as f32);
                piece.fall[k] = (-6.9 / (t60 / (1.0 + k as f32) * sr)).exp();
            }
        }
        if let Some(slot) = self.pieces.get_mut(self.next) {
            *slot = piece;
        }
        self.next = (self.next + 1) % PIECES;
    }
}

/// Debris materials in the order of its choice: Stone, Wood, Glass, Metal (indexes into the
/// impact materials, with shorter rings for small pieces).
const MATERIALS_BY_DEBRIS: [Material; 4] =
    [(&[1.0, 1.93], &[1.0, 0.4], 0.03), (&[1.0, 2.57], &[1.0, 0.6], 0.05), (&[1.0, 2.32], &[1.0, 0.7], 0.25), (&[1.0, 2.76], &[1.0, 0.8], 0.45)];

impl Processor for Debris {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let material = count(pv(p, 0), 3);
        let (n, spread, size, gain) = (pv(p, 1).clamp(1.0, 200.0), pv(p, 2).max(0.05), pv(p, 3) as f32, pv(p, 4) as f32);
        let sr = cx.sample_rate.max(1.0) as f32;
        if let Some(e) = input(i, 0).events().iter().rev().find(|e| is_trigger(e)) {
            self.left = n;
            self.at = 0.0;
            self.strength = e.value.min(1.0) as f32;
        }
        for e in input(i, 1).events().iter().filter(|e| is_trigger(e)).take(16) {
            self.spawn(material, size, e.value.min(1.0) as f32, sr);
        }
        // a shower thins out: the rate falls away over the spread, and the pieces left fall in it
        let tau = spread / 3.0;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            if self.left >= 1.0 {
                let rate = n / tau * (-self.at / tau).exp();
                if self.at > spread {
                    self.left = 0.0;
                } else if self.rng.unit() < rate / f64::from(sr) {
                    self.left -= 1.0;
                    let level = self.strength * (0.4 + 0.6 * (-self.at / tau).exp() as f32);
                    self.spawn(material, size, level, sr);
                }
                self.at += 1.0 / f64::from(sr);
            }
            let mut x = 0.0;
            for piece in self.pieces.iter_mut() {
                for k in 0..2 {
                    if piece.amp[k] > 1e-5 {
                        x += (piece.phase[k] * std::f32::consts::TAU).sin() * piece.amp[k];
                        piece.phase[k] = (piece.phase[k] + piece.step[k]).fract();
                        piece.amp[k] *= piece.fall[k];
                    }
                }
            }
            *s = finite(x * gain * 0.5).clamp(-1.0, 1.0);
        }
    }
}

// --- fire ---

struct Fire {
    rng: Rng,
    roar: Biquad,
    crack: Biquad,
    flutter: f32,
    flutter_target: f32,
    click: f32,
    click_fall: f32,
    pop: f32,
    pop_phase: f32,
    pop_step: f32,
}

fn fire(s: &Setup) -> Box<dyn Processor> {
    Box::new(Fire {
        rng: Rng::new(s.seed ^ 0xf1e),
        roar: Biquad::new(),
        crack: Biquad::new(),
        flutter: 0.5,
        flutter_target: 0.5,
        click: 0.0,
        click_fall: 0.0,
        pop: 0.0,
        pop_phase: 0.0,
        pop_step: 0.0,
    })
}

impl Processor for Fire {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let intensity = ctl(i, 0, pv(p, 0));
        let intensity = if intensity.is_finite() { intensity.clamp(0.0, 1.0) as f32 } else { 0.0 };
        let (crackles, roar, gain) = (pv(p, 1).max(0.0), pv(p, 2) as f32, pv(p, 3) as f32);
        let sr = cx.sample_rate.max(1.0);
        if self.rng.unit() < cx.dt * 4.0 {
            self.flutter_target = self.rng.unit() as f32;
        }
        self.flutter += (self.flutter_target - self.flutter) * (cx.dt as f32 * 3.0).clamp(0.0, 1.0);
        let cr = Coeffs::design(FilterType::LowPass, sr, (180.0 + 300.0 * f64::from(intensity)).min(sr * 0.45), 0.9, 0.0);
        let cc = Coeffs::design(FilterType::HighPass, sr, 1500.0_f64.min(sr * 0.4), 0.7, 0.0);
        let chance = crackles * f64::from(0.3 + intensity) / sr;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            let n = self.rng.signed();
            let body = self.roar.tick(&cr, n) as f32 * roar * intensity * (0.6 + 0.8 * self.flutter) * 3.0;
            if self.rng.unit() < chance {
                self.click = (0.2 + 0.8 * self.rng.unit() as f32) * (0.5 + intensity);
                let ms = 0.4 + 2.0 * self.rng.unit() as f32;
                self.click_fall = (-1.0 / (ms * 0.001 * sr as f32)).exp();
                // one crackle in twelve is a pop: a short low knock as a pocket of sap bursts
                if self.rng.unit() < 1.0 / 12.0 {
                    self.pop = self.click;
                    self.pop_step = ((120.0 + 200.0 * self.rng.unit()) / sr) as f32;
                }
            }
            let crack = self.crack.tick(&cc, n * f64::from(self.click)) as f32;
            self.click *= self.click_fall;
            let knock = (self.pop_phase * std::f32::consts::TAU).sin() * self.pop;
            self.pop_phase = (self.pop_phase + self.pop_step).fract();
            self.pop *= 0.9985;
            *s = finite((body + crack * 1.5 + knock * 0.6) * gain).clamp(-1.0, 1.0);
        }
    }
}

// --- water ---

/// The most bubbles sounding at once.
const BUBBLES: usize = 40;

#[derive(Clone, Copy, Default)]
struct Bubble {
    phase: f32,
    step: f32,
    level: f32,
    fall: f32,
    rise: f32,
}

struct Water {
    rng: Rng,
    bubbles: [Bubble; BUBBLES],
    next: usize,
    wash: Biquad,
}

fn water(s: &Setup) -> Box<dyn Processor> {
    Box::new(Water { rng: Rng::new(s.seed ^ 0x3a7e), bubbles: [Bubble::default(); BUBBLES], next: 0, wash: Biquad::new() })
}

impl Processor for Water {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let flow = ctl(i, 0, pv(p, 0));
        let flow = if flow.is_finite() { flow.clamp(0.0, 1.0) } else { 0.0 };
        let (size, wash, gain) = (pv(p, 1), pv(p, 2) as f32, pv(p, 3) as f32);
        let sr = cx.sample_rate.max(1.0);
        // from a trickle of a few bubbles a second to a few hundred
        let chance = (2.0 + 400.0 * flow * flow) / sr;
        let cw = Coeffs::design(FilterType::BandPass, sr, (size * 2.0).min(sr * 0.45), 0.5, 0.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf.iter_mut() {
            if self.rng.unit() < chance {
                // smaller bubbles ring higher and shorter
                let r = self.rng.unit();
                let f = (size * (0.5 + 2.0 * r * r)).min(sr * 0.4);
                let ms = 60.0 - 45.0 * r;
                if let Some(b) = self.bubbles.get_mut(self.next) {
                    *b = Bubble {
                        phase: 0.0,
                        step: (f / sr) as f32,
                        level: (0.15 + 0.35 * self.rng.unit()) as f32,
                        fall: (-6.9 / (ms * 0.001 * sr)).exp() as f32,
                        rise: (1.0 + 0.4 / (ms * 0.001 * sr)) as f32,
                    };
                }
                self.next = (self.next + 1) % BUBBLES;
            }
            let mut x = self.wash.tick(&cw, self.rng.signed()) as f32 * wash * (0.2 + flow as f32) * 0.8;
            for b in self.bubbles.iter_mut() {
                if b.level > 1e-4 && b.step < 0.45 {
                    x += (b.phase * std::f32::consts::TAU).sin() * b.level;
                    b.phase = (b.phase + b.step).fract();
                    b.step *= b.rise;
                    b.level *= b.fall;
                }
            }
            *s = finite(x * gain).clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Event;

    fn render(mut p: Box<dyn Processor>, params: &[f64], trig: bool, blocks: usize) -> Vec<f32> {
        let mut all = Vec::new();
        let hit = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        for b in 0..blocks {
            let mut o = vec![Value::None];
            let ins: Vec<&Value> = vec![if trig && b == 0 { &hit } else { &crate::NONE }];
            p.process(&Cx::at(b as f64 * 256.0 / 48_000.0, 256.0 / 48_000.0, 256), params, &ins, &mut o);
            all.extend_from_slice(o[0].audio().unwrap_or(&[]));
        }
        all
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn s() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 5 }
    }

    #[test]
    fn metal_rings_longer_than_wood() {
        let wood = render(impact(&s()), &[0.0, 400.0, 1.0, 0.5, 0.6], true, 100);
        let metal = render(impact(&s()), &[1.0, 400.0, 1.0, 0.5, 0.6], true, 100);
        assert!(rms(&wood[..2048]) > 0.01);
        let tail = 80 * 256..100 * 256;
        assert!(rms(&metal[tail.clone()]) > rms(&wood[tail]) * 10.0);
    }

    #[test]
    fn noise_sources_make_sound_and_footsteps_stop() {
        assert!(rms(&render(wind(&s()), &[0.5, 0.5, 500.0, 0.5], false, 40)) > 0.001);
        assert!(rms(&render(rain(&s()), &[200.0, 0.2, 0.5], false, 40)) > 0.001);
        let steps = render(footstep(&s()), &[0.0, 0.6, 0.7], true, 60);
        assert!(rms(&steps[..4096]) > 0.001);
        assert!(rms(&steps[50 * 256..]) < 1e-4);
    }

    /// Renders `blocks` blocks with `inputs(block)` as the inputs.
    fn render_with(mut p: Box<dyn Processor>, params: &[f64], blocks: usize, inputs: impl Fn(usize) -> Vec<Value>) -> Vec<f32> {
        let mut all = Vec::new();
        for b in 0..blocks {
            let mut o = vec![Value::None];
            let held = inputs(b);
            let ins: Vec<&Value> = held.iter().collect();
            p.process(&Cx::at(b as f64 * 256.0 / 48_000.0, 256.0 / 48_000.0, 256), params, &ins, &mut o);
            all.extend_from_slice(o[0].audio().unwrap_or(&[]));
        }
        all
    }

    #[test]
    fn a_whoosh_passes_and_is_gone() {
        // a 0.5 s pass: loud in the middle, silent a second later
        let out = render(whoosh(&s()), &[0.5, 0.6, 900.0, 0.6, 0.2, 0.6], true, 300);
        let middle = rms(&out[40 * 256..80 * 256]);
        assert!(middle > 0.005, "{middle}");
        assert!(rms(&out[200 * 256..]) < middle * 0.01);
        // held by the speed input instead, it keeps sounding
        let held = render_with(whoosh(&s()), &[0.5, 0.6, 900.0, 0.6, 0.2, 0.6], 200, |_| vec![Value::None, Value::Control(0.8)]);
        assert!(rms(&held[150 * 256..]) > 0.005);
    }

    #[test]
    fn an_engine_idles_at_its_revs_and_barks_under_load() {
        let at = |rpm: f64, load: f64| render_with(engine(&s()), &[2.0, rpm, load, 0.0, 140.0, 0.6], 200, |_| vec![Value::None, Value::None]);
        let stopped = render_with(engine(&s()), &[2.0, 1500.0, 0.5, 0.0, 140.0, 0.6], 200, |_| vec![Value::Control(0.0), Value::None]);
        let running = at(1500.0, 0.2);
        assert!(rms(&running[100 * 256..]) > 0.01);
        assert!(rms(&stopped[100 * 256..]) < rms(&running[100 * 256..]) * 0.1, "no revs, no firing");
        assert!(rms(&at(1500.0, 1.0)[100 * 256..]) > rms(&running[100 * 256..]), "load is louder");
    }

    #[test]
    fn debris_showers_then_settles_and_each_piece_sounds() {
        let shower = render(debris(&s()), &[0.0, 30.0, 0.4, 2500.0, 0.6], true, 300);
        assert!(rms(&shower[..80 * 256]) > 0.005);
        assert!(rms(&shower[250 * 256..]) < 1e-4, "it settles");
        let hit = Value::Events(vec![crate::Event { at: 0.0, value: 1.0 }]);
        let pieces = render_with(debris(&s()), &[3.0, 30.0, 0.4, 2500.0, 0.6], 20, |b| vec![Value::None, if b == 2 { hit.clone() } else { Value::None }]);
        assert!(rms(&pieces[..2 * 256]) < 1e-6 && rms(&pieces[2 * 256..6 * 256]) > 0.001, "a piece sounds when it lands");
    }

    #[test]
    fn fire_and_water_follow_their_inputs() {
        let fire_at = |v: f64| render_with(fire(&s()), &[0.5, 12.0, 0.5, 0.6], 200, move |_| vec![Value::Control(v)]);
        assert!(rms(&fire_at(1.0)) > rms(&fire_at(0.1)) * 1.5);
        let water_at = |v: f64| render_with(water(&s()), &[0.5, 700.0, 0.3, 0.6], 200, move |_| vec![Value::Control(v)]);
        assert!(rms(&water_at(1.0)) > rms(&water_at(0.05)) * 1.5);
        assert!(water_at(1.0).iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    }

    #[test]
    fn a_foley_patch_has_at_least_130_sound_modules_to_choose_from() {
        // The node search of the Foley graph offers every family. The sound modules are the nodes
        // on the audio clock (sources, effects, Foley models, spectral tools) and the control-rate
        // modules that drive them (envelopes, LFOs, logic, maths, events, MIDI, data).
        let driving = [Family::Control, Family::Events, Family::Midi, Family::Data];
        let audio = crate::registry().iter().filter(|d| d.clock == Clock::Audio).count();
        let control = crate::registry().iter().filter(|d| d.clock == Clock::Control && driving.contains(&d.family)).count();
        assert!(audio + control >= 130, "{audio} audio and {control} control modules");
        assert!(audio >= 90, "{audio} audio modules");
    }
}
