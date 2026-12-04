//! `track.errors`: remembers every track's motion over time and ranks the tracks by how badly
//! they jump, so a bad track is found by looking at a list and a graph, not by scrubbing.
//!
//! The error of a point is how far it lands from where a constant-velocity guess from its two
//! previous positions says it should be, in thousandths of the frame width ("per-mille").
//! A solved camera adds reprojection error to the same report later; the report format stays.
//!
//! The report is JSON text on the `report` output:
//! `{"frames":N,"limit":L,"tracks":[{"id":3,"mean":1.2,"max":9.0,"bad":true,"series":[0.1,null,..]}]}`
//! with `null` for frames where the track was absent. Tracks come worst first.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, TrackPoint, Tracks, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// The most frames of history one track keeps.
pub const MAX_SERIES: usize = 600;
/// The most tracks one book follows.
const MAX_TRACKS: usize = 2048;
/// The most tracks a report lists.
const MAX_REPORTED: usize = 200;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.errors",
            "Track Error Browser",
            place(),
            "Ranks tracks by how badly they jump from frame to frame, with a graph over time; the tracks output can drop the bad ones.",
            errors,
        )
        .i("tracks", K::Track)
        .o("tracks", K::Track)
        .o("report", K::Data)
        .o("worst", K::Control)
        .p("limit", "Bad above (‰ of width)", 8.0, 0.1, 500.0)
        .p("history", "History (frames)", 240.0, 8.0, MAX_SERIES as f64)
        .p("drop", "Drop bad tracks", 0.0, 0.0, 1.0),
    );
}

/// One track's recorded motion.
#[derive(Clone, Debug, Default)]
struct Series {
    /// Position on each of the last frames, `None` where the track was absent.
    pos: Vec<Option<(f32, f32)>>,
    /// Error on each of those frames.
    err: Vec<Option<f32>>,
}

/// Every track's history, frame by frame.
#[derive(Debug, Default)]
pub struct ErrorBook {
    tracks: BTreeMap<u32, Series>,
    frames: usize,
}

/// A track's summary.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub id: u32,
    pub mean: f32,
    pub max: f32,
    pub bad: bool,
}

impl ErrorBook {
    /// Records one frame of tracks, keeping at most `history` frames.
    pub fn push(&mut self, points: &[TrackPoint], history: usize) {
        let history = history.clamp(3, MAX_SERIES);
        self.frames += 1;
        for s in self.tracks.values_mut() {
            s.pos.push(None);
            s.err.push(None);
        }
        for q in points.iter().filter(|q| q.x.is_finite() && q.y.is_finite()) {
            if !self.tracks.contains_key(&q.id) && self.tracks.len() >= MAX_TRACKS {
                continue;
            }
            // a new track starts with absent frames behind it, so every series lines up
            let behind = self.frames.min(history).saturating_sub(1);
            let s = self.tracks.entry(q.id).or_insert_with(|| Series { pos: vec![None; behind + 1], err: vec![None; behind + 1] });
            let n = s.pos.len();
            let prev = |k: usize| n.checked_sub(k).and_then(|i| s.pos.get(i)).copied().flatten();
            let error = match (prev(2), prev(3)) {
                (Some(a), Some(b)) => {
                    let guess = (2.0 * a.0 - b.0, 2.0 * a.1 - b.1);
                    Some(((q.x - guess.0).powi(2) + (q.y - guess.1).powi(2)).sqrt() * 1000.0)
                }
                _ => None,
            };
            if let (Some(p), Some(e)) = (s.pos.last_mut(), s.err.last_mut()) {
                *p = Some((q.x, q.y));
                *e = error;
            }
        }
        for s in self.tracks.values_mut() {
            if s.pos.len() > history {
                let cut = s.pos.len() - history;
                s.pos.drain(..cut);
                s.err.drain(..cut);
            }
        }
        // forget tracks that have been absent for the whole window
        self.tracks.retain(|_, s| s.pos.iter().any(Option::is_some));
    }

    /// Every track's summary against `limit`, worst first.
    pub fn summaries(&self, limit: f32) -> Vec<Summary> {
        let mut out: Vec<Summary> = self
            .tracks
            .iter()
            .map(|(id, s)| {
                let v: Vec<f32> = s.err.iter().flatten().copied().collect();
                let mean = if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 };
                let max = v.iter().copied().fold(0.0, f32::max);
                Summary { id: *id, mean, max, bad: max > limit }
            })
            .collect();
        out.sort_by(|a, b| b.max.total_cmp(&a.max).then(a.id.cmp(&b.id)));
        out
    }

    /// The error graph of track `id`.
    pub fn series(&self, id: u32) -> Vec<Option<f32>> {
        self.tracks.get(&id).map(|s| s.err.clone()).unwrap_or_default()
    }

    /// The JSON report described in the module docs.
    pub fn report(&self, limit: f32) -> String {
        let mut s = format!("{{\"frames\":{},\"limit\":{},\"tracks\":[", self.frames, num(limit));
        for (k, t) in self.summaries(limit).iter().take(MAX_REPORTED).enumerate() {
            if k > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"id\":{},\"mean\":{},\"max\":{},\"bad\":{},\"series\":[", t.id, num(t.mean), num(t.max), t.bad);
            for (j, e) in self.series(t.id).iter().enumerate() {
                if j > 0 {
                    s.push(',');
                }
                match e {
                    Some(v) => s.push_str(&num(*v)),
                    None => s.push_str("null"),
                }
            }
            s.push_str("]}");
        }
        s.push_str("]}");
        s
    }

    /// Ids of the tracks whose worst frame is above `limit`.
    pub fn bad_ids(&self, limit: f32) -> Vec<u32> {
        self.summaries(limit).into_iter().filter(|t| t.bad).map(|t| t.id).collect()
    }
}

