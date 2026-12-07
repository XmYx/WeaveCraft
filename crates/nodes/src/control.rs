//! Control, event, MIDI-note and data nodes: values, LFOs, envelopes, maths, clocks and counters,
//! a step sequencer and note generation. All run on the control clock (1 kHz).

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_EVENTS;
use crate::{Cx, Event, Family, NodeDef, Note, Place, Processor, Rng, Setup, Value, count, ctl, input, pv, set};

const fn place(family: Family) -> Place {
    Place { family, workspace: Workspace::Live, clock: Clock::Control }
}

const LFO_WAVES: &[&str] = &["Sine", "Triangle", "Saw", "Square", "Random", "Smooth random", "Sample and hold"];
/// The tempo-synced lengths of one cycle, after the first ("Rate per beat", the rate in cycles
/// per beat), in beats of a 4/4 bar.
const LFO_DIVISIONS: &[&str] =
    &["Rate per beat", "4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/4 dotted", "1/8 dotted", "1/4 triplet", "1/8 triplet"];
const DIVISION_BEATS: [f64; 12] = [16.0, 8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 1.5, 0.75, 2.0 / 3.0, 1.0 / 3.0];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let c = || place(Family::Control);
    let e = || place(Family::Events);
    v.push(
        NodeDef::new("control.value", "Value", c(), "A constant you can set, map and automate.", value)
            .o("value", K::Control)
            .p("value", "Value", 0.5, -1.0e6, 1.0e6),
    );
    v.push(
        NodeDef::new(
            "control.lfo",
            "LFO",
            c(),
            "A low-frequency oscillator: offset plus depth times the wave; free in hertz or locked to the beat by a note length; sample and hold reads its input once a cycle.",
            lfo,
        )
        .i("rate", K::Control)
        .i("reset", K::Events)
        .i("in", K::Control)
        .o("value", K::Control)
        .c("wave", "Wave", 0, LFO_WAVES)
        .plog("rate", "Rate (Hz)", 0.5, 0.001, 200.0)
        .p("depth", "Depth", 1.0, -1.0e4, 1.0e4)
        .p("offset", "Offset", 0.0, -1.0e5, 1.0e5)
        .c("sync", "Tempo sync", 0, &["Off", "On"])
        .c("division", "Length", 0, LFO_DIVISIONS)
        .p("phase", "Phase", 0.0, 0.0, 1.0)
        .p("width", "Pulse width", 0.5, 0.01, 0.99)
        .c("polarity", "Range", 0, &["-1 to 1", "0 to 1"]),
    );
    v.push(
        NodeDef::new(
            "control.noise",
            "Noise Channel",
            c(),
            "A value that wanders smoothly: value, gradient, simplex or cellular noise over time, free or in cycles per beat.",
            noise_channel,
        )
        .i("rate", K::Control)
        .o("value", K::Control)
        .c("kind", "Kind", 2, crate::noise::KINDS)
        .c("layering", "Layering", 0, crate::noise::LAYERINGS)
        .plog("rate", "Rate (Hz)", 0.5, 0.001, 200.0)
        .c("sync", "Tempo sync", 0, &["Off", "On"])
        .p("octaves", "Octaves", 2.0, 1.0, 8.0)
        .p("roughness", "Roughness", 0.5, 0.0, 1.0)
        .p("depth", "Depth", 1.0, -1.0e4, 1.0e4)
        .p("offset", "Offset", 0.0, -1.0e5, 1.0e5)
        .p("seed", "Seed", 0.0, 0.0, 1.0e6),
    );
    v.push(
        NodeDef::new("control.adsr", "Envelope", c(), "An attack-decay-sustain-release envelope; each trigger opens the gate for its length.", adsr)
            .i("trigger", K::Events)
            .o("value", K::Control)
            .plog("attack", "Attack (s)", 0.01, 0.0005, 10.0)
            .plog("decay", "Decay (s)", 0.15, 0.0005, 10.0)
            .p("sustain", "Sustain", 0.6, 0.0, 1.0)
            .plog("release", "Release (s)", 0.4, 0.0005, 20.0)
            .plog("length", "Gate (s)", 0.2, 0.001, 60.0),
    );
    v.push(
        NodeDef::new("control.map", "Map Range", c(), "Maps a value from one range to another.", map)
            .i("in", K::Control)
            .o("out", K::Control)
            .p("in_min", "In min", 0.0, -1.0e6, 1.0e6)
            .p("in_max", "In max", 1.0, -1.0e6, 1.0e6)
            .p("out_min", "Out min", 0.0, -1.0e6, 1.0e6)
            .p("out_max", "Out max", 1.0, -1.0e6, 1.0e6)
            .c("clamp", "Clamp", 1, &["Off", "On"]),
    );
    v.push(
        NodeDef::new("control.math", "Math", c(), "Combines two values; each input falls back to its parameter.", math)
            .i("a", K::Control)
            .i("b", K::Control)
            .o("out", K::Control)
            .c("op", "Operation", 0, &["Add", "Subtract", "Multiply", "Divide", "Min", "Max", "Power", "Modulo", "Average", "Distance", "Angle (turns)"])
            .p("a", "A", 0.0, -1.0e6, 1.0e6)
            .p("b", "B", 1.0, -1.0e6, 1.0e6),
    );
    v.push(
        NodeDef::new("control.smooth", "Smooth", c(), "Glides towards its input (a one-pole lag).", smooth)
            .i("in", K::Control)
            .o("out", K::Control)
            .plog("time", "Time (s)", 0.05, 0.0005, 30.0),
    );
    v.push(
        NodeDef::new("control.mtof", "Note to Hz", c(), "Converts a MIDI note number to a frequency.", mtof)
            .i("note", K::Control)
            .o("freq", K::Control)
            .p("note", "Note", 60.0, 0.0, 127.0),
    );
    v.push(
        NodeDef::new("events.metro", "Metronome", e(), "Triggers on every beat division, in time with the transport.", metro)
            .o("trigger", K::Events)
            .p("beats", "Every (beats)", 1.0, 0.0625, 64.0)
            .c("sync", "Tempo sync", 1, &["Off (seconds)", "On (beats)"]),
    );
    v.push(
        NodeDef::new("events.counter", "Counter", e(), "Counts triggers and wraps at its length.", counter)
            .i("trigger", K::Events)
            .i("reset", K::Events)
            .o("count", K::Control)
            .p("length", "Length", 8.0, 1.0, 1.0e6)
            .c("direction", "Direction", 0, &["Up", "Down"]),
    );
    v.push(
        NodeDef::new("events.random", "Random", e(), "A new random value on every trigger.", random)
            .i("trigger", K::Events)
            .o("value", K::Control)
            .p("min", "Min", 0.0, -1.0e6, 1.0e6)
            .p("max", "Max", 1.0, -1.0e6, 1.0e6),
    );
    let mut seq = NodeDef::new("events.sequencer", "Step Sequencer", e(), "Steps through up to eight notes, one per trigger.", sequencer)
        .i("trigger", K::Events)
        .o("note", K::Control)
        .o("trigger", K::Events)
        .p("steps", "Steps", 8.0, 1.0, 8.0);
    for ((key, label), n) in STEP_KEYS.iter().zip(STEP_LABELS).zip([57.0, 60.0, 64.0, 67.0, 69.0, 67.0, 64.0, 60.0]) {
        seq = seq.p(key, label, n, 0.0, 127.0);
    }
    v.push(seq);
    v.push(
        NodeDef::new("midi.notes", "Notes", place(Family::Midi), "Turns triggers into MIDI notes at the pitch on its note input.", notes)
            .i("trigger", K::Events)
            .i("note", K::Control)
            .o("midi", K::Midi)
            .p("note", "Note", 60.0, 0.0, 127.0)
            .plog("length", "Length (s)", 0.2, 0.005, 10.0)
            .p("velocity", "Velocity", 0.8, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("data.text", "Value to Text", place(Family::Data), "Shows a control value as text.", text)
            .i("value", K::Control)
            .o("text", K::Data)
            .p("digits", "Digits", 3.0, 0.0, 8.0),
    );
    v.push(
        NodeDef::new("data.note", "Text", place(Family::Data), "Sends the text typed into it: a prompt, a label, a line of lyrics.", note)
            .o("text", K::Data)
            .t("text", "Text", "", true),
    );
}

