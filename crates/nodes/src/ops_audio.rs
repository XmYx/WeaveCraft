//! Simple audio operators on the audio clock: pan, audio maths, a crossfade, a compressor with
//! a sidechain, a meter, a DC blocker, saturation and a control value made into a smooth audio
//! signal. Every one keeps its state in fixed fields and writes into its output's existing
//! buffer, so after the first block it never allocates (a test counts).

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, count, ctl, finite, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio }
}

/// The quietest level the meters and the compressor report, in decibels.
const FLOOR_DB: f64 = -120.0;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("audio.pan", "Pan", place(), "Places a mono signal between a left and a right output, keeping its loudness as it moves.", pan)
            .i("in", K::Audio)
            .i("pan", K::Control)
            .o("left", K::Audio)
            .o("right", K::Audio)
            .p("pan", "Pan", 0.0, -1.0, 1.0)
            .c("law", "Law", 0, &["Equal power", "Linear"]),
    );
    v.push(
        NodeDef::new(
            "audio.math",
            "Audio Math",
            place(),
            "Combines two signals sample by sample: add, subtract, multiply (ring), min, max, or a's absolute value.",
            math,
        )
        .i("a", K::Audio)
        .i("b", K::Audio)
        .o("out", K::Audio)
        .c("op", "Operation", 0, &["Add", "Subtract", "Multiply", "Min", "Max", "Absolute of a"])
        .p("b", "B when unwired", 0.0, -4.0, 4.0),
    );
    v.push(
        NodeDef::new("audio.xfade", "Crossfade", place(), "Fades from signal a to signal b by a position, equal power or linear.", xfade)
            .i("a", K::Audio)
            .i("b", K::Audio)
            .i("position", K::Control)
            .o("out", K::Audio)
            .p("position", "Position", 0.5, 0.0, 1.0)
            .c("law", "Law", 0, &["Equal power", "Linear"]),
    );
    v.push(
        NodeDef::new(
            "audio.compressor",
            "Sidechain Compressor",
            place(),
            "Turns a signal down above a threshold, listening to itself or to a sidechain; gives how far it turned down.",
            compressor,
        )
        .i("in", K::Audio)
        .i("sidechain", K::Audio)
        .o("out", K::Audio)
        .o("reduction", K::Control)
        .p("threshold", "Threshold (dB)", -18.0, -80.0, 0.0)
        .p("ratio", "Ratio", 4.0, 1.0, 50.0)
        .p("knee", "Knee (dB)", 6.0, 0.0, 24.0)
        .plog("attack", "Attack (s)", 0.005, 0.0001, 1.0)
        .plog("release", "Release (s)", 0.15, 0.001, 5.0)
        .p("makeup", "Makeup (dB)", 0.0, -24.0, 36.0),
    );
    v.push(
        NodeDef::new("audio.meter", "Meter", place(), "Measures a signal: held peak and RMS in decibels, and whether it clipped recently.", meter)
            .i("in", K::Audio)
            .o("peak", K::Control)
            .o("rms", K::Control)
            .o("clip", K::Control)
            .p("hold", "Peak hold (s)", 1.0, 0.0, 10.0)
            .p("fall", "Fall (dB/s)", 20.0, 1.0, 200.0)
            .plog("window", "RMS window (s)", 0.3, 0.01, 5.0),
    );
    v.push(
        NodeDef::new("audio.dc_block", "DC Block", place(), "Removes a constant offset and sub-sonic drift below a few hertz.", dc_block)
            .i("in", K::Audio)
            .o("out", K::Audio)
            .plog("cutoff", "Cutoff (Hz)", 10.0, 1.0, 100.0),
    );
    v.push(
        NodeDef::new(
            "audio.saturate",
            "Saturate",
            place(),
            "Drives a signal into a soft curve, a hard clip or a wavefold, mixed with the clean sound.",
            saturate,
        )
        .i("in", K::Audio)
        .i("drive", K::Control)
        .o("out", K::Audio)
        .c("curve", "Curve", 0, &["Soft", "Hard clip", "Fold"])
        .p("drive", "Drive (dB)", 6.0, 0.0, 48.0)
        .p("output", "Output (dB)", 0.0, -48.0, 12.0)
        .p("mix", "Mix", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "audio.from_control",
            "Control to Audio",
            place(),
            "Turns a control value into an audio signal, glided over a short time so it never clicks.",
            from_control,
        )
        .i("value", K::Control)
        .o("out", K::Audio)
        .p("value", "Value", 0.0, -4.0, 4.0)
        .plog("glide", "Glide (s)", 0.005, 0.0001, 5.0),
    );
}

fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db.clamp(-400.0, 400.0) / 20.0)
}

fn gain_to_db(g: f64) -> f64 {
    if g > 0.0 && g.is_finite() { (20.0 * g.log10()).max(FLOOR_DB) } else { FLOOR_DB }
}

/// The one-pole coefficient that moves a fraction `1 - 1/e` of the way in `seconds` at `rate`
/// steps a second.
fn coeff(seconds: f64, rate: f64) -> f64 {
    let n = seconds.max(1e-6) * rate.max(1.0);
    (-1.0 / n).exp()
}

/// Left and right gains for `pan` in -1..1 by `law` (0 equal power, 1 linear).
pub(crate) fn pan_gains(pan: f64, law: usize) -> (f32, f32) {
    let pan = if pan.is_finite() { pan } else { 0.0 };
    let t = ((pan.clamp(-1.0, 1.0) + 1.0) * 0.5) as f32;
    if law == 0 {
        let a = t * std::f32::consts::FRAC_PI_2;
        (a.cos(), a.sin())
    } else {
        (1.0 - t, t)
    }
}

// --- pan ---

struct Pan;

fn pan(_: &Setup) -> Box<dyn Processor> {
    Box::new(Pan)
}

impl Processor for Pan {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (gl, gr) = pan_gains(ctl(i, 1, pv(p, 0)), count(pv(p, 1), 1));
        let src = input(i, 0).audio();
        for (port, g) in [(0, gl), (1, gr)] {
            if let Some(buf) = audio_out(o, port, cx.frames)
                && let Some(src) = src
            {
                for (d, s) in buf.iter_mut().zip(src) {
                    *d = finite(*s * g);
                }
            }
        }
    }
}

// --- audio maths ---

struct Math;

fn math(_: &Setup) -> Box<dyn Processor> {
    Box::new(Math)
}

impl Processor for Math {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let a = input(i, 0).audio();
        let b = input(i, 1).audio();
        let b_const = pv(p, 1) as f32;
        let op = count(pv(p, 0), 5);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in buf.iter_mut().enumerate() {
            let x = a.and_then(|a| a.get(k)).map_or(0.0, |s| finite(*s));
            let y = b.and_then(|b| b.get(k)).map_or(b_const, |s| finite(*s));
            *d = finite(match op {
                0 => x + y,
                1 => x - y,
                2 => x * y,
                3 => x.min(y),
                4 => x.max(y),
                _ => x.abs(),
            });
        }
    }
}

// --- crossfade ---

struct Xfade {
    pos: Option<f64>,
}

fn xfade(_: &Setup) -> Box<dyn Processor> {
    Box::new(Xfade { pos: None })
}

impl Processor for Xfade {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let target = ctl(i, 2, pv(p, 0)).clamp(0.0, 1.0);
        let start = self.pos.unwrap_or(target);
        self.pos = Some(target);
        let law = count(pv(p, 1), 1);
        let a = input(i, 0).audio();
        let b = input(i, 1).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        let n = buf.len().max(1) as f64;
        for (k, d) in buf.iter_mut().enumerate() {
            // the position glides across the block, so a jump does not click
            let t = start + (target - start) * (k as f64 + 1.0) / n;
            let (ga, gb) = pan_gains(t * 2.0 - 1.0, law);
            let x = a.and_then(|a| a.get(k)).map_or(0.0, |s| finite(*s));
            let y = b.and_then(|b| b.get(k)).map_or(0.0, |s| finite(*s));
            *d = finite(x * ga + y * gb);
        }
    }
}

// --- compressor ---

struct Compressor {
    env_db: f64,
}

fn compressor(_: &Setup) -> Box<dyn Processor> {
    Box::new(Compressor { env_db: FLOOR_DB })
}

