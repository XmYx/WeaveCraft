//! Simple operators on control values and events: one-input functions, clamp and wrap,
//! quantise, compare, logic, select, slew and lag, sample and hold, and the event makers that
//! turn a value into triggers (a threshold crossing, a change) or triggers into a value (a
//! toggle). All run on the control clock and allocate nothing once running: event outputs reuse
//! the previous tick's list.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::control::is_trigger;
use crate::value::MAX_EVENTS;
use crate::{Cx, Event, Family, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place(family: Family) -> Place {
    Place { family, workspace: Workspace::Live, clock: Clock::Control }
}

/// The one-input functions of the Function node, in its choice order.
pub(crate) const FUNCTIONS: &[&str] = &[
    "Absolute",
    "Negate",
    "Reciprocal",
    "Square root",
    "Square",
    "Exponential",
    "Natural log",
    "Sine (turns)",
    "Cosine (turns)",
    "Floor",
    "Ceiling",
    "Round",
    "Fraction",
    "Sign",
    "One minus",
    "Decibels to gain",
    "Gain to decibels",
];

const RANGE: f64 = 1.0e6;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let c = || place(Family::Control);
    let e = || place(Family::Events);
    v.push(
        NodeDef::new(
            "control.function",
            "Function",
            c(),
            "Applies one function to a value: absolute, negate, square root, sine, round, decibels and more.",
            function,
        )
        .i("in", K::Control)
        .o("out", K::Control)
        .c("op", "Function", 0, FUNCTIONS)
        .p("in", "In", 0.0, -RANGE, RANGE),
    );
    v.push(
        NodeDef::new("control.clamp", "Clamp", c(), "Keeps a value inside a range: held at the ends, wrapped around, or folded back.", clamp)
            .i("in", K::Control)
            .i("min", K::Control)
            .i("max", K::Control)
            .o("out", K::Control)
            .c("mode", "Mode", 0, &["Clamp", "Wrap", "Fold"])
            .p("min", "Min", 0.0, -RANGE, RANGE)
            .p("max", "Max", 1.0, -RANGE, RANGE),
    );
    v.push(
        NodeDef::new("control.quantise", "Quantise", c(), "Snaps a value to steps of a set size from an offset, rounding, down or up.", quantise)
            .i("in", K::Control)
            .i("step", K::Control)
            .o("out", K::Control)
            .p("step", "Step", 0.25, 0.0, RANGE)
            .p("offset", "Offset", 0.0, -RANGE, RANGE)
            .c("mode", "Mode", 0, &["Nearest", "Down", "Up"]),
    );
    v.push(
        NodeDef::new("control.compare", "Compare", c(), "Compares a with b and gives 1 when the test holds, else 0.", compare)
            .i("a", K::Control)
            .i("b", K::Control)
            .o("out", K::Control)
            .c("op", "Test", 0, &["a = b", "a ≠ b", "a < b", "a ≤ b", "a > b", "a ≥ b"])
            .p("a", "A", 0.0, -RANGE, RANGE)
            .p("b", "B", 0.5, -RANGE, RANGE)
            .p("tolerance", "Tolerance", 1.0e-6, 0.0, RANGE),
    );
    v.push(
        NodeDef::new("control.logic", "Logic", c(), "Treats values above the threshold as true and gives 1 or 0: and, or, exclusive or, not.", logic)
            .i("a", K::Control)
            .i("b", K::Control)
            .o("out", K::Control)
            .c("op", "Operation", 0, &["And", "Or", "Exclusive or", "Not and", "Not or", "Not a"])
            .p("threshold", "Threshold", 0.5, -RANGE, RANGE),
    );
    v.push(
        NodeDef::new("control.select", "Select", c(), "Picks one of four values by an index, or fades between neighbours.", select)
            .i("index", K::Control)
            .i("in 1", K::Control)
            .i("in 2", K::Control)
            .i("in 3", K::Control)
            .i("in 4", K::Control)
            .o("out", K::Control)
            .p("index", "Index", 0.0, 0.0, 3.0)
            .c("mode", "Mode", 0, &["Switch", "Fade"])
            .p("v1", "Value 1", 0.0, -RANGE, RANGE)
            .p("v2", "Value 2", 0.25, -RANGE, RANGE)
            .p("v3", "Value 3", 0.5, -RANGE, RANGE)
            .p("v4", "Value 4", 1.0, -RANGE, RANGE),
    );
    v.push(
        NodeDef::new("control.slew", "Slew", c(), "Follows its input at no more than a set rate up and a set rate down (units a second).", slew)
            .i("in", K::Control)
            .o("out", K::Control)
            .plog("up", "Rise (per s)", 1.0, 1.0e-4, RANGE)
            .plog("down", "Fall (per s)", 1.0, 1.0e-4, RANGE),
    );
    v.push(
        NodeDef::new("control.lag", "Lag", c(), "Glides towards its input with separate rise and fall times, like a meter's ballistics.", lag)
            .i("in", K::Control)
            .o("out", K::Control)
            .plog("rise", "Rise (s)", 0.01, 0.0005, 60.0)
            .plog("fall", "Fall (s)", 0.3, 0.0005, 60.0),
    );
    v.push(
        NodeDef::new(
            "control.hold",
            "Sample and Hold",
            c(),
            "Holds its input at each trigger, or follows it while the gate is open and holds when it closes.",
            hold,
        )
        .i("in", K::Control)
        .i("trigger", K::Events)
        .i("gate", K::Control)
        .o("out", K::Control)
        .c("mode", "Mode", 0, &["Sample on trigger", "Track while gate open"]),
    );
    v.push(
        NodeDef::new("events.trigger", "Trigger", e(), "Fires a trigger when a value crosses a threshold: rising, falling or both, with hysteresis.", trigger)
            .i("in", K::Control)
            .o("trigger", K::Events)
            .o("state", K::Control)
            .p("threshold", "Threshold", 0.5, -RANGE, RANGE)
            .p("hysteresis", "Hysteresis", 0.01, 0.0, RANGE)
            .c("edge", "Edge", 0, &["Rising", "Falling", "Both"]),
    );
    v.push(
        NodeDef::new("events.change", "Change", e(), "Fires a trigger whenever a value moves by more than a tolerance, and gives how far it moved.", change)
            .i("in", K::Control)
            .o("trigger", K::Events)
            .o("delta", K::Control)
            .p("tolerance", "Tolerance", 1.0e-6, 0.0, RANGE),
    );
    v.push(
        NodeDef::new("events.toggle", "Toggle", e(), "Each trigger flips its value between 0 and 1; reset sets it back to its start.", toggle)
            .i("trigger", K::Events)
            .i("reset", K::Events)
            .o("value", K::Control)
            .c("start", "Starts", 0, &["Off", "On"]),
    );
}