/// A text the user typed, sent on every tick (shared, so sending it allocates nothing).
struct TypedText {
    text: Arc<str>,
}

fn note(_: &Setup) -> Box<dyn Processor> {
    Box::new(TypedText { text: Arc::from("") })
}

impl Processor for TypedText {
    fn process(&mut self, _: &Cx, _: &[f64], _: &[&Value], o: &mut [Value]) {
        set(o, 0, Value::Data(self.text.clone()));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.text = Arc::from(texts.first().map_or("", String::as_str));
    }
}

const STEP_KEYS: [&str; 8] = ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8"];
const STEP_LABELS: [&str; 8] = ["Step 1", "Step 2", "Step 3", "Step 4", "Step 5", "Step 6", "Step 7", "Step 8"];

/// Is this event a trigger (a positive, finite value)?
pub(crate) fn is_trigger(e: &Event) -> bool {
    e.value.is_finite() && e.value > 0.0
}

/// Did any trigger arrive this tick?
fn triggered(v: &Value) -> bool {
    v.events().iter().any(is_trigger)
}

// --- value ---

struct Constant;

fn value(_: &Setup) -> Box<dyn Processor> {
    Box::new(Constant)
}

impl Processor for Constant {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        set(o, 0, Value::Control(pv(p, 0)));
    }
}

