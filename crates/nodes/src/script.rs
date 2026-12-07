//! Nodes that run a typed expression ([`crate::expr`]): a control value computed from its inputs
//! and the transport, and an audio node whose expression runs once per sample.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::expr::{ExprError, Program};
use crate::script_lang::Script;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, ctl, finite, input, pv, set};

/// What a control expression can read: its four inputs, the transport time in seconds and in
/// beats, the tempo and the tick's length.
pub const CONTROL_VARS: [&str; 8] = ["a", "b", "c", "d", "t", "beat", "bpm", "dt"];
/// What an audio expression can read per sample: the input sample `x`, its own last output `y`,
/// the time `t`, the sample rate `sr`, two control inputs, the transport position in beats, eight
/// state registers `s0`..`s7` that keep their values from sample to sample, and the last four
/// input samples `x1`..`x4`.
pub const AUDIO_VARS: [&str; 19] = ["x", "y", "t", "sr", "a", "b", "beat", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "x1", "x2", "x3", "x4"];
/// Where the state registers start in [`AUDIO_VARS`].
const STATE_AT: usize = 7;
/// How many state registers there are.
const STATES: usize = 8;
/// Where the input history starts in [`AUDIO_VARS`].
const HISTORY_AT: usize = 15;
/// The most lines one audio expression may have.
const MAX_LINES: usize = 32;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "control.expr",
            "Expression",
            Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control },
            "Computes a value from a typed expression over its inputs a to d, the time t, beat and bpm.",
            control,
        )
        .i("a", K::Control)
        .i("b", K::Control)
        .i("c", K::Control)
        .i("d", K::Control)
        .o("value", K::Control)
        .p("a", "A", 0.0, -1.0e6, 1.0e6)
        .p("b", "B", 0.0, -1.0e6, 1.0e6)
        .p("c", "C", 0.0, -1.0e6, 1.0e6)
        .p("d", "D", 0.0, -1.0e6, 1.0e6)
        .t("expr", "Expression", CONTROL_DEFAULT, false),
    );
    v.push(
        NodeDef::new(
            "audio.expr",
            "Audio Expression",
            Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio },
            "Runs a typed expression once per sample: x is the input, y the last output, t the time.",
            audio,
        )
        .i("in", K::Audio)
        .i("a", K::Control)
        .i("b", K::Control)
        .o("out", K::Audio)
        .p("a", "A", 0.0, -1.0e6, 1.0e6)
        .p("b", "B", 0.0, -1.0e6, 1.0e6)
        .t("expr", "Expression", AUDIO_DEFAULT, true),
    );
    v.push(
        NodeDef::new(
            "control.script",
            "Script",
            Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control },
            "Runs a typed script each tick: variables that keep their values, if and else, repeat loops, four inputs and four outputs.",
            script,
        )
        .i("a", K::Control)
        .i("b", K::Control)
        .i("c", K::Control)
        .i("d", K::Control)
        .o("out1", K::Control)
        .o("out2", K::Control)
        .o("out3", K::Control)
        .o("out4", K::Control)
        .p("a", "A", 0.0, -1.0e6, 1.0e6)
        .p("b", "B", 0.0, -1.0e6, 1.0e6)
        .p("c", "C", 0.0, -1.0e6, 1.0e6)
        .p("d", "D", 0.0, -1.0e6, 1.0e6)
        .t("script", "Script", SCRIPT_DEFAULT, true),
    );
}

/// The Script node: a compiled [`Script`] and, when the typed one did not compile, why.
struct ScriptNode {
    script: Script,
    problem: Option<String>,
}

fn script(_: &Setup) -> Box<dyn Processor> {
    let mut n = ScriptNode { script: empty_script(), problem: None };
    n.load(SCRIPT_DEFAULT);
    Box::new(n)
}

fn empty_script() -> Script {
    Script::empty()
}

impl ScriptNode {
    fn load(&mut self, src: &str) {
        match Script::compile(src) {
            Ok(mut s) => {
                // an edited script keeps the values of the variables it still has
                s.take_values(&self.script);
                self.script = s;
                self.problem = None;
            }
            Err(e) => {
                self.script = empty_script();
                self.problem = Some(format!("the script does not work: {e}"));
            }
        }
    }
}

impl Processor for ScriptNode {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let ins = [ctl(i, 0, pv(p, 0)), ctl(i, 1, pv(p, 1)), ctl(i, 2, pv(p, 2)), ctl(i, 3, pv(p, 3)), cx.time, beats(cx), cx.bpm, cx.dt];
        self.script.run(&ins);
        for k in 0..4 {
            set(o, k, Value::Control(self.script.out(k)));
        }
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.load(texts.first().map_or(SCRIPT_DEFAULT, String::as_str));
    }

    fn problem(&self) -> Option<String> {
        if self.script.overran {
            return Some(format!("the script stopped after {} steps in one tick; it keeps running from there", crate::script_lang::MAX_STEPS));
        }
        self.problem.clone()
    }
}

