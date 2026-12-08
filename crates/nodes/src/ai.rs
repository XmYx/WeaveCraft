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
use weavecraft_ai::{Field, Input, Lane, LaneState, Picture, Prompt, Request, runtime};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::Image;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, input, pv, set};

/// How long an offline render waits for one result.
pub(crate) const OFFLINE_WAIT: Duration = Duration::from_secs(600);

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

    let mut select = NodeDef::new(
        "ai.segment",
        "AI Select",
        Place { workspace: Workspace::Track, ..place() },
        "Selects the object under a click (or under tracked points) with a local model: a soft mask and a cut-out.",
        segment,
    )
    .i("in", K::Texture)
    .i("points", K::Track)
    .o("mask", K::Texture)
    .o("cutout", K::Texture)
    .p("x", "Click X", 0.5, 0.0, 1.0)
    .p("y", "Click Y", 0.5, 0.0, 1.0)
    .p("threshold", "Hard edge at", 0.0, 0.0, 1.0)
    .p("every", "At most every (s)", 0.0, 0.0, 10.0);
    select.params.insert(0, model_param("ai.segment"));
    v.push(select);

    let mut image = NodeDef::new(
        "ai.image",
        "AI Image",
        place(),
        "Makes a picture with a local diffusion model, from noise or by repainting its input; the seed makes it repeatable.",
        image,
    )
    .i("in", K::Texture)
    .o("out", K::Texture)
    .p("steps", "Steps", 20.0, 1.0, 100.0)
    .p("strength", "Repaint strength", 0.6, 0.0, 1.0)
    .p("seed", "Seed", 1.0, 0.0, 1_000_000.0)
    .p("every", "At most every (s)", 0.0, 0.0, 60.0);
    image.params.insert(0, model_param("ai.image"));
    v.push(image);
}

