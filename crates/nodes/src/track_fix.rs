//! `track.fix` (Track Corrections): hand corrections to tracks over time, made on the Tracks
//! panel's curves. Each key moves one track at one frame by an offset (0..1 of the picture);
//! between a track's keys the offset changes in a straight line, before the first and after the
//! last it holds. Works on any track output, so a roto shape's points (Matte to Shapes) are
//! corrected the same way.
//!
//! The keys are the node's Keys text: one `<track> <frame> <dx> <dy>` per line. The frame is
//! the `frame` input when wired, otherwise the transport time in frames.

use std::collections::BTreeMap;
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Tracks, Value, input, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// The node type.
pub const KIND: &str = "track.fix";
/// The most keys a node keeps.
pub const MAX_KEYS: usize = 20_000;
/// The largest frame number a key may have.
const MAX_FRAME: u64 = 10_000_000;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            KIND,
            "Track Corrections",
            place(),
            "Moves tracks by hand corrections keyed over time (made on the Tracks panel's curves); between keys the correction changes in a straight line.",
            fix,
        )
        .i("tracks", K::Track)
        .i("frame", K::Control)
        .o("tracks", K::Track)
        .o("frame", K::Control)
        .t("keys", "Keys", "", true),
    );
}

/// One correction: track `track` moved by (`dx`, `dy`) at frame `frame`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub track: u32,
    pub frame: u64,
    pub dx: f64,
    pub dy: f64,
}

/// Reads the Keys text (module docs); bad lines are skipped and a later key at the same track
/// and frame replaces an earlier one.
pub fn parse_keys(text: &str) -> Vec<Key> {
    let mut by: BTreeMap<(u32, u64), Key> = BTreeMap::new();
    for line in text.lines().take(MAX_KEYS) {
        let w: Vec<&str> = line.split_whitespace().collect();
        let [t, f, x, y] = w.as_slice() else { continue };
        let (Ok(track), Ok(frame), Ok(dx), Ok(dy)) = (t.parse::<u32>(), f.parse::<u64>(), x.parse::<f64>(), y.parse::<f64>()) else { continue };
        if frame <= MAX_FRAME && dx.is_finite() && dy.is_finite() && dx.abs() <= 2.0 && dy.abs() <= 2.0 {
            by.insert((track, frame), Key { track, frame, dx, dy });
        }
    }
    by.into_values().collect()
}

/// Writes keys as text, one per line, by track then frame.
pub fn keys_text(keys: &[Key]) -> String {
    let mut k = keys.to_vec();
    k.sort_by_key(|k| (k.track, k.frame));
    k.iter().map(|k| format!("{} {} {:.5} {:.5}\n", k.track, k.frame, k.dx, k.dy)).collect()
}

/// The correction of one track at `frame`, from its keys in frame order.
pub fn offset(keys: &[Key], frame: u64) -> (f64, f64) {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else { return (0.0, 0.0) };
    if frame <= first.frame {
        return (first.dx, first.dy);
    }
    if frame >= last.frame {
        return (last.dx, last.dy);
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.frame..=b.frame).contains(&frame) {
            let u = (frame - a.frame) as f64 / (b.frame - a.frame).max(1) as f64;
            return (a.dx + (b.dx - a.dx) * u, a.dy + (b.dy - a.dy) * u);
        }
    }
    (last.dx, last.dy)
}

/// The keys grouped by track, each in frame order.
fn by_track(keys: &[Key]) -> BTreeMap<u32, Vec<Key>> {
    let mut out: BTreeMap<u32, Vec<Key>> = BTreeMap::new();
    for k in keys {
        out.entry(k.track).or_default().push(*k);
    }
    for v in out.values_mut() {
        v.sort_by_key(|k| k.frame);
    }
    out
}

struct Fix {
    keys: BTreeMap<u32, Vec<Key>>,
}

fn fix(_: &Setup) -> Box<dyn Processor> {
    Box::new(Fix { keys: BTreeMap::new() })
}

impl Processor for Fix {
    fn set_texts(&mut self, texts: &[String]) {
        self.keys = by_track(&parse_keys(texts.first().map_or("", String::as_str)));
    }

    fn process(&mut self, cx: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let frame = match input(i, 1).control() {
            Some(f) if f.is_finite() => f.round().clamp(0.0, MAX_FRAME as f64) as u64,
            _ => {
                let f = (cx.time * cx.frame_rate).round();
                if f.is_finite() { f.clamp(0.0, MAX_FRAME as f64) as u64 } else { 0 }
            }
        };
        set(o, 1, Value::Control(frame as f64));
        let Some(t) = input(i, 0).track() else { return };
        if self.keys.is_empty() {
            set(o, 0, Value::Track(t.clone()));
            return;
        }
        let points = t
            .points
            .iter()
            .map(|p| {
                let mut q = *p;
                if let Some(k) = self.keys.get(&p.id) {
                    let (dx, dy) = offset(k, frame);
                    q.x += dx as f32;
                    q.y += dy as f32;
                }
                q
            })
            .collect();
        set(o, 0, Value::Track(Arc::new(Tracks { points })));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrackPoint;

    #[test]
    fn a_correction_ramps_between_keys_and_holds_outside_them() {
        let keys = by_track(&parse_keys("5 10 0 0\n5 20 0.1 -0.2\n"));
        let k = &keys[&5];
        assert_eq!(offset(k, 0), (0.0, 0.0));
        let mid = offset(k, 15);
        assert!((mid.0 - 0.05).abs() < 1e-9 && (mid.1 + 0.1).abs() < 1e-9);
        assert_eq!(offset(k, 99), (0.1, -0.2));
    }

    #[test]
    fn only_the_keyed_track_moves() {
        let mut node = fix(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        node.set_texts(&["2 0 0.1 0\n".to_string()]);
        let t =
            Value::Track(Arc::new(Tracks { points: vec![TrackPoint { id: 1, x: 0.5, y: 0.5, score: 1.0 }, TrackPoint { id: 2, x: 0.5, y: 0.5, score: 1.0 }] }));
        let mut o = vec![Value::None; 2];
        node.process(&Cx::at(1.0, 0.03, 0), &[], &[&t, &Value::Control(30.0)], &mut o);
        let p = &o[0].track().unwrap().points;
        assert!((p[0].x - 0.5).abs() < 1e-6 && (p[1].x - 0.6).abs() < 1e-6);
        assert_eq!(o[1].control(), Some(30.0));
    }

    #[test]
    fn keys_text_round_trips_and_hostile_lines_are_skipped() {
        let k = parse_keys("3 7 0.01 0.02\n");
        assert_eq!(parse_keys(&keys_text(&k)), k);
        assert!(parse_keys("a b c d\n1 2 nan 0\n1 2 9 0\n1 99999999999 0 0\n-1 2 0 0\n\u{0}").is_empty());
        assert!(parse_keys(&"1 1 0 0\n".repeat(MAX_KEYS * 2)).len() <= 1);
    }
}