// --- LFO ---

struct Lfo {
    /// Where in the cycle the wave is, 0..1.
    phase: f64,
    /// Beats counted since the last reset, for a beat-locked cycle.
    beats: f64,
    /// The random value of this cycle and the one before it.
    held: f64,
    last: f64,
    /// The first tick starts a cycle too.
    started: bool,
    rng: Rng,
}

fn lfo(s: &Setup) -> Box<dyn Processor> {
    Box::new(Lfo { phase: 0.0, beats: 0.0, held: 0.0, last: 0.0, started: false, rng: Rng::new(s.seed) })
}

impl Lfo {
    /// A new cycle began: the random waves move on; sample and hold reads its input.
    fn wrap(&mut self, sample: Option<f64>) {
        self.last = self.held;
        self.held = sample.map_or_else(|| self.rng.signed(), |v| v.clamp(-1.0e6, 1.0e6));
    }
}

impl Processor for Lfo {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let dt = if cx.dt.is_finite() { cx.dt.clamp(0.0, 10.0) } else { 0.0 };
        let synced = pv(p, 4) >= 0.5;
        let division = count(pv(p, 5), DIVISION_BEATS.len());
        let bps = cx.bpm.clamp(1.0, 999.0) / 60.0;
        if triggered(input(i, 1)) {
            self.phase = 0.0;
            self.beats = 0.0;
            self.started = false;
        }
        let before = self.phase;
        if synced && division > 0 {
            // locked to the beat: the cycle is a note length, counted in beats since the reset
            let length = DIVISION_BEATS.get(division - 1).copied().unwrap_or(1.0);
            self.beats = (self.beats + bps * dt) % (16.0 * 3.0 * 64.0);
            self.phase = (self.beats / length).fract();
        } else {
            let mut rate = ctl(i, 0, pv(p, 1)).clamp(0.0, 1000.0);
            if synced {
                // the rate is in cycles per beat
                rate *= bps;
            }
            self.phase = (self.phase + rate * dt).fract();
        }
        let wrapped = self.phase < before || !self.started;
        self.started = true;
        let wave = count(pv(p, 0), LFO_WAVES.len() - 1);
        if wrapped {
            let sample = if wave == 6 { input(i, 2).control() } else { None };
            self.wrap(sample);
        }
        let t = (self.phase + pv(p, 6)).rem_euclid(1.0);
        let width = pv(p, 7).clamp(0.01, 0.99);
        let w = match wave {
            0 => (t * std::f64::consts::TAU).sin(),
            1 => 1.0 - 4.0 * (t - 0.5).abs(),
            2 => 2.0 * t - 1.0,
            3 => {
                if t < width {
                    1.0
                } else {
                    -1.0
                }
            }
            4 | 6 => self.held,
            _ => {
                // a cosine glide from the last random value to this cycle's
                let k = 0.5 - 0.5 * (t * std::f64::consts::PI).cos();
                self.last + (self.held - self.last) * k
            }
        };
        let w = if pv(p, 8) >= 0.5 && wave != 6 { w * 0.5 + 0.5 } else { w };
        let out = pv(p, 3) + pv(p, 2) * w;
        set(o, 0, Value::Control(if out.is_finite() { out } else { pv(p, 3) }));
    }
}