/// A finite result, or 0.
fn fin(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// Output `i` as an event list, cleared, reusing its allocation.
pub(crate) fn events_out(o: &mut [Value], i: usize) -> Option<&mut Vec<Event>> {
    let slot = o.get_mut(i)?;
    if !matches!(slot, Value::Events(_)) {
        *slot = Value::Events(Vec::new());
    }
    match slot {
        Value::Events(v) => {
            v.clear();
            Some(v)
        }
        _ => None,
    }
}

fn push(list: Option<&mut Vec<Event>>, e: Event) {
    if let Some(l) = list
        && l.len() < MAX_EVENTS
    {
        l.push(e);
    }
}

fn triggered(v: &Value) -> bool {
    v.events().iter().any(is_trigger)
}

// --- function ---

struct Function;

fn function(_: &Setup) -> Box<dyn Processor> {
    Box::new(Function)
}

/// Function `op` (an index into [`FUNCTIONS`]) of `x`, finite.
pub(crate) fn apply_function(op: usize, x: f64) -> f64 {
    use std::f64::consts::TAU;
    let r = match op {
        0 => x.abs(),
        1 => -x,
        2 => {
            if x.abs() > 1e-12 {
                1.0 / x
            } else {
                0.0
            }
        }
        3 => x.max(0.0).sqrt(),
        4 => x * x,
        5 => x.min(700.0).exp(),
        6 => {
            if x > 0.0 {
                x.ln()
            } else {
                0.0
            }
        }
        7 => (x * TAU).sin(),
        8 => (x * TAU).cos(),
        9 => x.floor(),
        10 => x.ceil(),
        11 => x.round(),
        12 => x - x.floor(),
        13 => {
            if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        14 => 1.0 - x,
        15 => 10f64.powf(x.clamp(-400.0, 400.0) / 20.0),
        _ => 20.0 * x.abs().max(1e-12).log10(),
    };
    fin(r)
}

impl Processor for Function {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let op = count(pv(p, 0), FUNCTIONS.len() - 1);
        set(o, 0, Value::Control(apply_function(op, ctl(i, 0, pv(p, 1)))));
    }
}

// --- clamp ---

struct ClampOp;

fn clamp(_: &Setup) -> Box<dyn Processor> {
    Box::new(ClampOp)
}

/// `x` kept inside `lo..=hi` by `mode` (0 clamp, 1 wrap, 2 fold); the ends may come in either
/// order.
pub(crate) fn keep_in(x: f64, lo: f64, hi: f64, mode: usize) -> f64 {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    let span = hi - lo;
    if !x.is_finite() || span.is_nan() {
        return lo;
    }
    if span <= 1e-12 {
        return lo;
    }
    let r = match mode {
        0 => x.clamp(lo, hi),
        1 => lo + (x - lo).rem_euclid(span),
        _ => {
            let t = (x - lo).rem_euclid(2.0 * span);
            lo + if t > span { 2.0 * span - t } else { t }
        }
    };
    if r.is_finite() { r.clamp(lo, hi) } else { lo }
}

impl Processor for ClampOp {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, 0.0);
        let (lo, hi) = (ctl(i, 1, pv(p, 1)), ctl(i, 2, pv(p, 2)));
        set(o, 0, Value::Control(fin(keep_in(x, lo, hi, count(pv(p, 0), 2)))));
    }
}