/// A finite number with three decimals.
fn num(v: f32) -> String {
    if v.is_finite() { format!("{v:.3}") } else { "0".into() }
}

#[derive(Default)]
struct Errors {
    book: ErrorBook,
}

fn errors(_: &Setup) -> Box<dyn Processor> {
    Box::<Errors>::default()
}

impl Processor for Errors {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(t) = input(i, 0).track() else { return };
        let limit = pv(p, 0) as f32;
        self.book.push(&t.points, count(pv(p, 1), MAX_SERIES));
        let summaries = self.book.summaries(limit);
        let worst = summaries.first().map_or(0.0, |s| s.max);
        let points = if pv(p, 2) >= 0.5 {
            let bad: Vec<u32> = summaries.iter().filter(|s| s.bad).map(|s| s.id).collect();
            t.points.iter().filter(|q| !bad.contains(&q.id)).copied().collect()
        } else {
            t.points.clone()
        };
        set(o, 0, Value::Track(Arc::new(Tracks { points })));
        set(o, 1, Value::Data(Arc::from(self.book.report(limit))));
        set(o, 2, Value::Control(f64::from(worst)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(smooth: f32, jumpy: f32) -> Vec<TrackPoint> {
        vec![TrackPoint { id: 1, x: smooth, y: 0.5, score: 1.0 }, TrackPoint { id: 2, x: jumpy, y: 0.5, score: 1.0 }]
    }

    #[test]
    fn a_jumping_track_ranks_above_a_smooth_one() {
        let mut b = ErrorBook::default();
        for k in 0..12 {
            let jump = if k == 8 { 0.3 } else { 0.0 };
            b.push(&frame(0.1 + 0.01 * k as f32, 0.2 + 0.005 * k as f32 + jump), 100);
        }
        let s = b.summaries(8.0);
        assert_eq!(s[0].id, 2);
        assert!(s[0].bad && !s[1].bad, "{s:?}");
        assert_eq!(b.bad_ids(8.0), vec![2]);
        assert_eq!(b.series(2).len(), 12);
    }

    #[test]
    fn the_report_is_json_and_lists_gaps_as_null() {
        let mut b = ErrorBook::default();
        for k in 0..6 {
            let pts = if k == 4 { Vec::new() } else { frame(0.1 + 0.01 * k as f32, 0.5) };
            b.push(&pts, 100);
        }
        let r = b.report(8.0);
        assert!(r.contains("null"));
        assert!(r.starts_with("{\"frames\":6"));
        // balanced braces and brackets: a cheap well-formedness check
        assert_eq!(r.matches('{').count(), r.matches('}').count());
        assert_eq!(r.matches('[').count(), r.matches(']').count());
    }

    #[test]
    fn history_and_track_counts_are_bounded() {
        let mut b = ErrorBook::default();
        let many: Vec<TrackPoint> = (0..5000).map(|id| TrackPoint { id, x: 0.5, y: 0.5, score: 1.0 }).collect();
        for _ in 0..10 {
            b.push(&many, 8);
        }
        assert!(b.summaries(1.0).len() <= MAX_TRACKS);
        assert!(b.series(0).len() <= 8);
        // hostile numbers never poison the book
        b.push(&[TrackPoint { id: 1, x: f32::NAN, y: f32::INFINITY, score: f32::NAN }], 8);
    }

    #[test]
    fn the_node_can_drop_bad_tracks() {
        let mut n = errors(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None, Value::None, Value::None];
        for k in 0..12 {
            let jump = if k == 8 { 0.3 } else { 0.0 };
            let v = Value::Track(Arc::new(Tracks { points: frame(0.1 + 0.01 * k as f32, 0.2 + jump) }));
            n.process(&Cx::at(0.0, 0.016, 0), &[8.0, 100.0, 1.0], &[&v], &mut o);
        }
        assert_eq!(o[0].track().map(|t| t.points.len()), Some(1));
        assert!(o[2].control().unwrap_or(0.0) > 8.0);
    }
}