// --- noise channel ---

struct NoiseChannel {
    /// Position along the noise, in cycles; wrapped well inside `f32` precision.
    pos: f64,
}

fn noise_channel(_: &Setup) -> Box<dyn Processor> {
    Box::new(NoiseChannel { pos: 0.0 })
}

impl Processor for NoiseChannel {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut rate = ctl(i, 0, pv(p, 2)).clamp(0.0, 1000.0);
        if pv(p, 3) >= 0.5 {
            // in sync, the rate is in cycles per beat
            rate *= cx.bpm.clamp(1.0, 999.0) / 60.0;
        }
        let step = rate * cx.dt.max(0.0);
        self.pos = if step.is_finite() { (self.pos + step) % 65_536.0 } else { self.pos };
        let spec = crate::noise::Spec::new(pv(p, 0), pv(p, 1), pv(p, 4), pv(p, 5), 2.0, pv(p, 8));
        // a line through the field away from the lattice planes, so the value never sits at zero
        let n = crate::noise::sample(&spec, self.pos as f32, 0.371, 0.713);
        set(o, 0, Value::Control(pv(p, 7) + pv(p, 6) * (f64::from(n) * 2.0 - 1.0)));
    }
}

// --- envelope ---

struct Adsr {
    level: f64,
    gate_until: f64,
    stage: Stage,
    peak: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Release,
}

fn adsr(_: &Setup) -> Box<dyn Processor> {
    Box::new(Adsr { level: 0.0, gate_until: f64::NEG_INFINITY, stage: Stage::Idle, peak: 1.0 })
}

impl Processor for Adsr {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (a, d, s, r, len) = (pv(p, 0).max(1e-4), pv(p, 1).max(1e-4), pv(p, 2), pv(p, 3).max(1e-4), pv(p, 4));
        if let Some(e) = input(i, 0).events().iter().rev().find(|e| is_trigger(e)) {
            self.stage = Stage::Attack;
            self.gate_until = cx.time + len;
            self.peak = e.value.min(1.0);
        }
        let dt = cx.dt.max(0.0);
        if matches!(self.stage, Stage::Attack | Stage::Decay) && cx.time >= self.gate_until {
            self.stage = Stage::Release;
        }
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Attack => {
                self.level += dt / a * self.peak;
                if self.level >= self.peak {
                    self.level = self.peak;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                let target = s * self.peak;
                self.level = target + (self.level - target) * (-dt / d * 5.0).exp();
            }
            Stage::Release => {
                self.level *= (-dt / r * 5.0).exp();
                if self.level < 1e-5 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        set(o, 0, Value::Control(self.level));
    }
}

// --- map, math, smooth, mtof ---

struct Map;

fn map(_: &Setup) -> Box<dyn Processor> {
    Box::new(Map)
}

impl Processor for Map {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, 0.0);
        let (a, b, c, d) = (pv(p, 0), pv(p, 1), pv(p, 2), pv(p, 3));
        let span = b - a;
        let mut t = if span.abs() > 1e-12 { (x - a) / span } else { 0.0 };
        if pv(p, 4) >= 0.5 {
            t = t.clamp(0.0, 1.0);
        }
        set(o, 0, Value::Control(c + (d - c) * t));
    }
}

