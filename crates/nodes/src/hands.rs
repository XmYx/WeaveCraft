//! Hands as a signal: `control.hands_in` ("AI Hands") gives each tracked hand's points, pinch
//! amount and palm position, and `control.hand_zone` ("Hand Zone") is a region or a string drawn
//! in the camera picture that fires when a hand enters or crosses it.
//!
//! The scheduler hands both the tracked hands as their inputs, the left hand then the right
//! (`weavecraft_sched::Runner::set_live_hands`); with no tracker (offline renders, tests, hand
//! tracking off) the hands are absent and the nodes rest. The host packs a hand with
//! [`live_value`], so the nodes and the host agree on one layout.
//!
//! Positions are in the camera picture as the performer sees it on screen: `x` from 0 at the left
//! to 1 at the right, `y` from 0 at the bottom to 1 at the top.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::hands::{LANDMARKS, PINCH_CLOSE, Side, Tracked};

use crate::{Cx, Event, Family, NodeDef, Place, Points, Processor, Setup, Value, pv, set};

/// The AI Hands node's kind; the scheduler feeds nodes of this kind and of [`HAND_ZONE`].
pub const HANDS_INPUT: &str = "control.hands_in";
/// The Hand Zone node's kind.
pub const HAND_ZONE: &str = "control.hand_zone";
/// Hands the scheduler hands over: the left, then the right.
pub const LIVE_HANDS: usize = 2;
/// The pinch distance, in palm widths, at which the pinch amount reaches 0.
const PINCH_FAR: f32 = 1.25;

const fn place() -> Place {
    Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            HANDS_INPUT,
            "AI Hands",
            place(),
            "The performer's hands from the camera: the points of both hands, and for each hand how closed its pinch is and where its palm is. Pick the camera in the Devices pane.",
            hands_in,
        )
        .o("points", K::Geometry)
        .o("count", K::Control)
        .o("left pinch", K::Control)
        .o("left x", K::Control)
        .o("left y", K::Control)
        .o("right pinch", K::Control)
        .o("right x", K::Control)
        .o("right y", K::Control),
    );
    v.push(
        NodeDef::new(
            HAND_ZONE,
            "Hand Zone",
            place(),
            "A region or a string drawn in the camera picture. A hand entering the region, or crossing the string, fires a trigger; a longer string or a wider region gives a lower note.",
            hand_zone,
        )
        .o("enter", K::Events)
        .o("inside", K::Control)
        .o("x", K::Control)
        .o("y", K::Control)
        .o("note", K::Control)
        .c("kind", "Kind", 0, &["Region", "String"])
        .p("x", "Centre or start, across", 0.5, 0.0, 1.0)
        .p("y", "Centre or start, up", 0.5, 0.0, 1.0)
        .p("rx", "Half width (region)", 0.12, 0.01, 1.0)
        .p("ry", "Half height (region)", 0.12, 0.01, 1.0)
        .p("x2", "End, across (string)", 0.7, 0.0, 1.0)
        .p("y2", "End, up (string)", 0.5, 0.0, 1.0),
    );
}

/// One hand as the nodes read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveHand {
    /// The 21 points: `x` and `y` as in the module's note, `z` the depth relative to the wrist.
    pub points: [[f32; 3]; LANDMARKS],
    /// 0 with thumb and index apart, 1 with them together.
    pub pinch: f32,
    /// The middle of the palm.
    pub palm: [f32; 2],
}

/// How closed a pinch is, 0 to 1, from the thumb-to-index distance in palm widths.
pub fn pinch_amount(distance: f32) -> f32 {
    if !distance.is_finite() {
        return 0.0;
    }
    (1.0 - (distance - PINCH_CLOSE) / (PINCH_FAR - PINCH_CLOSE)).clamp(0.0, 1.0)
}