/// How many decibels a level `x` (dB) is turned down by a compressor at `threshold` with
/// `ratio` and a soft `knee` (all dB).
pub(crate) fn gain_reduction(x: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let slope = 1.0 - 1.0 / ratio.max(1.0);
    let over = x - threshold;
    let r = if knee > 1e-9 && over.abs() <= knee * 0.5 {
        slope * (over + knee * 0.5).powi(2) / (2.0 * knee)
    } else if over > 0.0 {
        slope * over
    } else {
        0.0
    };
    if r.is_finite() { r.max(0.0) } else { 0.0 }
}

impl Processor for Compressor {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (th, ratio, knee) = (pv(p, 0), pv(p, 1), pv(p, 2));
        let att = coeff(pv(p, 3), cx.sample_rate);
        let rel = coeff(pv(p, 4), cx.sample_rate);
        let makeup = db_to_gain(pv(p, 5));
        let src = input(i, 0).audio();
        let side = input(i, 1).audio().or(src);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        let mut most = 0.0f64;
        for (k, d) in buf.iter_mut().enumerate() {
            let key = side.and_then(|s| s.get(k)).map_or(0.0, |s| f64::from(finite(*s)));
            let level = gain_to_db(key.abs());
            // a peak follower in decibels: fast up, slow down
            let c = if level > self.env_db { att } else { rel };
            self.env_db = level + (self.env_db - level) * c;
            if !self.env_db.is_finite() {
                self.env_db = FLOOR_DB;
            }
            let gr = gain_reduction(self.env_db, th, ratio, knee);
            most = most.max(gr);
            let x = src.and_then(|s| s.get(k)).map_or(0.0, |s| f64::from(finite(*s)));
            *d = finite((x * db_to_gain(-gr) * makeup) as f32);
        }
        set(o, 1, Value::Control(most));
    }
}

// --- meter ---

struct Meter {
    peak_db: f64,
    held_for: f64,
    mean_sq: f64,
    clip_for: f64,
}

fn meter(_: &Setup) -> Box<dyn Processor> {
    Box::new(Meter { peak_db: FLOOR_DB, held_for: 0.0, mean_sq: 0.0, clip_for: f64::INFINITY })
}

impl Processor for Meter {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (hold, fall, window) = (pv(p, 0), pv(p, 1), pv(p, 2));
        let dt = if cx.dt.is_finite() { cx.dt.max(0.0) } else { 0.0 };
        let block = input(i, 0).audio().unwrap_or(&[]);
        let (mut peak, mut sum, mut clipped) = (0.0f64, 0.0f64, false);
        for s in block {
            let x = f64::from(finite(*s));
            peak = peak.max(x.abs());
            sum += x * x;
            clipped |= x.abs() >= 1.0;
        }
        let block_db = gain_to_db(peak);
        if block_db >= self.peak_db {
            self.peak_db = block_db;
            self.held_for = 0.0;
        } else {
            self.held_for += dt;
            if self.held_for > hold {
                self.peak_db = (self.peak_db - fall * dt).max(block_db).max(FLOOR_DB);
            }
        }
        if !block.is_empty() && dt > 0.0 {
            // one step per block: blocks come 1/dt a second
            let k = 1.0 - coeff(window, 1.0 / dt);
            let ms = sum / block.len() as f64;
            self.mean_sq += (ms - self.mean_sq) * k.clamp(0.0, 1.0);
        }
        self.clip_for = if clipped { 0.0 } else { self.clip_for + dt };
        set(o, 0, Value::Control(self.peak_db));
        set(o, 1, Value::Control(gain_to_db(self.mean_sq.max(0.0).sqrt())));
        set(o, 2, Value::Control(if self.clip_for <= hold.max(dt) { 1.0 } else { 0.0 }));
    }
}

// --- DC block ---

struct DcBlock {
    x1: f64,
    y1: f64,
}

fn dc_block(_: &Setup) -> Box<dyn Processor> {
    Box::new(DcBlock { x1: 0.0, y1: 0.0 })
}

impl Processor for DcBlock {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let r = (1.0 - std::f64::consts::TAU * pv(p, 0) / cx.sample_rate.max(1.0)).clamp(0.5, 0.99999);
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in buf.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).map_or(0.0, |s| f64::from(finite(*s)));
            let y = x - self.x1 + r * self.y1;
            self.x1 = x;
            self.y1 = if y.is_finite() { y } else { 0.0 };
            *d = finite(self.y1 as f32);
        }
    }
}