struct Math;

fn math(_: &Setup) -> Box<dyn Processor> {
    Box::new(Math)
}

impl Processor for Math {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let a = ctl(i, 0, pv(p, 1));
        let b = ctl(i, 1, pv(p, 2));
        let r = match count(pv(p, 0), 10) {
            0 => a + b,
            1 => a - b,
            2 => a * b,
            3 => {
                if b.abs() > 1e-12 {
                    a / b
                } else {
                    0.0
                }
            }
            4 => a.min(b),
            5 => a.max(b),
            6 => a.abs().powf(b.clamp(-64.0, 64.0)) * a.signum(),
            7 => {
                if b.abs() > 1e-12 {
                    a.rem_euclid(b.abs())
                } else {
                    0.0
                }
            }
            8 => (a + b) * 0.5,
            9 => (a - b).abs(),
            _ => a.atan2(b) / std::f64::consts::TAU,
        };
        set(o, 0, Value::Control(if r.is_finite() { r } else { 0.0 }));
    }
}

struct Smooth(Option<f64>);

fn smooth(_: &Setup) -> Box<dyn Processor> {
    Box::new(Smooth(None))
}

impl Processor for Smooth {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, self.0.unwrap_or(0.0));
        let k = 1.0 - (-cx.dt.max(0.0) / pv(p, 0).max(1e-4)).exp();
        let y = match self.0 {
            Some(y) => y + (x - y) * k,
            None => x,
        };
        self.0 = Some(y);
        set(o, 0, Value::Control(y));
    }
}

struct Mtof;

fn mtof(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mtof)
}

/// The frequency of MIDI note `n` (A4 = 69 = 440 Hz).
pub(crate) fn note_hz(n: f64) -> f64 {
    440.0 * 2f64.powf((n.clamp(-24.0, 160.0) - 69.0) / 12.0)
}

impl Processor for Mtof {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        set(o, 0, Value::Control(note_hz(ctl(i, 0, pv(p, 0)))));
    }
}

// --- events ---

struct Metro {
    next: Option<f64>,
}

fn metro(_: &Setup) -> Box<dyn Processor> {
    Box::new(Metro { next: None })
}

impl Processor for Metro {
    fn process(&mut self, cx: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let period = if pv(p, 1) >= 0.5 { pv(p, 0) * 60.0 / cx.bpm.clamp(1.0, 999.0) } else { pv(p, 0) };
        let period = period.max(1e-3);
        let end = cx.time + cx.dt.max(0.0);
        let mut next = self.next.unwrap_or(cx.time);
        if !next.is_finite() || next < cx.time - period * 4.0 {
            next = cx.time; // the transport jumped
        }
        let mut ev = Vec::new();
        while next < end && ev.len() < MAX_EVENTS {
            ev.push(Event { at: next, value: 1.0 });
            next += period;
        }
        self.next = Some(next);
        set(o, 0, Value::Events(ev));
    }
}

struct Counter(u64);

fn counter(_: &Setup) -> Box<dyn Processor> {
    Box::new(Counter(0))
}

impl Processor for Counter {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let len = count(pv(p, 0), 1_000_000).max(1) as u64;
        if triggered(input(i, 1)) {
            self.0 = 0;
        }
        let n = input(i, 0).events().iter().filter(|e| is_trigger(e)).count() as u64 % len;
        self.0 = if pv(p, 1) >= 0.5 { (self.0 % len + len - n) % len } else { (self.0 + n) % len };
        set(o, 0, Value::Control(self.0 as f64));
    }
}

struct Random {
    rng: Rng,
    value: Option<f64>,
}