/// Packs the tracked hands for the scheduler: the left hand, then the right (the first of each
/// that is seen now). `size` is the camera picture's size in pixels; `mirror` flips left and
/// right, as the performer sees themselves on screen.
pub fn live_value(hands: &[Tracked], size: [f32; 2], mirror: bool) -> [Value; LIVE_HANDS] {
    let side = |v: f32| if v.is_finite() { v.max(1.0) } else { 1.0 };
    let (w, h) = (side(size[0]), side(size[1]));
    let pack = |which: Side| -> Value {
        let Some(t) = hands.iter().find(|t| t.hand.side == which && t.unseen == 0.0) else { return Value::None };
        let place = |x: f32, y: f32| -> [f32; 2] {
            let x = (x / w).clamp(-1.0, 2.0);
            [if mirror { 1.0 - x } else { x }, 1.0 - (y / h).clamp(-1.0, 2.0)]
        };
        let mut pts = Points::default();
        for p in &t.hand.points {
            let q = place(p[0], p[1]);
            pts.pos.push([q[0], q[1], p[2] / h]);
            pts.color.push([1.0; 4]);
        }
        // the measures ride in the first point's colour: pinch amount, palm across, palm up
        let palm = place(t.features.palm[0], t.features.palm[1]);
        if let Some(c) = pts.color.first_mut() {
            *c = [pinch_amount(t.features.pinch), palm[0], palm[1], 1.0];
        }
        Value::Geometry(Arc::new(pts))
    };
    [pack(Side::Left), pack(Side::Right)]
}

/// Reads a hand packed by [`live_value`]; nothing for anything else.
pub fn read(v: &Value) -> Option<LiveHand> {
    let Value::Geometry(pts) = v else { return None };
    if pts.pos.len() != LANDMARKS {
        return None;
    }
    let mut points = [[0.0f32; 3]; LANDMARKS];
    for (out, p) in points.iter_mut().zip(&pts.pos) {
        if p.iter().any(|c| !c.is_finite()) {
            return None;
        }
        *out = *p;
    }
    let m = pts.color.first()?;
    if m.iter().any(|c| !c.is_finite()) {
        return None;
    }
    Some(LiveHand { points, pinch: m[0].clamp(0.0, 1.0), palm: [m[1], m[2]] })
}

/// A packed hand with its palm at `palm` and the given pinch amount, every point at the palm:
/// for tests and for hosts that have a place but no skeleton.
pub fn live_hand_at(palm: [f32; 2], pinch: f32) -> Value {
    let mut pts = Points::default();
    for _ in 0..LANDMARKS {
        pts.pos.push([palm[0], palm[1], 0.0]);
        pts.color.push([1.0; 4]);
    }
    if let Some(c) = pts.color.first_mut() {
        *c = [pinch, palm[0], palm[1], 1.0];
    }
    Value::Geometry(Arc::new(pts))
}

struct HandsIn;

fn hands_in(_: &Setup) -> Box<dyn Processor> {
    Box::new(HandsIn)
}

impl Processor for HandsIn {
    fn process(&mut self, _: &Cx, _: &[f64], inputs: &[&Value], o: &mut [Value]) {
        let mut all = Points::default();
        let mut count = 0.0;
        for (k, tint) in [[0.65, 0.55, 1.0, 1.0], [1.0, 0.85, 0.5, 1.0]].into_iter().enumerate() {
            let hand = inputs.get(k).and_then(|v| read(v));
            let base = 2 + k * 3;
            set(o, base, Value::Control(hand.map_or(0.0, |h| f64::from(h.pinch))));
            if let Some(h) = hand {
                count += 1.0;
                for p in h.points {
                    // points as the other geometry nodes draw them: -1..1, y up
                    all.pos.push([p[0] * 2.0 - 1.0, p[1] * 2.0 - 1.0, p[2]]);
                    all.color.push(tint);
                }
                set(o, base + 1, Value::Control(f64::from(h.palm[0].clamp(0.0, 1.0))));
                set(o, base + 2, Value::Control(f64::from(h.palm[1].clamp(0.0, 1.0))));
            } else {
                // a hand that is not seen keeps its last place, so what it steers does not jump
                for i in [base + 1, base + 2] {
                    if !matches!(o.get(i), Some(Value::Control(_))) {
                        set(o, i, Value::Control(0.5));
                    }
                }
            }
        }
        set(o, 0, Value::Geometry(Arc::new(all)));
        set(o, 1, Value::Control(count));
    }
}

