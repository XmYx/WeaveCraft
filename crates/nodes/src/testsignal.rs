//! Test signals: a picture test card (colour bars, a grey ramp, grey steps, a grid chart and
//! colour ramps) on the render clock, and an audio test signal (a sine at a set level, white and
//! pink noise, logarithmic and linear sweeps, an impulse train) on the audio clock.

use std::f64::consts::TAU;
use std::sync::Arc;

use craft_audio_dsp::generator::{Oscillator, Waveform};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::control::is_trigger;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, audio_out, count, input, pv, set, side};

const CARDS: &[&str] = &["Colour bars", "Grey ramp", "Grey steps", "Grid chart", "Colour ramps"];
const SIGNALS: &[&str] = &["Sine", "White noise", "Pink noise", "Sweep (log)", "Sweep (linear)", "Impulses"];

/// The bars left to right: white, yellow, cyan, green, magenta, red, blue, black.
const BARS: [[f32; 3]; 8] =
    [[1.0, 1.0, 1.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.test_card",
            "Test Card",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "A test picture to line up outputs and projectors: colour bars, a grey ramp, grey steps, a grid chart with a centre circle, or red, green and blue ramps.",
            card,
        )
        .o("out", K::Texture)
        .c("kind", "Kind", 0, CARDS)
        .p("level", "Bar level", 0.75, 0.0, 1.0)
        .p("steps", "Steps", 11.0, 2.0, 64.0)
        .p("cells", "Grid cells", 16.0, 2.0, 128.0)
        .size(),
    );
    v.push(
        NodeDef::new(
            "audio.test_signal",
            "Test Signal",
            Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio },
            "A test sound to line up levels and check a chain: a sine at a level in dB full scale, white or pink noise, a logarithmic or linear sweep, or an impulse train; the restart input starts a sweep again.",
            signal,
        )
        .i("restart", K::Events)
        .o("out", K::Audio)
        .c("kind", "Kind", 0, SIGNALS)
        .plog("freq", "Frequency (Hz)", 1000.0, 1.0, 20_000.0)
        .p("level", "Level (dBFS)", -18.0, -96.0, 0.0)
        .plog("from", "Sweep from (Hz)", 20.0, 1.0, 20_000.0)
        .plog("to", "Sweep to (Hz)", 20_000.0, 1.0, 20_000.0)
        .plog("time", "Sweep time (s)", 10.0, 0.05, 600.0)
        .c("repeat", "Repeat sweep", 1, &["Off", "On"])
        .plog("rate", "Impulses per second", 1.0, 0.05, 1000.0),
    );
}

// --- test card ---

struct Card;

fn card(_: &Setup) -> Box<dyn Processor> {
    Box::new(Card)
}

impl Processor for Card {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 4)), side(pv(p, 5)));
        let kind = count(pv(p, 0), CARDS.len() - 1);
        let level = pv(p, 1).clamp(0.0, 1.0) as f32;
        let steps = count(pv(p, 2), 64).max(2);
        let cells = count(pv(p, 3), 128).max(2) as f32;
        let (fw, fh) = (w as f32, h as f32);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (col, row) = ((k % w as usize) as f32, (k / w as usize) as f32);
            let (x, y) = ((col + 0.5) / fw, (row + 0.5) / fh);
            let rgb = match kind {
                0 => {
                    let bar = BARS[((x * BARS.len() as f32) as usize).min(BARS.len() - 1)];
                    [bar[0] * level, bar[1] * level, bar[2] * level]
                }
                1 => [x, x, x],
                2 => {
                    let g = ((x * steps as f32).floor() / (steps - 1) as f32).min(1.0);
                    [g, g, g]
                }
                3 => grid_chart(col, row, fw, fh, cells),
                _ => {
                    // three bands, red, green and blue, each ramping from black
                    let band = ((y * 3.0) as usize).min(2);
                    let mut c = [0.0; 3];
                    c[band] = x;
                    c
                }
            };
            *px = [rgb[0], rgb[1], rgb[2], 1.0];
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

