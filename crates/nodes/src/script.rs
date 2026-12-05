//! Nodes that run a typed expression ([`crate::expr`]): a control value computed from its inputs
//! and the transport, and an audio node whose expression runs once per sample.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::expr::Program;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, ctl, finite, input, pv, set};

/// What a control expression can read: its four inputs, the transport time in seconds and in
/// beats, the tempo and the tick's length.
pub const CONTROL_VARS: [&str; 8] = ["a", "b", "c", "d", "t", "beat", "bpm", "dt"];
/// What an audio expression can read per sample: the input sample `x`, its own last output `y`,
/// the time `t`, the sample rate `sr`, two control inputs and the transport position in beats.
pub const AUDIO_VARS: [&str; 7] = ["x", "y", "t", "sr", "a", "b", "beat"];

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
        .t("expr", "Expression", AUDIO_DEFAULT, false),
    );
}

const CONTROL_DEFAULT: &str = "a + b";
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

struct AudioExpr {
    code: Compiled,
    last: f64,
}

fn audio(_: &Setup) -> Box<dyn Processor> {
    Box::new(AudioExpr { code: Compiled::new(AUDIO_DEFAULT, &AUDIO_VARS, AUDIO_DEFAULT), last: 0.0 })
}

impl Processor for AudioExpr {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let src = input(i, 0).audio();
        let (a, b) = (ctl(i, 1, pv(p, 0)), ctl(i, 2, pv(p, 1)));
        let sr = if cx.sample_rate.is_finite() && cx.sample_rate > 0.0 { cx.sample_rate } else { 48_000.0 };
        let beat0 = beats(cx);
        let beat_step = cx.bpm.clamp(1.0, 999.0) / 60.0 / sr;
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in buf.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).map_or(0.0, |s| f64::from(*s));
            let t = cx.time + k as f64 / sr;
            let y = self.code.program.eval(&[x, self.last, t, sr, a, b, beat0 + k as f64 * beat_step]);
            // Feedback through `y` stays bounded, so a runaway expression cannot blow up.
            self.last = y.clamp(-64.0, 64.0);
            *d = finite(self.last as f32);
        }
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.code.set(texts, &AUDIO_VARS, AUDIO_DEFAULT);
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
}