fn random(s: &Setup) -> Box<dyn Processor> {
    Box::new(Random { rng: Rng::new(s.seed ^ 0xabcd), value: None })
}

impl Processor for Random {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (lo, hi) = (pv(p, 0), pv(p, 1));
        if self.value.is_none() || triggered(input(i, 0)) {
            self.value = Some(self.rng.unit());
        }
        let t = self.value.unwrap_or(0.0);
        set(o, 0, Value::Control(lo + (hi - lo) * t));
    }
}

struct Sequencer {
    step: usize,
    started: bool,
}

fn sequencer(_: &Setup) -> Box<dyn Processor> {
    Box::new(Sequencer { step: 0, started: false })
}

impl Processor for Sequencer {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let steps = count(pv(p, 0), 8).max(1);
        let trig: Vec<Event> = input(i, 0).events().iter().filter(|e| is_trigger(e)).take(MAX_EVENTS).copied().collect();
        for _ in &trig {
            if self.started {
                self.step = (self.step + 1) % steps;
            }
            self.started = true;
        }
        self.step %= steps;
        set(o, 0, Value::Control(pv(p, 1 + self.step)));
        set(o, 1, Value::Events(trig));
    }
}

/// Note-offs waiting for their time.
struct Notes {
    pending: Vec<(f64, u8)>,
}

fn notes(_: &Setup) -> Box<dyn Processor> {
    Box::new(Notes { pending: Vec::new() })
}

impl Processor for Notes {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let end = cx.time + cx.dt.max(0.0);
        let mut out = Vec::new();
        self.pending.retain(|(at, key)| {
            if *at < end || !at.is_finite() {
                out.push(Note { at: *at, key: *key, velocity: 0.0, on: false });
                false
            } else {
                true
            }
        });
        let key = ctl(i, 1, pv(p, 0)).round().clamp(0.0, 127.0) as u8;
        let velocity = pv(p, 2) as f32;
        for e in input(i, 0).events().iter().filter(|e| is_trigger(e)).take(64) {
            let at = if e.at.is_finite() { e.at } else { cx.time };
            out.push(Note { at, key, velocity: velocity * e.value.min(1.0) as f32, on: true });
            if self.pending.len() < MAX_EVENTS {
                self.pending.push((at + pv(p, 1), key));
            }
        }
        set(o, 0, Value::Midi(out));
    }
}

struct Text;

fn text(_: &Setup) -> Box<dyn Processor> {
    Box::new(Text)
}

impl Processor for Text {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let digits = count(pv(p, 0), 8);
        let s = match input(i, 0).control() {
            Some(v) => format!("{v:.digits$}"),
            None => "-".into(),
        };
        set(o, 0, Value::Data(Arc::from(s)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NONE;

    #[test]
    fn a_text_node_sends_what_was_typed() {
        let d = crate::def("data.note").unwrap();
        let mut p = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let texts = d.resolve_texts(&[("text".to_string(), "a red fox".to_string())].into_iter().collect());
        p.set_texts(&texts);
        let mut o = vec![Value::None];
        p.process(&Cx::at(0.0, 0.001, 0), &[], &[], &mut o);
        assert_eq!(o[0], Value::Data(Arc::from("a red fox")));
        // Absent texts read the default; hostile ones are cleaned.
        assert_eq!(d.resolve_texts(&Default::default()), vec![String::new()]);
        assert_eq!(d.resolve_texts(&[("text".to_string(), "x\u{7}y".to_string())].into_iter().collect()), vec!["xy".to_string()]);
    }

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 3 }
    }