/// White one-pixel lines on dark grey: square cells across the shorter side, a centre cross
/// and a circle touching the shorter side, to check geometry and keystone.
fn grid_chart(col: f32, row: f32, w: f32, h: f32, cells: f32) -> [f32; 3] {
    let pitch = (w.min(h) / cells).max(2.0);
    let (cx, cy) = (w * 0.5, h * 0.5);
    let (dx, dy) = (col + 0.5 - cx, row + 0.5 - cy);
    let on_grid = (dx / pitch - (dx / pitch).round()).abs() * pitch < 0.5 || (dy / pitch - (dy / pitch).round()).abs() * pitch < 0.5;
    let on_cross = dx.abs() < 1.5 || dy.abs() < 1.5;
    let radius = w.min(h) * 0.5 - 1.0;
    let on_circle = ((dx * dx + dy * dy).sqrt() - radius).abs() < 1.0;
    let border = col < 1.0 || row < 1.0 || col >= w - 1.0 || row >= h - 1.0;
    if on_circle || on_cross || border {
        [1.0, 1.0, 1.0]
    } else if on_grid {
        [0.6, 0.6, 0.6]
    } else {
        [0.12, 0.12, 0.12]
    }
}

// --- audio test signal ---

struct Signal {
    /// The sine's or sweep's phase in cycles.
    phase: f64,
    /// Seconds since the sweep started.
    sweep: f64,
    /// Samples until the next impulse.
    until: f64,
    noise: Oscillator,
}

fn signal(s: &Setup) -> Box<dyn Processor> {
    Box::new(Signal { phase: 0.0, sweep: 0.0, until: 0.0, noise: Oscillator::new(s.seed as u32 ^ 0x7e57) })
}

impl Processor for Signal {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let sr = if cx.sample_rate.is_finite() { cx.sample_rate.clamp(1000.0, 768_000.0) } else { 48_000.0 };
        if input(i, 0).events().iter().any(is_trigger) {
            self.phase = 0.0;
            self.sweep = 0.0;
            self.until = 0.0;
        }
        let kind = count(pv(p, 0), SIGNALS.len() - 1);
        let nyquist = sr * 0.49;
        let freq = pv(p, 1).clamp(1.0, nyquist);
        let amp = 10f64.powf(pv(p, 2).clamp(-96.0, 0.0) / 20.0) as f32;
        let (from, to) = (pv(p, 3).clamp(1.0, nyquist), pv(p, 4).clamp(1.0, nyquist));
        let length = pv(p, 5).clamp(0.05, 600.0);
        let repeat = pv(p, 6) >= 0.5;
        let period = sr / pv(p, 7).clamp(0.05, 1000.0);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for s in buf {
            let v = match kind {
                0 => {
                    let v = (self.phase * TAU).sin() as f32;
                    self.phase = (self.phase + freq / sr).fract();
                    v
                }
                1 => self.noise.next(Waveform::WhiteNoise, 0.0),
                2 => self.noise.next(Waveform::PinkNoise, 0.0),
                3 | 4 => {
                    if self.sweep >= length {
                        if repeat {
                            self.sweep = 0.0;
                            self.phase = 0.0;
                        } else {
                            *s = 0.0;
                            continue;
                        }
                    }
                    let t = self.sweep / length;
                    let f = if kind == 3 { from * (to / from).powf(t) } else { from + (to - from) * t };
                    let v = (self.phase * TAU).sin() as f32;
                    self.phase = (self.phase + f / sr).fract();
                    self.sweep += 1.0 / sr;
                    v
                }
                _ => {
                    self.until -= 1.0;
                    if self.until <= 0.0 {
                        self.until += period;
                        1.0
                    } else {
                        0.0
                    }
                }
            };
            *s = crate::finite(v * amp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NONE;

    fn params(kind: &str, set: &[(&str, f64)]) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect())
    }