// --- quantise ---

struct Quantise;

fn quantise(_: &Setup) -> Box<dyn Processor> {
    Box::new(Quantise)
}

impl Processor for Quantise {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, 0.0);
        let step = ctl(i, 1, pv(p, 0)).abs();
        let off = pv(p, 1);
        let y = if step > 1e-12 {
            let t = (x - off) / step;
            let n = match count(pv(p, 2), 2) {
                0 => t.round(),
                1 => t.floor(),
                _ => t.ceil(),
            };
            off + n * step
        } else {
            x
        };
        set(o, 0, Value::Control(fin(y)));
    }
}

// --- compare, logic ---

struct Compare;

fn compare(_: &Setup) -> Box<dyn Processor> {
    Box::new(Compare)
}

impl Processor for Compare {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let a = ctl(i, 0, pv(p, 1));
        let b = ctl(i, 1, pv(p, 2));
        let tol = pv(p, 3).abs();
        let eq = (a - b).abs() <= tol;
        let r = match count(pv(p, 0), 5) {
            0 => eq,
            1 => !eq,
            2 => a < b && !eq,
            3 => a < b || eq,
            4 => a > b && !eq,
            _ => a > b || eq,
        };
        set(o, 0, Value::Control(if r { 1.0 } else { 0.0 }));
    }
}

struct Logic;

fn logic(_: &Setup) -> Box<dyn Processor> {
    Box::new(Logic)
}

impl Processor for Logic {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let th = pv(p, 1);
        let a = ctl(i, 0, 0.0) > th;
        let b = ctl(i, 1, 0.0) > th;
        let r = match count(pv(p, 0), 5) {
            0 => a && b,
            1 => a || b,
            2 => a != b,
            3 => !(a && b),
            4 => !(a || b),
            _ => !a,
        };
        set(o, 0, Value::Control(if r { 1.0 } else { 0.0 }));
    }
}

// --- select ---

struct Select;

fn select(_: &Setup) -> Box<dyn Processor> {
    Box::new(Select)
}

impl Processor for Select {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let vals = [ctl(i, 1, pv(p, 2)), ctl(i, 2, pv(p, 3)), ctl(i, 3, pv(p, 4)), ctl(i, 4, pv(p, 5))];
        let idx = ctl(i, 0, pv(p, 0)).clamp(0.0, 3.0);
        let y = if pv(p, 1) >= 0.5 {
            let k = (idx.floor() as usize).min(2);
            let t = idx - k as f64;
            vals[k] + (vals[k + 1] - vals[k]) * t
        } else {
            vals[(idx.round() as usize).min(3)]
        };
        set(o, 0, Value::Control(fin(y)));
    }
}

// --- slew, lag ---

