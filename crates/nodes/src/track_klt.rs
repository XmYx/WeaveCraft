//! Automatic 2D feature tracking: pyramidal KLT over many points, with prediction (or a learned
//! motion model) carrying points through occlusion (`weavecraft_vision::klt`).

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::klt::{KltParams, PointTracker, State, TrackerParams};

use crate::vis::{Fresh, deadline, tracks, work_gray};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("track.auto", "Auto Track", place(), "Finds and follows many features with pyramidal Lucas-Kanade; points hidden by something in front coast on their motion and are picked up again when they reappear.", auto)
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
            .p("work", "Working width (px)", 640.0, 64.0, 4096.0),
    );
}

struct Auto {
    held: Fresh,
    tracker: PointTracker,
    size: (usize, usize),
}

fn auto(_: &Setup) -> Box<dyn Processor> {
    Box::new(Auto { held: Fresh::default(), tracker: PointTracker::new(TrackerParams::default()), size: (0, 0) })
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
}