/// The note of a string or region `length` picture widths long: an octave lower for each
/// doubling, like a real string, between notes 24 and 96.
pub fn note_of(length: f64) -> f64 {
    if !length.is_finite() || length <= 0.0 {
        return 60.0;
    }
    (96.0 - 12.0 * (length / 0.05).log2()).round().clamp(24.0, 96.0)
}

struct HandZone {
    /// Per hand: whether it was inside (a region), or which side of the string it was on.
    was: [Option<f32>; LIVE_HANDS],
    last: [f64; 2],
}

fn hand_zone(_: &Setup) -> Box<dyn Processor> {
    Box::new(HandZone { was: [None; LIVE_HANDS], last: [0.5, 0.5] })
}

impl Processor for HandZone {
    fn process(&mut self, cx: &Cx, p: &[f64], inputs: &[&Value], o: &mut [Value]) {
        let string = pv(p, 0) >= 0.5;
        let (x, y, rx, ry, x2, y2) = (pv(p, 1), pv(p, 2), pv(p, 3).max(0.01), pv(p, 4).max(0.01), pv(p, 5), pv(p, 6));
        let mut events = Vec::new();
        let mut inside = 0.0f64;
        for (k, was) in self.was.iter_mut().enumerate() {
            let Some(h) = inputs.get(k).and_then(|v| read(v)) else {
                *was = None;
                continue;
            };
            let (px, py) = (f64::from(h.palm[0]), f64::from(h.palm[1]));
            if string {
                // which side of the string the palm is on, and how far along it
                let (dx, dy) = (x2 - x, y2 - y);
                let len2 = (dx * dx + dy * dy).max(1.0e-9);
                let along = ((px - x) * dx + (py - y) * dy) / len2;
                let side = (dx * (py - y) - dy * (px - x)) as f32;
                let crossed = was.is_some_and(|w| w != 0.0 && side != 0.0 && (w > 0.0) != (side > 0.0)) && (0.0..=1.0).contains(&along);
                if crossed {
                    // the harder the pinch, the stronger the pluck; never silent
                    events.push(Event { at: cx.time, value: f64::from(0.5 + 0.5 * h.pinch) });
                    self.last = [along, 0.5];
                    inside = 1.0;
                }
                *was = Some(side);
            } else {
                let (u, v) = ((px - x) / rx, (py - y) / ry);
                let now = u * u + v * v <= 1.0;
                if now {
                    if !was.is_some_and(|w| w > 0.0) {
                        events.push(Event { at: cx.time, value: 1.0 });
                    }
                    inside = 1.0;
                    self.last = [(u * 0.5 + 0.5).clamp(0.0, 1.0), (v * 0.5 + 0.5).clamp(0.0, 1.0)];
                }
                *was = Some(if now { 1.0 } else { -1.0 });
            }
        }
        let length = if string { (x2 - x).hypot(y2 - y) } else { 2.0 * rx };
        set(o, 0, Value::Events(events));
        set(o, 1, Value::Control(inside));
        set(o, 2, Value::Control(self.last[0]));
        set(o, 3, Value::Control(self.last[1]));
        set(o, 4, Value::Control(note_of(length)));
    }
}

#[cfg(test)]
mod tests {
    use weavecraft_vision::hands::{HandTracker, Shape, Synth, synth};

    use super::*;

    fn run(node: &mut dyn Processor, params: &[f64], hands: &[Value; 2], outs: usize, time: f64) -> Vec<Value> {
        let mut o = vec![Value::None; outs];
        node.process(&Cx::at(time, 0.001, 0), params, &[&hands[0], &hands[1]], &mut o);
        o
    }

    fn events(v: &Value) -> usize {
        match v {
            Value::Events(e) => e.len(),
            _ => 0,
        }
    }