const CONTROL_DEFAULT: &str = "a + b";
const SCRIPT_DEFAULT: &str =
    "// variables keep their values from tick to tick\nvar phase\nphase = fract(phase + dt * (a + 1))\nout1 = phase\nout2 = if(phase < 0.5, 1, 0)";
const AUDIO_DEFAULT: &str = "x";

/// A compiled expression and, when the typed one did not compile, why.
struct Compiled {
    program: Program,
    problem: Option<String>,
}

impl Compiled {
    fn new(src: &str, vars: &[&str], fallback: &str) -> Compiled {
        match Program::compile(src, vars) {
            Ok(program) => Compiled { program, problem: None },
            Err(e) => Compiled {
                program: Program::compile(fallback, vars).unwrap_or_else(|_| Program::constant(0.0)),
                problem: Some(format!("the expression does not work: {e}")),
            },
        }
    }

    fn set(&mut self, texts: &[String], vars: &[&str], fallback: &str) {
        *self = Compiled::new(texts.first().map_or(fallback, String::as_str), vars, fallback);
    }
}

struct ControlExpr(Compiled);

fn control(_: &Setup) -> Box<dyn Processor> {
    Box::new(ControlExpr(Compiled::new(CONTROL_DEFAULT, &CONTROL_VARS, CONTROL_DEFAULT)))
}

fn beats(cx: &Cx) -> f64 {
    cx.time * cx.bpm.clamp(1.0, 999.0) / 60.0
}

impl Processor for ControlExpr {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let vars = [ctl(i, 0, pv(p, 0)), ctl(i, 1, pv(p, 1)), ctl(i, 2, pv(p, 2)), ctl(i, 3, pv(p, 3)), cx.time, beats(cx), cx.bpm, cx.dt];
        set(o, 0, Value::Control(self.0.program.eval(&vars)));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.0.set(texts, &CONTROL_VARS, CONTROL_DEFAULT);
    }

    fn problem(&self) -> Option<String> {
        self.0.problem.clone()
    }
}

/// One line of an audio expression: it sets a state register, or gives the output.
struct Line {
    /// The register it sets (`s0`..`s7`), or `None` for the output.
    target: Option<usize>,
    program: Program,
}

/// An audio expression of one or more lines (split by new lines or `;`): `s3 = …` sets a state
/// register, `out = …` or a bare expression gives the output; the lines run in order each sample.
struct Patch {
    lines: Vec<Line>,
    problem: Option<String>,
}

/// The register a line assigns to and the expression after `=`, if it is an assignment.
fn assignment(line: &str) -> Option<(Option<usize>, &str)> {
    let (left, right) = line.split_once('=')?;
    // `a == b` and `a <= b` are comparisons, not assignments
    if right.starts_with('=') || left.ends_with(['<', '>', '!']) {
        return None;
    }
    match left.trim() {
        "out" => Some((None, right)),
        name => {
            let n: usize = name.strip_prefix('s')?.parse().ok()?;
            (n < STATES).then_some((Some(n), right))
        }
    }
}

impl Patch {
    fn compile(src: &str) -> Result<Patch, ExprError> {
        let mut lines = Vec::new();
        for (k, raw) in src.split(['\n', ';']).enumerate() {
            let text = raw.trim();
            if text.is_empty() || text.starts_with("//") {
                continue;
            }
            if lines.len() >= MAX_LINES {
                return Err(ExprError(format!("more than {MAX_LINES} lines")));
            }
            let (target, expr) = assignment(text).unwrap_or((None, text));
            let program = Program::compile(expr, &AUDIO_VARS).map_err(|e| ExprError(format!("line {}: {e}", k + 1)))?;
            lines.push(Line { target, program });
        }
        if !lines.iter().any(|l| l.target.is_none()) {
            return Err(ExprError("nothing gives the output: end with an expression or out = …".into()));
        }
        Ok(Patch { lines, problem: None })
    }

    fn new(src: &str) -> Patch {
        match Patch::compile(src) {
            Ok(p) => p,
            Err(e) => {
                let mut fallback = Patch::compile(AUDIO_DEFAULT).unwrap_or(Patch { lines: Vec::new(), problem: None });
                fallback.problem = Some(format!("the expression does not work: {e}"));
                fallback
            }
        }
    }