// --- saturate ---

struct Saturate;

fn saturate(_: &Setup) -> Box<dyn Processor> {
    Box::new(Saturate)
}

/// `x` through curve `curve` (0 soft, 1 hard clip, 2 fold), all within -1..1.
pub(crate) fn shape(x: f32, curve: usize) -> f32 {
    let x = if x.is_finite() { x.clamp(-1.0e6, 1.0e6) } else { 0.0 };
    match curve {
        0 => x.tanh(),
        1 => x.clamp(-1.0, 1.0),
        _ => {
            // a triangle fold: past 1 it reflects back down, past -1 back up
            let t = (x + 1.0).rem_euclid(4.0);
            if t < 2.0 { t - 1.0 } else { 3.0 - t }
        }
    }
}

impl Processor for Saturate {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let curve = count(pv(p, 0), 2);
        let drive = db_to_gain(ctl(i, 1, pv(p, 1)).clamp(0.0, 60.0)) as f32;
        let out = db_to_gain(pv(p, 2)) as f32;
        let mix = pv(p, 3) as f32;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        if let Some(src) = src {
            for (d, s) in buf.iter_mut().zip(src) {
                let x = finite(*s);
                let wet = shape(x * drive, curve);
                *d = finite((x + (wet - x) * mix) * out);
            }
        }
    }
}

// --- control to audio ---

struct FromControl(Option<f64>);

fn from_control(_: &Setup) -> Box<dyn Processor> {
    Box::new(FromControl(None))
}

impl Processor for FromControl {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let target = ctl(i, 0, pv(p, 0)).clamp(-64.0, 64.0);
        let c = coeff(pv(p, 1), cx.sample_rate);
        let mut y = self.0.unwrap_or(target);
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for d in buf.iter_mut() {
            y = target + (y - target) * c;
            *d = finite(y as f32);
        }
        self.0 = Some(if y.is_finite() { y } else { target });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 256;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn cx(k: usize) -> Cx {
        Cx::at(k as f64 * N as f64 / 48_000.0, N as f64 / 48_000.0, N)
    }