    #[test]
    fn a_noise_channel_wanders_inside_its_depth_and_follows_the_tempo() {
        let d = crate::def("control.noise").unwrap();
        let p = d.resolve(&[("depth".to_string(), 2.0), ("offset".to_string(), 5.0)].into_iter().collect());
        let mut n = noise_channel(&setup());
        let mut o = vec![Value::None];
        let mut vals = Vec::new();
        for k in 0..2000 {
            n.process(&Cx::at(k as f64 * 0.01, 0.01, 0), &p, &[], &mut o);
            vals.push(o[0].control().unwrap());
        }
        assert!(vals.iter().all(|v| (3.0..=7.0).contains(v)), "left offset ± depth");
        let steps: f64 = vals.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(steps < 0.5, "jumps by {steps}");
        assert!(vals.iter().any(|v| (v - vals[0]).abs() > 0.3), "does not wander");
        // synced, a faster tempo moves further in the same time
        let synced = d.resolve(&[("sync".to_string(), 1.0), ("rate".to_string(), 0.25)].into_iter().collect());
        let travel = |bpm: f64| {
            let mut n = noise_channel(&setup());
            let mut o = vec![Value::None];
            let mut path = 0.0;
            let mut last = None;
            for k in 0..3000 {
                let cx = Cx { bpm, ..Cx::at(k as f64 * 0.01, 0.01, 0) };
                n.process(&cx, &synced, &[], &mut o);
                let v = o[0].control().unwrap();
                path += last.map_or(0.0, |l: f64| (v - l).abs());
                last = Some(v);
            }
            path
        };
        assert!(travel(180.0) > travel(60.0));
    }

