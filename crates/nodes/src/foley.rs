//! Procedural sound nodes on the audio clock: modal impacts, footsteps, wind and rain.
//!
//! Impacts are modal synthesis (a bank of decaying sinusoids whose frequency ratios and decay
//! come from the material, the method in van den Doel's and Cook's published work); the others
//! shape filtered noise. Triggers come in as events, so a physics contact, a sequencer or an
//! OSC message can play them.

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
}