/// The `model` choice every AI node starts with.
pub(crate) fn model_param(kind: &str) -> crate::ParamDef {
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

/// A texture as a job's picture in sRGB-coded values, for models trained on camera pictures as
/// they are stored (textures are linear light).
pub(crate) fn picture_srgb(img: &Image) -> Option<Arc<Picture>> {
    let px =
        img.px.iter().map(|p| [crate::value::linear_to_srgb(p[0]), crate::value::linear_to_srgb(p[1]), crate::value::linear_to_srgb(p[2]), p[3]]).collect();
    Picture::new(img.width, img.height, px).ok().map(Arc::new)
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
    /// The one model a node without a `model` choice uses.
    fixed: Option<&'static ModelCard>,
}

impl Job {
    pub(crate) fn new(kind: &'static str) -> Job {
        Job { kind, lane: None, sent: None, sent_at: f64::NEG_INFINITY, shown: 0, problem: None, fixed: None }
    }

    /// A job that always runs `card`, for a node with no `model` choice.
    pub(crate) fn for_card(kind: &'static str, card: &'static ModelCard) -> Job {
        Job { fixed: Some(card), ..Job::new(kind) }
    }

    /// The lane for the model `choice` names, made (or remade, after the choice changed) on demand.
    fn lane(&mut self, choice: f64) -> Option<&Lane> {
        let card: &'static ModelCard = match self.fixed {
            Some(card) => card,
            None => card::for_node_choice(self.kind, Some(choice))?,
        };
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

    /// Submits `request` stamped `at` as it is, with no throttle or repeat check, for a node that
    /// numbers its own requests (a tracker sends each frame pair once). `false` when no model can
    /// run this node type.
    pub(crate) fn send(&mut self, choice: f64, request: Request, at: f64) -> bool {
        match self.lane(choice) {
            Some(lane) => {
                lane.submit(request, at);
                true
            }
            None => {
                self.problem = Some("no model can run this node".into());
                false
            }
        }
    }

    /// Waits up to `wait` for the lane to finish what it was sent, then returns its latest frame
    /// (whatever its stamp) and refreshes the problem from the lane.
    pub(crate) fn settle(&mut self, wait: Duration) -> Option<Arc<weavecraft_ai::Frame>> {
        let lane = self.lane.as_ref()?;
        let frame = if wait.is_zero() { lane.latest() } else { lane.wait(wait) };
        self.problem = match lane.state() {
            LaneState::Failed(e) => Some(e.to_string()),
            _ => None,
        };
        frame
    }

    /// Whether the lane is still loading or running a job.
    pub(crate) fn busy(&self) -> bool {
        self.lane.as_ref().is_some_and(|l| matches!(l.state(), LaneState::Waiting | LaneState::Running { .. }))
    }
    /// Waits for the job's result, for tests of the nodes that use it.
    #[cfg(test)]
    pub(crate) fn wait(&self) {
        if let Some(lane) = &self.lane {
            lane.wait(Duration::from_secs(20));
        }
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

/// A soft mask as a grey texture, hardened at `threshold` when it is above 0.
pub(crate) fn mask_image(f: &Field, threshold: f64) -> Image {
    let mut img = Image::new(f.width, f.height);
    let t = threshold as f32;
    for (px, v) in img.px.iter_mut().zip(&f.values) {
        let a = if t > 0.0 { if *v >= t { 1.0 } else { 0.0 } } else { v.clamp(0.0, 1.0) };
        *px = [a, a, a, 1.0];
    }
    img
}

/// `src` with its alpha multiplied by the mask (resampled to `src`'s size when they differ).
pub(crate) fn cutout(src: &Image, mask: &Image) -> Image {
    let mut out = src.clone();
    let (sw, sh) = (src.width.max(1) as f32, src.height.max(1) as f32);
    for y in 0..src.height {
        for x in 0..src.width {
            let mx = ((x as f32 + 0.5) / sw * mask.width as f32) as i64;
            let my = ((y as f32 + 0.5) / sh * mask.height as f32) as i64;
            let a = mask.get(mx, my)[0];
            if let Some(px) = out.px.get_mut((y * src.width + x) as usize) {
                px[3] *= a;
            }
        }
    }
    out
}

struct Segment {
    job: Job,
    /// The input the shown mask belongs to, for the cut-out.
    source: Option<Arc<Image>>,
}

fn segment(_: &Setup) -> Box<dyn Processor> {
    Box::new(Segment { job: Job::new("ai.segment"), source: None })
}

impl Processor for Segment {
    fn process(&mut self, cx: &Cx, p: &[f64], inputs: &[&Value], out: &mut [Value]) {
        let (choice, x, y, threshold, every) = (pv(p, 0), pv(p, 1), pv(p, 2), pv(p, 3), pv(p, 4));
        if let Some(tex) = input(inputs, 0).texture() {
            // Tracked points click for the user; without them, the click parameters do.
            let mut clicks: Vec<Prompt> = input(inputs, 1)
                .track()
                .map(|t| t.points.iter().filter(|q| q.x.is_finite() && q.y.is_finite()).take(16).map(|q| Prompt { x: q.x, y: q.y, include: true }).collect())
                .unwrap_or_default();
            if clicks.is_empty() {
                clicks.push(Prompt { x: x as f32, y: y as f32, include: true });
            }
            let mut key = fingerprint(tex);
            for c in &clicks {
                key = key.rotate_left(7) ^ u64::from(c.x.to_bits()) ^ (u64::from(c.y.to_bits()) << 32);
            }
            let tex = tex.clone();
            let mut sent = false;
            self.job.submit(cx, choice, key, every, || {
                sent = true;
                Request::new().with(Input::Picture(picture(&tex)?)).ok()?.with(Input::Prompts(clicks)).ok()
            });
            if sent {
                self.source = Some(tex);
            }
        }
        if let Some(frame) = self.job.take()
            && let Some(field) = frame.output.field()
        {
            let mask = mask_image(field, threshold);
            if let Some(src) = &self.source {
                set(out, 1, Value::Texture(Arc::new(cutout(src, &mask))));
            }
            set(out, 0, Value::Texture(Arc::new(mask)));
        }
    }

    fn problem(&self) -> Option<String> {
        self.job.problem()
    }
}

struct Generate {
    job: Job,
}

fn image(_: &Setup) -> Box<dyn Processor> {
    Box::new(Generate { job: Job::new("ai.image") })
}

/// A picture as a texture.
pub(crate) fn picture_image(p: &Picture) -> Image {
    let mut img = Image::new(p.width, p.height);
    for (dst, src) in img.px.iter_mut().zip(&p.rgba) {
        *dst = *src;
    }
    img
}

impl Processor for Generate {
    fn process(&mut self, cx: &Cx, p: &[f64], inputs: &[&Value], out: &mut [Value]) {
        let (choice, steps, strength, seed, every) = (pv(p, 0), pv(p, 1), pv(p, 2), pv(p, 3), pv(p, 4));
        let tex = input(inputs, 0).texture().cloned();
        let mut key = steps.to_bits() ^ strength.to_bits().rotate_left(11) ^ seed.to_bits().rotate_left(23);
        if let Some(t) = &tex {
            key ^= fingerprint(t).rotate_left(37);
        }
        let seed = if seed.is_finite() { seed.max(0.0) as u64 } else { 0 };
        self.job.submit(cx, choice, key, every, || {
            let mut r = Request::new().param("steps", steps).param("strength", strength).seed(seed);
            if let Some(t) = &tex {
                r = r.with(Input::Picture(picture(t)?)).ok()?;
            }
            Some(r)
        });
        if let Some(frame) = self.job.take()
            && let Some(pic) = frame.output.picture()
        {
            set(out, 0, Value::Texture(Arc::new(picture_image(pic))));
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
    fn masks_harden_and_cut_out() {
        let f = Field::new(2, 1, vec![0.2, 0.8]).unwrap();
        assert_eq!(mask_image(&f, 0.0).px[0][0], 0.2);
        assert_eq!(mask_image(&f, 0.5).px[0][0], 0.0);
        assert_eq!(mask_image(&f, 0.5).px[1][0], 1.0);
        let src = Image::filled(4, 2, [1.0, 0.5, 0.25, 1.0]);
        let c = cutout(&src, &mask_image(&f, 0.5));
        assert_eq!(c.px[0][3], 0.0);
        assert_eq!(c.px[3][3], 1.0);
        assert_eq!(c.px[3][1], 0.5, "colour is kept");
    }

    #[test]
    fn segment_and_image_say_what_is_missing() {
        for kind in ["ai.segment", "ai.image"] {
            let def = crate::def(kind).unwrap();
            let mut node = def.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            let tex = Value::Texture(Arc::new(Image::filled(16, 8, [0.2, 0.4, 0.6, 1.0])));
            let params = def.resolve(&Default::default());
            let mut outs = vec![Value::None; def.outputs.len()];
            let ins: Vec<&Value> = def.inputs.iter().map(|_| &tex).collect();
            node.process(&Cx::at(0.0, 1.0 / 60.0, 0), &params, &ins, &mut outs);
            assert!(node.problem().is_some_and(|p| p.contains("AI")), "{kind}: {:?}", node.problem());
            assert!(outs.iter().all(|o| *o == Value::None));
        }
    }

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
