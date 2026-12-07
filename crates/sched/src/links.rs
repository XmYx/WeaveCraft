//! Parameter links while the graph runs ([`weavecraft_graph::Link`]): each linked parameter is
//! worked out from its source just before its node ticks, so it moves at its node's own rate.
//! Nothing here allocates on a tick.

use weavecraft_graph::{LinkSource, Wave};
use weavecraft_nodes::expr::Program;
use weavecraft_nodes::{Cx, ParamDef};

/// What a link's expression can read: the time, the beat, the tempo, the output level and the
/// parameter's own value.
pub const EXPR_VARS: [&str; 5] = ["t", "beat", "bpm", "level", "base"];

/// A link's source, compiled.
pub(crate) enum Source {
    Lfo(Wave, f64),
    Beat(Wave, f64),
    Envelope {
        beats: f64,
        decay: f64,
    },
    Level,
    /// A control output: (slot, port).
    Node(usize, usize),
    Expr(Program),
    /// A named channel of the document.
    Channel(String),
    /// A MIDI controller: (channel 1..=16, or 0 for any; number).
    Midi(u8, u8),
    /// An octave band of the output's sound.
    Band(usize),
    /// A source that cannot run (its node is gone, its expression is wrong): the parameter keeps
    /// its own value.
    Off,
}

/// One linked parameter of a slot.
pub(crate) struct LinkRun {
    /// The parameter's index in its node's definition.
    pub param: usize,
    pub def: &'static ParamDef,
    /// The parameter's own value.
    pub base: f64,
    pub source: Source,
    pub depth: f64,
    pub replace: bool,
}

/// Compiles a link's source; `slot_of` finds the slot of a node. The error says why a source
/// cannot run.
pub(crate) fn compile(
    source: &LinkSource,
    slot_of: impl Fn(weavecraft_graph::NodeId) -> Option<usize>,
    has_channel: impl Fn(&str) -> bool,
) -> Result<Source, String> {
    Ok(match source {
        LinkSource::Lfo { wave, rate } => Source::Lfo(*wave, *rate),
        LinkSource::Beat { wave, cycles } => Source::Beat(*wave, *cycles),
        LinkSource::Envelope { beats, decay } => Source::Envelope { beats: *beats, decay: *decay },
        LinkSource::Level => Source::Level,
        LinkSource::Node { node, port } => match slot_of(*node) {
            Some(s) => Source::Node(s, usize::from(*port)),
            None => return Err(format!("a link reads node {node:?}, which is gone")),
        },
        LinkSource::Expr { expr } => match Program::compile(expr, &EXPR_VARS) {
            Ok(p) => Source::Expr(p),
            Err(e) => return Err(format!("a link's expression does not work: {e}")),
        },
        LinkSource::Channel { channel } if has_channel(channel) => Source::Channel(channel.clone()),
        LinkSource::Channel { channel } => return Err(format!("a link reads channel `{channel}`, which the document does not have")),
        LinkSource::MidiController { channel, number } => Source::Midi((*channel).min(16), (*number).min(127)),
        LinkSource::Band { band } => Source::Band(usize::from(*band).min(weavecraft_graph::BANDS - 1)),
    })
}

fn beat(cx: &Cx) -> f64 {
    cx.time * cx.bpm.clamp(1.0, 999.0) / 60.0
}

impl LinkRun {
    /// `s` (0..1) as a point across the parameter's range, on its own scale.
    fn across(&self, s: f64) -> f64 {
        let s = s.clamp(0.0, 1.0);
        let (lo, hi) = (self.def.min, self.def.max);
        if self.def.log && lo > 0.0 && hi > lo { lo * (hi / lo).powf(s) } else { lo + (hi - lo) * s }
    }

    /// The parameter's value at this tick: `level` is the output level (0..1) and `node` the
    /// value of a node source's output (or a channel's value, or a band's level), if it has one yet.
    pub(crate) fn value(&self, cx: &Cx, level: f64, node: Option<f64>) -> f64 {
        let s = match &self.source {
            Source::Lfo(w, rate) => Some(w.at(cx.time * rate)),
            Source::Beat(w, cycles) => Some(w.at(beat(cx) * cycles)),
            Source::Envelope { beats, decay } => {
                let since = beat(cx).rem_euclid(beats.max(1.0e-6)) * 60.0 / cx.bpm.clamp(1.0, 999.0);
                Some((-5.0 * since / decay.max(1.0e-6)).exp())
            }
            Source::Level => Some(level),
            Source::Node(..) | Source::Channel(_) | Source::Band(_) => node,
            // A replacing controller link spans the parameter's whole range, as a knob would.
            Source::Midi(..) if self.replace => node.map(|s| self.across(s)),
            Source::Midi(..) => node,
            Source::Expr(p) => Some(p.eval(&[cx.time, beat(cx), cx.bpm, level, self.base])),
            Source::Off => None,
        };
        let v = match s {
            Some(s) if self.replace => s,
            Some(s) => self.base + self.depth * s,
            None => self.base,
        };
        self.def.clamp(Some(v))
    }
}
