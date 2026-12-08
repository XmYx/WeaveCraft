//! Automatic 2D feature tracking: pyramidal KLT over many points, with prediction (or a learned
//! motion model) carrying points through occlusion (`weavecraft_vision::klt`).
//!
//! With **AI motion** on, each frame pair also goes to the AI Motion model (optical flow, on the
//! shared model runtime's own thread). Its motion at each point seeds KLT, which still refines and
//! checks every match, so a fast move that velocity prediction would miss is followed. The
//! tracker is on the Render clock, which runs the graph in order, so it waits for the pair's
//! flow: for the whole result in an offline render or with no frame budget, and at most the frame
//! budget live, where a flow one frame late is used for the next pair and none falls back to
//! velocity prediction. While the model is missing, loading or failing, points are predicted
//! from their velocity and the node's problem says why.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use weavecraft_ai::{Input, Output, Picture, Request, runtime};
use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::image::Gray;
use weavecraft_vision::klt::{Flow, KltParams, MotionModel, PointTracker, State, TrackerParams};

use crate::ai::{Job, OFFLINE_WAIT, model_param, picture};
use crate::vis::{Fresh, deadline, tracks, work_gray};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// Parameter positions of the AI motion switch and its model choice.
const AI: usize = 9;
const MODEL: usize = 10;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut auto_track =
        NodeDef::new("track.auto", "Auto Track", place(), "Finds and follows many features with pyramidal Lucas-Kanade; points hidden by something in front coast on their motion and are picked up again when they reappear. AI motion lets a local optical-flow model guide fast moves.", auto)
            .i("in", K::Texture)
            .i("cut", K::Control)
            .o("tracks", K::Track)
            .o("count", K::Control)
            .o("cx", K::Control)
            .o("cy", K::Control)
            .o("mx", K::Control)
            .o("my", K::Control)
            .p("count", "Features", 200.0, 1.0, 5000.0)
            .p("spacing", "Min spacing (px)", 12.0, 2.0, 200.0)
            .p("window", "Window (px)", 7.0, 2.0, 24.0)
            .p("levels", "Pyramid levels", 4.0, 1.0, 6.0)
            .p("hidden", "Occlusion frames", 30.0, 0.0, 600.0)
            .p("reacquire", "Re-acquire match", 0.85, 0.3, 1.0)
            .p("hidden_out", "Show hidden points", 1.0, 0.0, 1.0)
            .p("budget", "Frame budget (ms)", 8.0, 0.0, 100.0)
            .p("work", "Working width (px)", 640.0, 64.0, 4096.0)
            .c("ai", "AI motion", 0, &["Off", "On"]);
    auto_track.params.push(model_param("track.auto"));
    v.push(auto_track);
}

/// The flow for the step about to run, handed to the tracker through [`MotionModel`].
type Slot = Arc<Mutex<Option<Flow>>>;

/// The tracker's motion model: the flow the node put in the slot for this step, if its grid
/// covers the frames being tracked.
struct Seeded(Slot);

impl MotionModel for Seeded {
    fn flow(&mut self, prev: &Gray, next: &Gray) -> Option<Flow> {
        let flow = self.0.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        let fits = (flow.image_width, flow.image_height) == (prev.width, prev.height) && (prev.width, prev.height) == (next.width, next.height);
        fits.then_some(flow)
    }
}

/// A model answer (two fields, across and down, in the picture's pixels) as a flow over the
/// working frame. `None` for an answer of any other shape.
fn to_flow(output: &Output, picture: (u32, u32), work: (usize, usize)) -> Option<Flow> {
    let Output::Many(parts) = output else { return None };
    let (u, v) = (parts.first()?.field()?, parts.get(1)?.field()?);
    if (u.width, u.height) != (v.width, v.height) || u.values.len() != v.values.len() {
        return None;
    }
    let sx = work.0 as f32 / picture.0.max(1) as f32;
    let sy = work.1 as f32 / picture.1.max(1) as f32;
    let uv =
        u.values.iter().zip(&v.values).map(|(a, b)| (a * sx, b * sy)).map(|(a, b)| if a.is_finite() && b.is_finite() { (a, b) } else { (0.0, 0.0) }).collect();
    Some(Flow { width: u.width as usize, height: u.height as usize, image_width: work.0, image_height: work.1, uv })
}