    fn defaults(kind: &str) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&Default::default())
    }

    fn sine(freq: f32, amp: f32) -> Value {
        Value::Audio((0..N).map(|k| (k as f32 * freq * std::f32::consts::TAU / 48_000.0).sin() * amp).collect())
    }

    fn peak(v: &Value) -> f32 {
        v.audio().unwrap().iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    #[test]
    fn pan_keeps_power_and_moves_the_sound() {
        let (l, r) = pan_gains(0.0, 0);
        assert!((l * l + r * r - 1.0).abs() < 1e-5, "equal power at the centre");
        let (l, r) = pan_gains(-1.0, 0);
        assert!(l > 0.99 && r < 1e-6);
        let mut p = crate::def("audio.pan").unwrap().make(&setup());
        let mut o = vec![Value::None, Value::None];
        p.process(&cx(0), &[0.6, 0.0], &[&sine(440.0, 1.0)], &mut o);
        assert!(peak(&o[1]) > peak(&o[0]), "panned right is louder right");
    }

    #[test]
    fn a_compressor_turns_loud_parts_down_and_a_sidechain_ducks_another_signal() {
        let mut c = crate::def("audio.compressor").unwrap().make(&setup());
        let p = defaults("audio.compressor");
        let loud = sine(200.0, 1.0);
        let mut o = vec![Value::None, Value::None];
        for k in 0..20 {
            c.process(&cx(k), &p, &[&loud], &mut o);
        }
        assert!(peak(&o[0]) < 0.6, "a 0 dB sine is held down: {}", peak(&o[0]));
        assert!(o[1].control().unwrap() > 6.0, "and it says by how much");
        let mut d = crate::def("audio.compressor").unwrap().make(&setup());
        let quiet = sine(500.0, 0.05);
        for k in 0..20 {
            d.process(&cx(k), &p, &[&quiet, &loud], &mut o);
        }
        assert!(peak(&o[0]) < 0.03, "a quiet signal ducks under a loud sidechain");
        assert!(gain_reduction(-40.0, -18.0, 4.0, 6.0) == 0.0 && gain_reduction(-6.0, -18.0, 4.0, 0.0) > 8.0);
    }

    #[test]
    fn the_meter_holds_its_peak_then_falls_and_flags_clipping() {
        let mut m = crate::def("audio.meter").unwrap().make(&setup());
        let p = defaults("audio.meter");
        let mut o = vec![Value::None; 3];
        m.process(&cx(0), &p, &[&sine(300.0, 1.2)], &mut o);
        let top = o[0].control().unwrap();
        let loud_rms = o[1].control().unwrap();
        assert!(top > 0.0 && o[2].control() == Some(1.0), "over full scale, clipped");
        let silent = Value::Audio(vec![0.0; N]);
        m.process(&cx(1), &p, &[&silent], &mut o);
        assert_eq!(o[0].control().unwrap(), top, "held");
        for k in 2..400 {
            m.process(&cx(k), &p, &[&silent], &mut o);
        }
        assert!(o[0].control().unwrap() < top - 10.0, "fallen after the hold");
        assert_eq!(o[2].control(), Some(0.0), "the clip light goes out");
        // two seconds of silence is about seven RMS windows: the reading falls some 30 dB
        assert!(o[1].control().unwrap() < loud_rms - 20.0, "silence reads lower and lower");
    }

    #[test]
    fn dc_block_removes_an_offset_and_saturate_stays_bounded() {
        let mut dc = crate::def("audio.dc_block").unwrap().make(&setup());
        let offset = Value::Audio(vec![0.5; N]);
        let mut o = vec![Value::None];
        for k in 0..200 {
            dc.process(&cx(k), &defaults("audio.dc_block"), &[&offset], &mut o);
        }
        assert!(peak(&o[0]) < 0.01, "the offset is gone: {}", peak(&o[0]));
        for curve in 0..3 {
            for x in [-100.0f32, -1.5, -0.3, 0.0, 0.7, 3.2, 100.0] {
                assert!(shape(x, curve).abs() <= 1.0 + 1e-6, "curve {curve} of {x}");
            }
        }
        assert!((shape(1.5, 2) - 0.5).abs() < 1e-6, "folding reflects past full scale");
    }

    #[test]
    fn control_to_audio_glides_to_the_value() {
        let mut f = crate::def("audio.from_control").unwrap().make(&setup());
        let mut o = vec![Value::None];
        let zero = Value::Control(0.0);
        let one = Value::Control(1.0);
        f.process(&cx(0), &[0.0, 0.001], &[&zero], &mut o);
        f.process(&cx(1), &[0.0, 0.001], &[&one], &mut o);
        let a = o[0].audio().unwrap();
        assert!(a[0] < 0.1 && a[N - 1] > 0.9, "a short glide starts low and arrives");
        assert!(a.windows(2).all(|w| w[1] >= w[0]), "and only rises");
    }

    #[test]
    fn the_audio_operators_never_allocate_once_running() {
        let kinds = ["audio.pan", "audio.math", "audio.xfade", "audio.compressor", "audio.meter", "audio.dc_block", "audio.saturate", "audio.from_control"];
        let a = sine(220.0, 0.8);
        let b = sine(330.0, 0.5);
        let c = Value::Control(0.3);
        for kind in kinds {
            let d = crate::def(kind).unwrap();
            let mut p = d.make(&setup());
            let params = defaults(kind);
            let mut audio_seen = 0;
            let ins: Vec<&Value> = d
                .inputs
                .iter()
                .map(|(_, k)| {
                    if *k == weavecraft_core::DataKind::Control {
                        &c
                    } else {
                        audio_seen += 1;
                        if audio_seen == 1 { &a } else { &b }
                    }
                })
                .collect();
            let mut o = vec![Value::None; d.outputs.len()];
            // the first block makes the output buffers
            p.process(&cx(0), &params, &ins, &mut o);
            let info = allocation_counter::measure(|| {
                for k in 1..50 {
                    p.process(&cx(k), &params, &ins, &mut o);
                }
            });
            assert_eq!(info.count_total, 0, "{kind} allocated on the audio clock");
        }
    }
}
