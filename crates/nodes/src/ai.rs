//! AI nodes: model jobs on the AI clock (docs/SPEC.md §2, §8).
//!
//! An AI node never blocks its clock. When its input changes it submits a job to its model's lane
//! in `weavecraft-ai` and returns; the result lands later as a frame stamped with the input's
//! transport time, and the node holds it until the next one (sample-and-hold). A missing model, a
//! refused licence or a failed job is the node's [`Processor::problem`], never a quiet fallback.
//! Offline renders (`weavecraft_ai::Runtime::set_offline`) wait for each result instead, so a
//! render is complete.

use std::sync::Arc;
use std::time::Duration;

use weavecraft_ai::card::{self, ModelCard};
use weavecraft_ai::{Field, Input, Lane, LaneState, Picture, Request, runtime};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::Image;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, input, pv, set};

/// How long an offline render waits for one result.
const OFFLINE_WAIT: Duration = Duration::from_secs(600);

fn place() -> Place {
    Place { family: Family::Ai, workspace: Workspace::Live, clock: Clock::Ai }
}

/// The labels of the models a node type can use, for its `model` choice.
fn models(kind: &str) -> Vec<&'static str> {
    let labels: Vec<&'static str> = card::for_node(kind).iter().map(|c| c.label).collect();
    if labels.is_empty() { vec!["none"] } else { labels }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut depth = NodeDef::new("ai.depth", "AI Depth", place(), "Estimates how near each pixel is, with a local model; results arrive when ready.", depth)
        .i("in", K::Texture)
        .o("depth", K::Texture)
        .p("detail", "Detail (px)", 518.0, 140.0, 1036.0)
        .c("view", "Show", 0, &["Near is bright", "Near is dark"])
        .p("every", "At most every (s)", 0.0, 0.0, 10.0);
    depth.params.insert(0, model_param("ai.depth"));
    v.push(depth);
}

/// The `model` choice every AI node starts with.
fn model_param(kind: &str) -> crate::ParamDef {
    let choices = models(kind);
    crate::ParamDef { key: "model".into(), label: "Model".into(), default: 0.0, min: 0.0, max: choices.len().saturating_sub(1) as f64, choices, log: false }
}

/// A cheap fingerprint of a texture: its size and a strided sample of its pixels. Two textures
/// with the same fingerprint are treated as the same input, so a still picture is run once.
pub(crate) fn fingerprint(img: &Image) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(u64::from(img.width));
    mix(u64::from(img.height));
    let n = img.px.len();
    let step = (n / 4096).max(1);
    for p in img.px.iter().step_by(step) {
        for c in p {
            mix(u64::from(c.to_bits()));
        }
    }
    h
}

/// A texture as a job's picture.
pub(crate) fn picture(img: &Image) -> Option<Arc<Picture>> {
    Picture::new(img.width, img.height, img.px.clone()).ok().map(Arc::new)
}

/// A field as a grey texture, stretched to 0..1, optionally inverted.
pub(crate) fn field_image(f: &Field, invert: bool) -> Image {
    let n = f.normalised();
    let mut img = Image::new(n.width, n.height);
    for (px, v) in img.px.iter_mut().zip(&n.values) {
        let g = if invert { 1.0 - v } else { *v };
        *px = [g, g, g, 1.0];
    }
    img
}

/// What every AI node keeps between ticks: its lane, the last input it sent, the last frame it
/// showed and what stops it.
pub(crate) struct Job {
    kind: &'static str,
    lane: Option<Lane>,
    sent: Option<u64>,
    sent_at: f64,
    shown: u64,
    problem: Option<String>,
}

impl Job {
    pub(crate) fn new(kind: &'static str) -> Job {
        Job { kind, lane: None, sent: None, sent_at: f64::NEG_INFINITY, shown: 0, problem: None }
    }

    /// The lane for the model `choice` names, made (or remade, after the choice changed) on demand.
    fn lane(&mut self, choice: f64) -> Option<&Lane> {
        let card: &'static ModelCard = card::for_node_choice(self.kind, Some(choice))?;
        if self.lane.as_ref().is_none_or(|l| l.card().id != card.id) {
            self.lane = Some(runtime().lane(card));
            self.sent = None;
            self.shown = 0;
        }
        self.lane.as_ref()
    }