    /// Runs an LFO with `set` over its defaults for `seconds` at `bpm` in 1 ms ticks, the `in`
    /// input reading `input(t)`; returns every tick's value.
    fn lfo_run(set: &[(&str, f64)], bpm: f64, seconds: f64, input: impl Fn(f64) -> f64) -> Vec<f64> {
        let d = crate::def("control.lfo").unwrap();
        let p = d.resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect());
        let mut l = lfo(&setup());
        let mut o = vec![Value::None];
        (0..(seconds * 1000.0) as usize)
            .map(|k| {
                let t = k as f64 * 0.001;
                let inp = Value::Control(input(t));
                l.process(&Cx { bpm, ..Cx::at(t, 0.001, 0) }, &p, &[&NONE, &NONE, &inp], &mut o);
                o[0].control().unwrap()
            })
            .collect()
    }

    /// The ticks at which a saw falls back, i.e. a new cycle starts.
    fn cycle_starts(v: &[f64]) -> Vec<usize> {
        v.windows(2).enumerate().filter(|(_, w)| w[1] < w[0] - 0.5).map(|(k, _)| k + 1).collect()
    }

    #[test]
    fn a_synced_lfo_cycles_once_per_note_length_at_the_tempo() {
        // a quarter note at 120 BPM is half a second; at 90 BPM two thirds of one
        for (bpm, quarter) in [(120.0, 500.0), (90.0, 666.7)] {
            let v = lfo_run(&[("wave", 2.0), ("sync", 1.0), ("division", 5.0)], bpm, 3.0, |_| 0.0);
            let starts = cycle_starts(&v);
            assert!(starts.len() >= 3, "{bpm}: {starts:?}");
            for w in starts.windows(2) {
                assert!(((w[1] - w[0]) as f64 - quarter).abs() < 2.0, "{bpm}: a cycle of {} ms", w[1] - w[0]);
            }
        }
        // one bar is four quarters
        let bar = cycle_starts(&lfo_run(&[("wave", 2.0), ("sync", 1.0), ("division", 3.0)], 120.0, 5.0, |_| 0.0));
        assert!(bar.windows(2).all(|w| ((w[1] - w[0]) as f64 - 2000.0).abs() < 2.0), "{bar:?}");
    }

    #[test]
    fn sample_and_hold_holds_its_input_for_a_cycle() {
        // a ramp sampled at 4 Hz: the output steps once a cycle and holds between
        let v = lfo_run(&[("wave", 6.0), ("rate", 4.0)], 120.0, 2.0, |t| t * 10.0);
        let steps = v.windows(2).filter(|w| w[1] != w[0]).count();
        assert!((6..=9).contains(&steps), "{steps} steps in two seconds at 4 Hz");
        assert!(v.windows(2).all(|w| w[1] >= w[0]), "it follows the rising input");
        assert!((v[v.len() - 1] - 19.0).abs() < 3.0, "the last hold is near the input: {}", v[v.len() - 1]);
    }

    #[test]
    fn smooth_random_glides_and_unipolar_stays_above_the_offset() {
        let v = lfo_run(&[("wave", 5.0), ("rate", 2.0)], 120.0, 4.0, |_| 0.0);
        assert!(v.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05), "smooth random jumps");
        assert!(v.iter().any(|x| (x - v[0]).abs() > 0.2));
        let u = lfo_run(&[("polarity", 1.0), ("offset", 2.0)], 120.0, 3.0, |_| 0.0);
        assert!(u.iter().all(|x| (2.0..=3.0).contains(x)), "unipolar left offset..offset+depth");
    }

    #[test]
    fn a_reset_restarts_the_cycle_and_pulse_width_shapes_the_square() {
        let d = crate::def("control.lfo").unwrap();
        let p = d.resolve(&[("wave".to_string(), 2.0), ("rate".to_string(), 1.0)].into_iter().collect());
        let mut l = lfo(&setup());
        let mut o = vec![Value::None];
        for k in 0..700 {
            l.process(&Cx::at(k as f64 * 0.001, 0.001, 0), &p, &[], &mut o);
        }
        assert!(o[0].control().unwrap() > 0.3);
        let hit = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        l.process(&Cx::at(0.7, 0.001, 0), &p, &[&NONE, &hit], &mut o);
        assert!(o[0].control().unwrap() < -0.9, "a reset starts the saw again");
        let high = |width: f64| lfo_run(&[("wave", 3.0), ("rate", 1.0), ("width", width)], 120.0, 2.0, |_| 0.0).iter().filter(|x| **x > 0.0).count();
        assert!(high(0.2) * 3 < high(0.8), "pulse width");
    }

    #[test]
    fn a_metronome_ticks_on_the_beat() {
        let mut m = metro(&setup());
        let mut total = 0;
        for k in 0..2000 {
            let mut o = vec![Value::None];
            m.process(&Cx::at(f64::from(k) / 1000.0, 0.001, 0), &[1.0, 1.0], &[], &mut o);
            total += o[0].events().len();
        }
        assert_eq!(total, 4, "two seconds at 120 BPM");
    }

    #[test]
    fn an_envelope_rises_and_falls() {
        let mut env = adsr(&setup());
        let trig = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        let p = [0.01, 0.05, 0.5, 0.05, 0.1];
        let mut o = vec![Value::None];
        let mut max = 0.0f64;
        for k in 0..1000 {
            let ins: [&Value; 1] = [if k == 0 { &trig } else { &crate::NONE }];
            env.process(&Cx::at(f64::from(k) / 1000.0, 0.001, 0), &p, &ins, &mut o);
            max = max.max(o[0].control().unwrap());
        }
        assert!(max > 0.95);
        assert!(o[0].control().unwrap() < 0.01);
    }

    #[test]
    fn the_sequencer_steps_and_notes_end() {
        let mut s = sequencer(&setup());
        let trig = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        let p = [3.0, 10.0, 20.0, 30.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut seen = Vec::new();
        for _ in 0..4 {
            let mut o = vec![Value::None, Value::None];
            s.process(&Cx::at(0.0, 0.001, 0), &p, &[&trig], &mut o);
            seen.push(o[0].control().unwrap());
        }
        assert_eq!(seen, vec![10.0, 20.0, 30.0, 10.0]);
        let mut n = notes(&setup());
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 0.001, 0), &[60.0, 0.01, 1.0], &[&trig], &mut o);
        assert!(o[0].notes()[0].on);
        n.process(&Cx::at(0.02, 0.001, 0), &[60.0, 0.01, 1.0], &[], &mut o);
        assert!(!o[0].notes()[0].on);
    }
}