    /// `seconds` of the test signal with `set`, in 256-sample blocks.
    fn listen(set: &[(&str, f64)], seconds: f64) -> Vec<f32> {
        let p = params("audio.test_signal", set);
        let mut n = signal(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None];
        let mut out = Vec::new();
        for b in 0..(seconds * 48_000.0 / 256.0) as usize {
            n.process(&Cx::at(b as f64 * 256.0 / 48_000.0, 256.0 / 48_000.0, 256), &p, &[&NONE], &mut o);
            out.extend_from_slice(o[0].audio().unwrap());
        }
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn a_sine_has_its_frequency_and_level() {
        let x = listen(&[("freq", 1000.0), ("level", -20.0)], 1.0);
        let peak = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.1).abs() < 0.002, "peak {peak}");
        assert!((rms(&x) - 0.1 / 2f32.sqrt()).abs() < 0.002);
        let c = crossings(&x);
        assert!((990..=1005).contains(&c), "{c} cycles in a second");
    }

    #[test]
    fn sweeps_rise_and_stop_or_repeat() {
        let log = listen(&[("kind", 3.0), ("from", 100.0), ("to", 4000.0), ("time", 1.0), ("repeat", 0.0)], 1.5);
        let early = crossings(&log[..12_000]);
        let late = crossings(&log[24_000..36_000]);
        assert!(late > early * 3, "a log sweep rises: {early} then {late}");
        assert!(rms(&log[50_000..]) == 0.0, "a sweep that does not repeat stops");
        let looped = listen(&[("kind", 4.0), ("from", 100.0), ("to", 4000.0), ("time", 0.5), ("repeat", 1.0)], 1.0);
        assert!(crossings(&looped[24_000..30_000]) < crossings(&looped[18_000..24_000]), "a repeating sweep starts low again");
    }

    #[test]
    fn noise_and_impulses_have_their_level_and_rate() {
        let white = listen(&[("kind", 1.0), ("level", -12.0)], 0.5);
        let pink = listen(&[("kind", 2.0), ("level", -12.0)], 0.5);
        assert!(rms(&white) > 0.05 && rms(&pink) > 0.02 && white.iter().all(|s| s.abs() <= 0.26));
        let clicks = listen(&[("kind", 5.0), ("rate", 10.0), ("level", 0.0)], 1.0);
        let n = clicks.iter().filter(|s| **s > 0.5).count();
        assert!((9..=11).contains(&n), "{n} impulses at 10 a second");
    }

    #[test]
    fn the_test_cards_draw_what_they_say() {
        let draw = |set: &[(&str, f64)]| {
            let p = params("texture.test_card", &[set, &[("width", 64.0), ("height", 36.0)]].concat());
            let mut n = card(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            let mut o = vec![Value::None];
            n.process(&Cx::at(0.0, 0.016, 0), &p, &[], &mut o);
            Arc::clone(o[0].texture().unwrap())
        };
        let bars = draw(&[("level", 1.0)]);
        assert_eq!(bars.get(0, 10), [1.0, 1.0, 1.0, 1.0], "white first");
        assert_eq!(bars.get(63, 10), [0.0, 0.0, 0.0, 1.0], "black last");
        assert!((draw(&[]).get(0, 10)[0] - 0.75).abs() < 1e-6, "bars at their level");
        let ramp = draw(&[("kind", 1.0)]);
        assert!((0..63).all(|x| ramp.get(x + 1, 5)[0] > ramp.get(x, 5)[0]), "the ramp rises left to right");
        let steps = draw(&[("kind", 2.0), ("steps", 4.0)]);
        let mut levels: Vec<u32> = (0..64).map(|x| (steps.get(x, 5)[0] * 1000.0) as u32).collect();
        levels.dedup();
        assert_eq!(levels.len(), 4, "{levels:?}");
        let grid = draw(&[("kind", 3.0)]);
        assert_eq!(grid.get(32, 18)[0], 1.0, "the centre cross");
        let ramps = draw(&[("kind", 4.0)]);
        assert!(ramps.get(60, 2)[0] > 0.8 && ramps.get(60, 18)[1] > 0.8 && ramps.get(60, 34)[2] > 0.8);
    }
}