/// What AI motion keeps between frames.
struct AiMotion {
    job: Job,
    slot: Slot,
    /// The previous frame, sent with the next one as a pair.
    prev: Option<Arc<Picture>>,
    /// The number of the last pair sent (the lane's frame stamp).
    pair: u64,
    /// Whether the tracker holds the model.
    on: bool,
    /// Whether a flow has arrived since AI motion was switched on.
    arrived: bool,
    problem: Option<String>,
}

impl AiMotion {
    fn new() -> AiMotion {
        AiMotion { job: Job::new("track.auto"), slot: Arc::new(Mutex::new(None)), prev: None, pair: 0, on: false, arrived: false, problem: None }
    }

    /// Sends the pair (previous frame, `img`) and puts its flow in the slot for the coming step,
    /// waiting at most `wait`. A flow one pair late is used when `late_ok`.
    fn prepare(&mut self, img: &crate::Image, work: (usize, usize), choice: f64, wait: Duration, late_ok: bool) {
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let Some(cur) = picture(img) else {
            self.prev = None;
            return;
        };
        let Some(prev) = self.prev.replace(cur.clone()).filter(|p| (p.width, p.height) == (cur.width, cur.height)) else { return };
        let Ok(request) = Request::new().with(Input::Picture(prev)).and_then(|r| r.with(Input::Picture(cur.clone()))) else { return };
        self.pair += 1;
        let at = self.pair as f64;
        if !self.job.send(choice, request, at) {
            self.problem = self.job.problem();
            return;
        }
        let frame = self.job.settle(wait);
        let usable = frame.filter(|f| f.at == at || (late_ok && f.at == at - 1.0));
        let flow = usable.as_ref().and_then(|f| to_flow(&f.output, (cur.width, cur.height), work));
        self.arrived |= flow.is_some();
        self.problem = match self.job.problem() {
            Some(p) => Some(format!("{p}; points follow their own motion meanwhile")),
            None if !self.arrived && self.job.busy() => Some("AI Motion is loading; points follow their own motion meanwhile".into()),
            None => None,
        };
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = flow;
    }