    /// Submits `request` when `key` differs from the last input sent and `every` seconds have
    /// passed; waits for the result in an offline render.
    pub(crate) fn submit(&mut self, cx: &Cx, choice: f64, key: u64, every: f64, request: impl FnOnce() -> Option<Request>) {
        if self.sent == Some(key) || cx.time - self.sent_at < every {
            return;
        }
        let Some(request) = request() else { return };
        let sent_at = cx.time;
        let Some(lane) = self.lane(choice) else {
            self.problem = Some("no model can run this node".into());
            return;
        };
        lane.submit(request, sent_at);
        if runtime().offline() {
            lane.wait(OFFLINE_WAIT);
        }
        self.sent = Some(key);
        self.sent_at = sent_at;
    }

    /// The newest frame not shown yet, and the node's problem refreshed from the lane.
    pub(crate) fn take(&mut self) -> Option<Arc<weavecraft_ai::Frame>> {
        let lane = self.lane.as_ref()?;
        self.problem = match lane.state() {
            LaneState::Failed(e) => Some(e.to_string()),
            _ => None,
        };
        let frame = lane.latest()?;
        if frame.seq == self.shown {
            return None;
        }
        self.shown = frame.seq;
        Some(frame)
    }

    pub(crate) fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

struct Depth {
    job: Job,
}

fn depth(_: &Setup) -> Box<dyn Processor> {
    Box::new(Depth { job: Job::new("ai.depth") })
}

impl Processor for Depth {
    fn process(&mut self, cx: &Cx, p: &[f64], inputs: &[&Value], out: &mut [Value]) {
        let (choice, detail, invert, every) = (pv(p, 0), pv(p, 1), pv(p, 2) >= 0.5, pv(p, 3));
        if let Some(tex) = input(inputs, 0).texture() {
            let key = fingerprint(tex) ^ detail.to_bits().rotate_left(17);
            self.job.submit(cx, choice, key, every, || Some(Request::new().with(Input::Picture(picture(tex)?)).ok()?.param("detail", detail)));
        }
        if let Some(frame) = self.job.take()
            && let Some(field) = frame.output.field()
        {
            set(out, 0, Value::Texture(Arc::new(field_image(field, invert))));
        }
    }

    fn problem(&self) -> Option<String> {
        self.job.problem()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_ai::fake::Echo;

    #[test]
    fn fingerprints_follow_content_not_identity() {
        let a = Image::filled(8, 8, [0.5, 0.5, 0.5, 1.0]);
        let b = Image::filled(8, 8, [0.5, 0.5, 0.5, 1.0]);
        let c = Image::filled(8, 8, [0.6, 0.5, 0.5, 1.0]);
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_ne!(fingerprint(&a), fingerprint(&c));
        assert_ne!(fingerprint(&a), fingerprint(&Image::filled(8, 9, [0.5, 0.5, 0.5, 1.0])));
    }

    #[test]
    fn depth_says_what_is_missing_until_an_engine_runs_it() {
        // No engine for the depth card is registered in this test process.
        let def = crate::def("ai.depth").unwrap();
        let mut node = def.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let tex = Value::Texture(Arc::new(Image::filled(16, 8, [0.2, 0.4, 0.6, 1.0])));
        let params = def.resolve(&Default::default());
        let mut outs = vec![Value::None];
        node.process(&Cx::at(0.0, 1.0 / 60.0, 0), &params, &[&tex], &mut outs);
        let problem = node.problem().unwrap_or_default();
        assert!(problem.contains("AI Depth"), "{problem}");
        assert_eq!(outs[0], Value::None, "no quiet fallback output");
    }

    #[test]
    fn a_result_arrives_later_and_is_held() {
        // The stand-in engine on its own card, driven through the same job code as the depth node.
        static CARD: ModelCard = ModelCard { id: "nodes-echo", nodes: &["test.echo"], ..weavecraft_ai::fake::FAKE };
        runtime().register(Echo::new(&CARD)).unwrap();
        let mut job = Job::new("test.echo");
        job.lane = Some(runtime().lane(&CARD));
        let img = Image::filled(4, 4, [1.0, 1.0, 1.0, 1.0]);
        let cx = Cx::at(2.0, 1.0 / 60.0, 0);
        let req = || Request::new().with(Input::Picture(picture(&img)?)).ok();
        // `submit` remakes the lane only for a node type with catalog cards, so drive the lane directly.
        if let Some(lane) = job.lane.as_ref() {
            lane.submit(req().unwrap(), cx.time);
            lane.wait(Duration::from_secs(20));
        }
        let frame = job.take().expect("a frame");
        assert_eq!(frame.at, 2.0);
        assert!(job.take().is_none(), "a frame is shown once");
        assert!(job.problem().is_none());
        let img = field_image(frame.output.field().unwrap(), false);
        assert_eq!((img.width, img.height), (4, 4));
    }
}