struct Slew(Option<f64>);

fn slew(_: &Setup) -> Box<dyn Processor> {
    Box::new(Slew(None))
}

impl Processor for Slew {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, self.0.unwrap_or(0.0));
        let dt = cx.dt.max(0.0);
        let y = match self.0 {
            Some(y) => {
                let d = x - y;
                let step = if d > 0.0 { pv(p, 0) * dt } else { pv(p, 1) * dt };
                y + d.clamp(-step.abs(), step.abs())
            }
            None => x,
        };
        let y = fin(y);
        self.0 = Some(y);
        set(o, 0, Value::Control(y));
    }
}

struct Lag(Option<f64>);

fn lag(_: &Setup) -> Box<dyn Processor> {
    Box::new(Lag(None))
}

impl Processor for Lag {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, self.0.unwrap_or(0.0));
        let y = match self.0 {
            Some(y) => {
                let time = if x > y { pv(p, 0) } else { pv(p, 1) };
                let k = 1.0 - (-cx.dt.max(0.0) / time.max(1e-4)).exp();
                y + (x - y) * k
            }
            None => x,
        };
        let y = fin(y);
        self.0 = Some(y);
        set(o, 0, Value::Control(y));
    }
}

// --- sample and hold ---

struct Hold(f64);

fn hold(_: &Setup) -> Box<dyn Processor> {
    Box::new(Hold(0.0))
}

impl Processor for Hold {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let x = ctl(i, 0, self.0);
        let take = if pv(p, 0) >= 0.5 { ctl(i, 2, 0.0) > 0.5 } else { triggered(input(i, 1)) };
        if take {
            self.0 = x;
        }
        set(o, 0, Value::Control(self.0));
    }
}

// --- trigger, change, toggle ---

struct Trigger {
    high: Option<bool>,
}

fn trigger(_: &Setup) -> Box<dyn Processor> {
    Box::new(Trigger { high: None })
}

impl Processor for Trigger {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let th = pv(p, 0);
        let hy = pv(p, 1).abs() * 0.5;
        let edge = count(pv(p, 2), 2);
        let list = events_out(o, 0);
        match input(i, 0).control() {
            Some(x) => {
                let was = self.high;
                let now = match was {
                    Some(true) => x > th - hy,
                    Some(false) => x >= th + hy,
                    None => x >= th,
                };
                self.high = Some(now);
                let fire = match (was, now) {
                    (Some(false), true) => edge != 1,
                    (Some(true), false) => edge != 0,
                    _ => false,
                };
                if fire {
                    push(list, Event { at: cx.time, value: 1.0 });
                }
            }
            None => self.high = None,
        }
        set(o, 1, Value::Control(if self.high == Some(true) { 1.0 } else { 0.0 }));
    }
}

struct Change(Option<f64>);

fn change(_: &Setup) -> Box<dyn Processor> {
    Box::new(Change(None))
}

impl Processor for Change {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let list = events_out(o, 0);
        let mut delta = 0.0;
        if let Some(x) = input(i, 0).control() {
            match self.0 {
                Some(last) if (x - last).abs() > pv(p, 0).abs() => {
                    delta = x - last;
                    self.0 = Some(x);
                    push(list, Event { at: cx.time, value: 1.0 });
                }
                Some(_) => {}
                None => self.0 = Some(x),
            }
        }
        set(o, 1, Value::Control(fin(delta)));
    }
}

struct Toggle(Option<bool>);

fn toggle(_: &Setup) -> Box<dyn Processor> {
    Box::new(Toggle(None))
}