    /// Forgets the previous frame (a cut, a new size, AI motion switched off).
    fn forget(&mut self) {
        self.prev = None;
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

struct Auto {
    held: Fresh,
    tracker: PointTracker,
    size: (usize, usize),
    ai: AiMotion,
}

fn auto(_: &Setup) -> Box<dyn Processor> {
    Box::new(Auto { held: Fresh::default(), tracker: PointTracker::new(TrackerParams::default()), size: (0, 0), ai: AiMotion::new() })
}

impl Processor for Auto {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        // a live source holds its last frame between new ones: track each frame once
        if !self.held.fresh(img) {
            return;
        }
        let g = work_gray(img, pv(p, 8));
        let levels = count(pv(p, 3), 6).max(1);
        let params = TrackerParams {
            klt: KltParams { window: count(pv(p, 2), 24).max(2), levels, ..KltParams::default() },
            max_hidden: count(pv(p, 4), 600) as u32,
            reacquire: pv(p, 5) as f32,
            levels,
            ..TrackerParams::default()
        };
        // a new frame size, new settings or a cut in the footage (a Footage Chain's `cut`) start
        // over; the point numbers carry on, so the solve never joins tracks across the cut
        let cut = ctl(i, 1, 0.0) >= 0.5;
        if self.size != (g.width, g.height) || self.tracker.params != params || cut {
            self.tracker.renew(params);
            self.size = (g.width, g.height);
            self.ai.forget();
        }
        let ai_on = pv(p, AI) >= 0.5;
        if ai_on != self.ai.on {
            self.tracker.set_model(ai_on.then(|| Box::new(Seeded(self.ai.slot.clone())) as Box<dyn MotionModel>));
            self.ai.on = ai_on;
            self.ai.forget();
            self.ai.arrived = false;
            self.ai.problem = None;
        }
        if ai_on {
            let budget = pv(p, 7);
            // offline, or with no frame budget, wait for the pair's flow; live, at most the budget
            let (wait, late_ok) = if !runtime().offline() && budget.is_finite() && budget > 0.0 {
                (Duration::from_secs_f64(budget.min(100.0) / 1000.0), true)
            } else {
                (OFFLINE_WAIT, false)
            };
            self.ai.prepare(img, (g.width, g.height), pv(p, MODEL), wait, late_ok);
        }
        self.tracker.step_within(&g, deadline(pv(p, 7)));
        self.tracker.prune();
        self.tracker.top_up(count(pv(p, 0), 5000), pv(p, 1).max(1.0));
        let show_hidden = pv(p, 6) >= 0.5;
        let live: Vec<(u32, f64, f64, f32)> = self
            .tracker
            .tracks()
            .iter()
            .filter(|t| t.state == State::Tracked || (show_hidden && t.state == State::Occluded))
            .map(|t| (t.id, t.x, t.y, t.score))
            .collect();
        let n = live.len();
        // the swarm's centre and its mean motion per frame, normalised, as control values
        let seen: Vec<_> = self.tracker.tracks().iter().filter(|t| t.state == State::Tracked).collect();
        if !seen.is_empty() {
            let k = seen.len() as f64;
            let (w, h) = (g.width.max(1) as f64, g.height.max(1) as f64);
            let sum = seen.iter().fold((0.0, 0.0, 0.0, 0.0), |a, t| (a.0 + t.x, a.1 + t.y, a.2 + t.vx, a.3 + t.vy));
            for (slot, v) in [(2, (sum.0 / k + 0.5) / w), (3, (sum.1 / k + 0.5) / h), (4, sum.2 / k / w), (5, sum.3 / k / h)] {
                set(o, slot, Value::Control(v));
            }
        }
        set(o, 0, tracks(live, g.width, g.height));
        set(o, 1, Value::Control(n as f64));
    }

    fn problem(&self) -> Option<String> {
        if self.ai.on { self.ai.problem.clone() } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Image;
    use std::sync::Arc;

    fn frame(shift: f32) -> Value {
        let mut img = Image::new(120, 90);
        for y in 0..90 {
            for x in 0..120 {
                let (xf, yf) = (x as f32 - shift, y as f32);
                let v = 0.5 + 0.2 * (xf * 0.21).sin() * (yf * 0.17).cos() + 0.15 * ((xf + 2.0 * yf) * 0.09).sin();
                img.px[y * 120 + x] = [v, v, v, 1.0];
            }
        }
        Value::Texture(Arc::new(img))
    }

    #[test]
    fn features_are_found_and_followed() {
        let mut n = auto(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        let params = [40.0, 10.0, 7.0, 3.0, 30.0, 0.85, 1.0, 0.0, 640.0];
        let mut o = vec![Value::None; 6];
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&frame(0.0)], &mut o);
        let first = o[0].track().map(|t| t.points.clone()).unwrap_or_default();
        assert!(first.len() > 10);
        for f in 1..=5 {
            n.process(&Cx::at(0.0, 0.03, 0), &params, &[&frame(f as f32 * 1.5)], &mut o);
        }
        let last = o[0].track().map(|t| t.points.clone()).unwrap_or_default();
        // points that survived moved 7.5 px right (in normalised units of a 120 px frame)
        let moved: Vec<f32> =
            last.iter().filter(|p| p.score > 0.0).filter_map(|p| first.iter().find(|q| q.id == p.id && q.x < 0.8).map(|q| (p.x - q.x) * 120.0)).collect();
        assert!(moved.len() > 5);
        for m in moved {
            assert!((m - 7.5).abs() < 0.3, "{m}");
        }
        // the swarm moves right, so its mean motion is positive across and near zero down
        let (mx, my) = (o[4].control().unwrap(), o[5].control().unwrap());
        assert!(mx > 0.0 && my.abs() < mx, "{mx} {my}");
        // a live source holding its last frame hands over the same image again: nothing moves,
        // and the motion does not fall to zero as it would if the frame were tracked twice
        let held = frame(7.5);
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&held], &mut o);
        let once = o[4].control().unwrap();
        for _ in 0..3 {
            n.process(&Cx::at(0.0, 0.03, 0), &params, &[&held], &mut o);
        }
        assert_eq!(o[4].control().unwrap(), once);
    }

    #[test]
    fn a_cut_starts_over_with_new_point_numbers() {
        let mut n = auto(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        let params = [40.0, 10.0, 7.0, 3.0, 30.0, 0.85, 1.0, 0.0, 640.0];
        let mut o = vec![Value::None; 6];
        let ids = |o: &[Value]| o[0].track().map(|t| t.points.iter().map(|p| p.id).collect::<Vec<u32>>()).unwrap_or_default();
        let (no, yes) = (Value::Control(0.0), Value::Control(1.0));
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&frame(0.0), &no], &mut o);
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&frame(1.0), &no], &mut o);
        let before = ids(&o);
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&frame(40.0), &yes], &mut o);
        let after = ids(&o);
        assert!(!before.is_empty() && !after.is_empty());
        assert!(after.iter().all(|a| !before.contains(a)), "no point is carried over the cut, and no number is used again");
    }

    /// A textured frame (value noise at two scales) moved `shift` pixels right.
    fn noise_frame(w: usize, h: usize, shift: f32) -> Value {
        let hash = |x: i64, y: i64, c: i64| {
            let mut v = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ c.wrapping_mul(83_492_791)) as u64;
            v ^= v >> 13;
            v = v.wrapping_mul(0x5bd1_e995);
            v ^= v >> 15;
            (v % 1000) as f32 / 1000.0
        };
        let noise = |x: f32, y: f32, cell: f32, c: i64| {
            let (fx, fy) = (x / cell, y / cell);
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let top = hash(x0, y0, c) * (1.0 - tx) + hash(x0 + 1, y0, c) * tx;
            let bottom = hash(x0, y0 + 1, c) * (1.0 - tx) + hash(x0 + 1, y0 + 1, c) * tx;
            top * (1.0 - ty) + bottom * ty
        };
        let mut img = Image::new(w as u32, h as u32);
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (x as f32 - shift, y as f32);
                let v = 0.6 * noise(sx, sy, 9.0, 0) + 0.4 * noise(sx, sy, 3.0, 1);
                img.px[y * w + x] = [v, v, v, 1.0];
            }
        }
        Value::Texture(Arc::new(img))
    }

    /// A stand-in flow model: the same motion everywhere, in the first picture's pixels.
    struct Steady(f32, f32);
    struct SteadyModel(f32, f32);

    impl weavecraft_ai::Runner for Steady {
        fn card(&self) -> &'static weavecraft_ai::ModelCard {
            &weavecraft_ai::card::MOTION
        }
        fn load(&self, _: &[std::path::PathBuf]) -> Result<Box<dyn weavecraft_ai::Loaded>, weavecraft_ai::AiError> {
            Ok(Box::new(SteadyModel(self.0, self.1)))
        }
        fn needs_files(&self) -> bool {
            false
        }
    }

    impl weavecraft_ai::Loaded for SteadyModel {
        fn run(&mut self, request: &Request, _: &weavecraft_ai::RunCx) -> Result<Output, weavecraft_ai::AiError> {
            let p = request.picture().ok_or_else(|| weavecraft_ai::AiError::input("no frames"))?;
            let n = (p.width * p.height) as usize;
            let field = |v: f32| weavecraft_ai::Field::new(p.width, p.height, vec![v; n]).map(|f| Output::Field(Arc::new(f)));
            Ok(Output::Many(vec![field(self.0)?, field(self.1)?]))
        }
    }

    /// Points correctly carried by a sudden jump of `jump` pixels between the first two frames.
    fn carried(n: &mut Box<dyn Processor>, jump: f32) -> usize {
        // two pyramid levels and a small window: KLT alone reaches only a few pixels
        let params = [60.0, 10.0, 5.0, 2.0, 30.0, 0.85, 0.0, 0.0, 640.0, 1.0, 0.0];
        let mut o = vec![Value::None; 6];
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&noise_frame(200, 120, 0.0)], &mut o);
        let first = o[0].track().map(|t| t.points.clone()).unwrap_or_default();
        assert!(first.len() > 20);
        n.process(&Cx::at(0.0, 0.03, 0), &params, &[&noise_frame(200, 120, jump)], &mut o);
        let last = o[0].track().map(|t| t.points.clone()).unwrap_or_default();
        last.iter()
            .filter(|p| p.score > 0.0)
            .filter(|p| first.iter().any(|q| q.id == p.id && ((p.x - q.x) * 200.0 - jump).abs() < 0.5 && ((p.y - q.y) * 120.0).abs() < 0.5))
            .count()
    }

    #[test]
    fn ai_motion_seeds_a_jump_that_prediction_alone_loses() {
        let setup = Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 };
        let jump = 30.0;
        // no engine for AI Motion yet: the tracker predicts on its own and says why
        let mut plain = auto(&setup);
        let alone = carried(&mut plain, jump);
        assert!(plain.problem().is_some_and(|p| p.contains("AI Motion")), "{:?}", plain.problem());

        // with a model that sees the jump, KLT starts from it and keeps the points
        weavecraft_ai::runtime().register(Arc::new(Steady(jump, 0.0))).unwrap();
        let mut seeded = auto(&setup);
        let kept = carried(&mut seeded, jump);
        assert!(seeded.problem().is_none(), "{:?}", seeded.problem());
        assert!(kept > 20 && kept > alone * 3, "seeded kept {kept}, prediction alone {alone}");
    }
}