    /// Runs every line once over `vars`, updating the registers in place, and gives the output.
    fn run(&self, vars: &mut [f64; AUDIO_VARS.len()]) -> f64 {
        let mut out = 0.0;
        for line in &self.lines {
            let v = line.program.eval(vars.as_slice());
            match line.target {
                Some(n) => {
                    if let Some(r) = vars.get_mut(STATE_AT + n) {
                        // registers stay bounded, so a runaway recursion cannot blow up
                        *r = if v.is_finite() { v.clamp(-1.0e6, 1.0e6) } else { 0.0 };
                    }
                }
                None => out = v,
            }
        }
        out
    }
}

/// One channel's memory: its last output, its registers and its last four inputs.
#[derive(Clone, Copy)]
struct Chan {
    last: f64,
    state: [f64; STATES],
    history: [f64; 4],
}

const SILENT: Chan = Chan { last: 0.0, state: [0.0; STATES], history: [0.0; 4] };

struct AudioExpr {
    code: Patch,
    /// One per channel heard so far (a multichannel input runs the patch once per channel).
    chans: Vec<Chan>,
}

fn audio(_: &Setup) -> Box<dyn Processor> {
    Box::new(AudioExpr { code: Patch::new(AUDIO_DEFAULT), chans: vec![SILENT] })
}

/// What a block of the patch reads besides its input: (a, b, start time, sample rate, first beat,
/// beats per sample).
type BlockVars = (f64, f64, f64, f64, f64, f64);

/// Runs the patch over one channel.
fn run_channel(code: &Patch, ch: &mut Chan, src: Option<&[f32]>, out: &mut [f32], (a, b, time, sr, beat0, beat_step): BlockVars) {
    let mut vars = [0.0f64; AUDIO_VARS.len()];
    for (k, d) in out.iter_mut().enumerate() {
        let x = src.and_then(|s| s.get(k)).map_or(0.0, |s| f64::from(*s));
        let x = if x.is_finite() { x } else { 0.0 };
        let t = time + k as f64 / sr;
        vars[..STATE_AT].copy_from_slice(&[x, ch.last, t, sr, a, b, beat0 + k as f64 * beat_step]);
        vars[STATE_AT..HISTORY_AT].copy_from_slice(&ch.state);
        vars[HISTORY_AT..].copy_from_slice(&ch.history);
        let y = code.run(&mut vars);
        ch.state.copy_from_slice(&vars[STATE_AT..HISTORY_AT]);
        ch.history = [x, ch.history[0], ch.history[1], ch.history[2]];
        // Feedback through `y` stays bounded, so a runaway expression cannot blow up.
        ch.last = if y.is_finite() { y.clamp(-64.0, 64.0) } else { 0.0 };
        *d = finite(ch.last as f32);
    }
}

