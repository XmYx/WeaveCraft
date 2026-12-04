//! Automatic 2D feature tracking: pyramidal KLT over many points, with prediction (or a learned
//! motion model) carrying points through occlusion (`weavecraft_vision::klt`).

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::klt::{KltParams, PointTracker, State, TrackerParams};

use crate::vis::{gray, tracks};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("track.auto", "Auto Track", place(), "Finds and follows many features with pyramidal Lucas-Kanade; points hidden by something in front coast on their motion and are picked up again when they reappear.", auto)
            .i("in", K::Texture)
            .o("tracks", K::Track)
            .o("count", K::Control)
            .p("count", "Features", 200.0, 1.0, 5000.0)
            .p("spacing", "Min spacing (px)", 12.0, 2.0, 200.0)
            .p("window", "Window (px)", 7.0, 2.0, 24.0)
            .p("levels", "Pyramid levels", 4.0, 1.0, 6.0)
            .p("hidden", "Occlusion frames", 30.0, 0.0, 600.0)
            .p("reacquire", "Re-acquire match", 0.85, 0.3, 1.0)
            .p("hidden_out", "Show hidden points", 1.0, 0.0, 1.0),
    );
}

struct Auto {
    tracker: PointTracker,
    size: (usize, usize),
}

fn auto(_: &Setup) -> Box<dyn Processor> {
    Box::new(Auto { tracker: PointTracker::new(TrackerParams::default()), size: (0, 0) })
}

impl Processor for Auto {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let g = gray(img);
        let levels = count(pv(p, 3), 6).max(1);
        let params = TrackerParams {
            klt: KltParams { window: count(pv(p, 2), 24).max(2), levels, ..KltParams::default() },
            max_hidden: count(pv(p, 4), 600) as u32,
            reacquire: pv(p, 5) as f32,
            levels,
            ..TrackerParams::default()
        };
        // a new frame size starts over
        if self.size != (g.width, g.height) || self.tracker.params != params {
            self.tracker = PointTracker::new(params);
            self.size = (g.width, g.height);
        }
        self.tracker.step(&g);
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
        let params = [40.0, 10.0, 7.0, 3.0, 30.0, 0.85, 1.0];
        let mut o = vec![Value::None, Value::None];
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
    }
}