impl Processor for Toggle {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let start = pv(p, 0) >= 0.5;
        let mut on = self.0.unwrap_or(start);
        if triggered(input(i, 1)) {
            on = start;
        }
        let flips = input(i, 0).events().iter().filter(|e| is_trigger(e)).count();
        if flips % 2 == 1 {
            on = !on;
        }
        self.0 = Some(on);
        set(o, 0, Value::Control(if on { 1.0 } else { 0.0 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 3 }
    }

    /// Runs a processor once at time `t` with `params` and `inputs`, giving its outputs.
    fn run(p: &mut Box<dyn Processor>, t: f64, params: &[f64], inputs: &[&Value], outs: usize) -> Vec<Value> {
        let mut o = vec![Value::None; outs];
        p.process(&Cx::at(t, 0.001, 0), params, inputs, &mut o);
        o
    }

    fn defaults(kind: &str) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&Default::default())
    }

    #[test]
    fn functions_are_finite_everywhere_and_invert_where_they_should() {
        for (op, name) in FUNCTIONS.iter().enumerate() {
            for x in [-1.0e300, -3.0, -0.0, 0.0, 1.0e-300, 0.25, 7.0, 1.0e300] {
                assert!(apply_function(op, x).is_finite(), "{name} of {x}");
            }
        }
        // decibels and gain undo each other
        let g = apply_function(15, -6.0);
        assert!(g < 1.0 && g > 0.0);
        assert!((apply_function(16, g) + 6.0).abs() < 1e-9);
        assert!(apply_function(12, -0.25) >= 0.0, "a fraction is never negative");
    }

    #[test]
    fn wrap_and_fold_stay_inside_and_fold_is_continuous() {
        for mode in 0..3 {
            for k in -200..200 {
                let x = f64::from(k) * 0.037;
                let y = keep_in(x, 2.0, -1.0, mode);
                assert!((-1.0..=2.0).contains(&y), "mode {mode}: {x} → {y}");
            }
        }
        // folding never jumps
        let mut last = keep_in(-5.0, 0.0, 1.0, 2);
        for k in 1..1000 {
            let y = keep_in(-5.0 + f64::from(k) * 0.01, 0.0, 1.0, 2);
            assert!((y - last).abs() < 0.011);
            last = y;
        }
    }

    #[test]
    fn quantise_snaps_to_steps_in_the_asked_direction() {
        let mut q = quantise(&setup());
        // 0.65 lies between the steps 0.6 and 0.85 of a 0.25 grid from 0.1
        let x = Value::Control(0.65);
        let get = |q: &mut Box<dyn Processor>, mode: f64| run(q, 0.0, &[0.25, 0.1, mode], &[&x], 1)[0].control().unwrap();
        let (near, down, up) = (get(&mut q, 0.0), get(&mut q, 1.0), get(&mut q, 2.0));
        assert!(down <= 0.65 && up >= 0.65 && down < up);
        assert!((near - 0.65).abs() <= 0.125 + 1e-9);
        for y in [near, down, up] {
            let steps = (y - 0.1) / 0.25;
            assert!((steps - steps.round()).abs() < 1e-9, "{y} is on the grid");
        }
    }

    #[test]
    fn compare_and_logic_agree_with_their_names() {
        let mut c = compare(&setup());
        let (one, two) = (Value::Control(1.0), Value::Control(2.0));
        let res: Vec<f64> = (0..6).map(|op| run(&mut c, 0.0, &[f64::from(op), 0.0, 0.0, 1e-6], &[&one, &two], 1)[0].control().unwrap()).collect();
        assert_eq!(res, vec![0.0, 1.0, 1.0, 1.0, 0.0, 0.0]);
        let mut l = logic(&setup());
        let (t, f) = (Value::Control(1.0), Value::Control(0.0));
        let xor = |l: &mut Box<dyn Processor>, a: &Value, b: &Value| run(l, 0.0, &[2.0, 0.5], &[a, b], 1)[0].control().unwrap();
        assert_eq!([xor(&mut l, &t, &f), xor(&mut l, &t, &t), xor(&mut l, &f, &f)], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn select_switches_and_fades_between_its_inputs() {
        let mut s = select(&setup());
        let mut p = defaults("control.select");
        let idx = Value::Control(1.6);
        let ins = [&idx, &crate::NONE, &crate::NONE, &crate::NONE, &crate::NONE];
        let switched = run(&mut s, 0.0, &p, &ins, 1)[0].control().unwrap();
        assert_eq!(switched, p[4], "1.6 rounds to the third value");
        p[1] = 1.0;
        let faded = run(&mut s, 0.0, &p, &ins, 1)[0].control().unwrap();
        assert!(faded > p[3] && faded < p[4], "fade sits between the second and third values");
    }

    #[test]
    fn slew_is_rate_limited_and_lag_falls_slower_than_it_rises() {
        let mut s = slew(&setup());
        let (zero, one) = (Value::Control(0.0), Value::Control(1.0));
        run(&mut s, 0.0, &[2.0, 2.0], &[&zero], 1);
        let mut y = 0.0;
        for k in 0..100 {
            y = run(&mut s, f64::from(k) * 0.001, &[2.0, 2.0], &[&one], 1)[0].control().unwrap();
        }
        assert!(y > 0.15 && y < 0.25, "0.1 s at 2 a second is about 0.2, got {y}");
        let mut l = lag(&setup());
        let mut rise = 0.0;
        run(&mut l, 0.0, &[0.01, 0.5], &[&zero], 1);
        for k in 0..20 {
            rise = run(&mut l, f64::from(k) * 0.001, &[0.01, 0.5], &[&one], 1)[0].control().unwrap();
        }
        let mut fall = 0.0;
        for k in 0..20 {
            fall = run(&mut l, f64::from(k) * 0.001, &[0.01, 0.5], &[&zero], 1)[0].control().unwrap();
        }
        assert!(rise > 0.8, "a short rise gets most of the way: {rise}");
        assert!(fall > 0.5 * rise, "a long fall keeps most of it: {fall}");
    }

    #[test]
    fn sample_and_hold_keeps_the_value_from_the_trigger() {
        let mut h = hold(&setup());
        let trig = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        let a = Value::Control(0.3);
        let b = Value::Control(0.9);
        assert_eq!(run(&mut h, 0.0, &[0.0], &[&a, &trig], 1)[0].control(), Some(0.3));
        assert_eq!(run(&mut h, 0.001, &[0.0], &[&b, &crate::NONE], 1)[0].control(), Some(0.3), "no trigger, the value holds");
        let open = Value::Control(1.0);
        assert_eq!(run(&mut h, 0.002, &[1.0], &[&b, &crate::NONE, &open], 1)[0].control(), Some(0.9), "an open gate tracks");
    }

    #[test]
    fn a_trigger_fires_once_per_crossing_and_ignores_jitter_inside_the_hysteresis() {
        let wave = [0.0, 0.45, 0.55, 0.45, 0.55, 0.7, 0.2, 0.0, 0.7];
        let fires = |edge: f64| {
            let mut t = trigger(&setup());
            let mut n = 0;
            for (k, x) in wave.iter().enumerate() {
                let v = Value::Control(*x);
                n += run(&mut t, k as f64 * 0.001, &[0.5, 0.2, edge], &[&v], 2)[0].events().len();
            }
            n
        };
        assert_eq!(fires(0.0), 2, "two clean rises: the jitter around 0.5 is inside the hysteresis");
        assert!(fires(2.0) > fires(0.0), "both edges fire more than rising alone");
    }

    #[test]
    fn change_and_toggle() {
        let mut c = change(&setup());
        let mut n = 0;
        for x in [0.0, 0.0, 0.5, 0.5, 0.5, 1.0] {
            let v = Value::Control(x);
            n += run(&mut c, 0.0, &[1e-6], &[&v], 2)[0].events().len();
        }
        assert_eq!(n, 2);
        let mut t = toggle(&setup());
        let trig = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        let a = run(&mut t, 0.0, &[0.0], &[&trig], 1)[0].control();
        let b = run(&mut t, 0.0, &[0.0], &[&trig], 1)[0].control();
        assert_eq!((a, b), (Some(1.0), Some(0.0)));
        let reset = run(&mut t, 0.0, &[0.0], &[&trig, &trig], 1)[0].control();
        assert_eq!(reset, Some(1.0), "reset then a flip");
    }

    #[test]
    fn event_outputs_reuse_their_list() {
        let mut t = trigger(&setup());
        let mut o = vec![Value::Events(Vec::with_capacity(8)), Value::None];
        let lo = Value::Control(0.0);
        let hi = Value::Control(1.0);
        t.process(&Cx::at(0.0, 0.001, 0), &[0.5, 0.0, 0.0], &[&lo], &mut o);
        let ptr = match &o[0] {
            Value::Events(v) => v.as_ptr(),
            _ => panic!("events"),
        };
        t.process(&Cx::at(0.001, 0.001, 0), &[0.5, 0.0, 0.0], &[&hi], &mut o);
        match &o[0] {
            Value::Events(v) => {
                assert_eq!(v.len(), 1);
                assert_eq!(v.as_ptr(), ptr, "no new allocation");
            }
            _ => panic!("events"),
        }
    }
}