    #[test]
    fn tracked_hands_reach_the_node_mirrored_with_y_up_and_a_pinch_amount() {
        let mut tr = HandTracker::default();
        // a right hand pinching at the picture's left, low; a left hand open at its right, high
        let right = synth(Synth { shape: Shape::Pinch, wrist: [200.0, 600.0], side: Side::Right, ..Synth::default() });
        let left = synth(Synth { shape: Shape::Open, wrist: [1000.0, 300.0], side: Side::Left, ..Synth::default() });
        tr.update(&[right, left], 720.0, 0.0);
        let live = live_value(tr.hands(), [1280.0, 720.0], true);
        let mut node = HandsIn;
        let o = run(&mut node, &[], &live, 8, 0.0);
        let c = |i: usize| o[i].scalar().unwrap();
        assert_eq!(c(1), 2.0);
        assert!(c(2) < 0.2 && c(5) > 0.9, "left open {}, right pinching {}", c(2), c(5));
        assert!(c(6) > 0.7 && c(3) < 0.3, "mirrored: the right hand is on the right of the screen: {} {}", c(6), c(3));
        assert!(c(4) > c(7), "the higher hand has the larger y: {} {}", c(4), c(7));
        let Value::Geometry(pts) = &o[0] else { panic!("no points") };
        assert_eq!(pts.pos.len(), 2 * LANDMARKS);
        // the right hand goes: its pinch drops to 0 and one hand is counted
        let alone = [live[0].clone(), Value::None];
        let o2 = run(&mut node, &[], &alone, 8, 0.1);
        assert_eq!(o2[1].scalar(), Some(1.0));
        assert_eq!(o2[5].scalar(), Some(0.0));
    }

    #[test]
    fn a_region_fires_once_on_entering_and_a_string_once_per_crossing() {
        let region = [0.0, 0.5, 0.5, 0.1, 0.1, 0.7, 0.5];
        let mut z = HandZone { was: [None; LIVE_HANDS], last: [0.5, 0.5] };
        let hand = |x: f32, y: f32| [Value::None, live_hand_at([x, y], 0.0)];
        let mut fired = 0;
        let mut t = 0.0;
        for x in [0.1f32, 0.3, 0.45, 0.5, 0.55, 0.7, 0.9, 0.5] {
            let o = run(&mut z, &region, &hand(x, 0.5), 5, t);
            fired += events(&o[0]);
            assert_eq!(o[1].scalar() == Some(1.0), (x - 0.5).abs() < 0.09, "inside at {x}");
            t += 0.01;
        }
        assert_eq!(fired, 2, "entered twice");
        // a string from (0.2, 0.5) to (0.8, 0.5): crossing it up and down fires each time; passing
        // beyond its end does not
        let string = [1.0, 0.2, 0.5, 0.1, 0.1, 0.8, 0.5];
        let mut s = HandZone { was: [None; LIVE_HANDS], last: [0.5, 0.5] };
        let mut fired = 0;
        for (x, y) in [(0.5f32, 0.3f32), (0.5, 0.7), (0.5, 0.4), (0.95, 0.4), (0.95, 0.8), (0.5, 0.8)] {
            fired += events(&run(&mut s, &string, &hand(x, y), 5, t)[0]);
            t += 0.01;
        }
        assert_eq!(fired, 2);
        // a hand that vanishes and comes back on the other side did not cross
        fired = 0;
        for h in [[Value::None, Value::None], hand(0.5, 0.3), [Value::None, Value::None], hand(0.5, 0.7)] {
            fired += events(&run(&mut s, &string, &h, 5, t)[0]);
        }
        assert_eq!(fired, 0);
    }

    #[test]
    fn a_longer_string_plays_a_lower_note_and_odd_values_are_read_as_no_hand() {
        assert!(note_of(0.8) < note_of(0.4) && note_of(0.4) < note_of(0.1));
        assert_eq!(note_of(0.2) - note_of(0.4), 12.0, "an octave per doubling");
        assert_eq!(note_of(f64::NAN), 60.0);
        assert!(read(&Value::Control(1.0)).is_none());
        assert!(read(&live_hand_at([f32::NAN, 0.0], 0.0)).is_none());
        assert_eq!(pinch_amount(f32::NAN), 0.0);
    }
}