impl Processor for AudioExpr {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (a, b) = (ctl(i, 1, pv(p, 0)), ctl(i, 2, pv(p, 1)));
        let sr = if cx.sample_rate.is_finite() && cx.sample_rate > 0.0 { cx.sample_rate } else { 48_000.0 };
        let vars = (a, b, cx.time, sr, beats(cx), cx.bpm.clamp(1.0, 999.0) / 60.0 / sr);
        // a multichannel input: the patch runs once per channel, each with its own memory
        if let Some(m) = input(i, 0).multi() {
            if self.chans.len() < m.channels {
                self.chans.resize(m.channels, SILENT);
            }
            let Some(out) = crate::multi_out(o, 0, m.channels, cx.frames) else { return };
            for (c, ch) in self.chans.iter_mut().enumerate().take(m.channels) {
                run_channel(&self.code, ch, Some(m.channel(c)), out.channel_mut(c), vars);
            }
            return;
        }
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        if let Some(ch) = self.chans.first_mut() {
            run_channel(&self.code, ch, src, buf, vars);
        }
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.code = Patch::new(texts.first().map_or(AUDIO_DEFAULT, String::as_str));
    }

    fn problem(&self) -> Option<String> {
        self.code.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn texts(kind: &str, expr: &str) -> Vec<String> {
        crate::def(kind).unwrap().resolve_texts(&[("expr".to_string(), expr.to_string())].into_iter().collect())
    }

    #[test]
    fn a_control_expression_reads_its_inputs_and_the_beat() {
        let mut n = control(&setup());
        n.set_texts(&texts("control.expr", "a * 10 + floor(beat)"));
        let mut o = vec![Value::None];
        // 3 seconds at 120 BPM is beat 6
        n.process(&Cx::at(3.0, 0.001, 0), &[0.0; 4], &[&Value::Control(0.5)], &mut o);
        assert_eq!(o[0].control(), Some(11.0));
        assert!(n.problem().is_none());
    }

    #[test]
    fn a_bad_expression_is_reported_and_falls_back() {
        let mut n = control(&setup());
        n.set_texts(&texts("control.expr", "a +* b"));
        assert!(n.problem().is_some_and(|p| p.contains("does not work")));
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 0.001, 0), &[1.0, 2.0, 0.0, 0.0], &[], &mut o);
        assert_eq!(o[0].control(), Some(3.0), "the default a + b runs instead");
    }

    #[test]
    fn an_audio_expression_runs_per_sample_with_feedback() {
        // A one-pole low-pass written by hand: y follows x.
        let mut n = audio(&setup());
        n.set_texts(&texts("audio.expr", "y + 0.5 * (x - y)"));
        let step = Value::Audio(vec![1.0; 64]);
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 64.0 / 48_000.0, 64), &[0.0, 0.0], &[&step], &mut o);
        let a = o[0].audio().unwrap();
        assert!(a[0] < a[1] && a[1] < a[10], "it rises");
        assert!((a[63] - 1.0).abs() < 1e-3, "and settles on the input");
        // A sine generator: no input needed.
        n.set_texts(&texts("audio.expr", "sin(tau * 1000 * t)"));
        n.process(&Cx::at(0.0, 48.0 / 48_000.0, 48), &[0.0, 0.0], &[], &mut o);
        let a = o[0].audio().unwrap();
        assert!(a.iter().any(|s| *s > 0.9) && a.iter().any(|s| *s < -0.9), "one full cycle in 48 samples");
    }

    #[test]
    fn several_lines_keep_state_between_samples_and_read_past_inputs() {
        let mut n = audio(&setup());
        // a two-pole low-pass from two one-pole stages in registers, and a difference of inputs
        n.set_texts(&texts("audio.expr", "s0 = s0 + 0.1 * (x - s0)\ns1 = s1 + 0.1 * (s0 - s1); out = s1"));
        assert!(n.problem().is_none(), "{:?}", n.problem());
        let step = Value::Audio(vec![1.0; 256]);
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[0.0, 0.0], &[&step], &mut o);
        let a = o[0].audio().unwrap().to_vec();
        assert!(a[0] < 0.02 && a[5] > a[0] && a[255] > 0.9, "the second stage rises later and settles");
        // the next block carries the registers on
        n.process(&Cx::at(256.0 / 48_000.0, 256.0 / 48_000.0, 256), &[0.0, 0.0], &[&step], &mut o);
        assert!(o[0].audio().unwrap()[0] > 0.9, "state survives across blocks");
        n.set_texts(&texts("audio.expr", "x - x1"));
        let ramp = Value::Audio((0..64).map(|k| k as f32 * 0.01).collect());
        n.process(&Cx::at(0.0, 64.0 / 48_000.0, 64), &[0.0, 0.0], &[&ramp], &mut o);
        assert!((o[0].audio().unwrap()[10] - 0.01).abs() < 1e-5, "x1 is the previous input");
        // a comparison is not an assignment, a register out of range and a patch without output are refused
        n.set_texts(&texts("audio.expr", "s0 == x"));
        assert!(n.problem().is_none(), "== is a comparison giving the output, not an assignment: {:?}", n.problem());
        n.set_texts(&texts("audio.expr", "s9 = 1; out = s9"));
        assert!(n.problem().is_some());
        n.set_texts(&texts("audio.expr", "s0 = x"));
        assert!(n.problem().is_some_and(|p| p.contains("output")));
    }

    #[test]
    fn a_multichannel_input_runs_the_patch_per_channel_with_its_own_memory() {
        let mut n = audio(&setup());
        n.set_texts(&texts("audio.expr", "s0 = s0 + x; out = s0"));
        let mut m = crate::Multi::default();
        m.reset(2, 16);
        m.channel_mut(0).fill(1.0);
        let input = Value::Multi(m);
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 16.0 / 48_000.0, 16), &[0.0, 0.0], &[&input], &mut o);
        assert_eq!(o[0].channels(), 2);
        assert_eq!(o[0].channel(0).unwrap()[15], 16.0, "channel one counts its own input");
        assert!(o[0].channel(1).unwrap().iter().all(|s| *s == 0.0), "channel two keeps its own registers");
    }

    #[test]
    fn a_multi_line_audio_expression_never_allocates() {
        let mut n = audio(&setup());
        n.set_texts(&texts("audio.expr", "s0 = s0 + 0.01 * (x - s0)\ns1 = max(abs(x), s1 * 0.999)\nout = s0 * (1 - s1) + x2"));
        let block = Value::Audio(vec![0.5; 128]);
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 128.0 / 48_000.0, 128), &[0.0, 0.0], &[&block], &mut o);
        let info = allocation_counter::measure(|| {
            for k in 1..20 {
                n.process(&Cx::at(f64::from(k) * 128.0 / 48_000.0, 128.0 / 48_000.0, 128), &[0.0, 0.0], &[&block], &mut o);
            }
        });
        assert_eq!(info.count_total, 0);
    }
}
