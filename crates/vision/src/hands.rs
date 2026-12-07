//! Hand tracking: detected hands become steady, tracked hands with the measures a gesture reader
//! needs.
//!
//! Detection and the 21 landmarks per hand come from a [`HandDetector`]; the learned one runs on
//! the shared model runtime and is plugged in from above this layer, as with faces ([`crate::face`]).
//! Everything after detection is here: frame-to-frame association of hands into tracks that keep
//! their identity ([`HandTracker`]), a One Euro filter that steadies a still hand without lag in
//! a fast one ([`OneEuro`]), the measures of a hand ([`Features`]: finger curls, pinch distance
//! over palm width, palm facing, wrist roll, size), its shape ([`Shape`]), and the reading of a
//! stroke drawn in the air ([`read_stroke`], [`Winding`]).
//!
//! The landmark layout is the common 21-point one: the wrist, then four points along the thumb
//! and each finger from the palm to the tip. Points are in picture pixels as the camera saw them
//! (not mirrored), `x` to the right and `y` down.
//!
//! The filter follows G. Casiez, N. Roussel and D. Vogel, *1€ Filter: A Simple Speed-based
//! Low-pass Filter for Noisy Input in Interactive Systems*, CHI 2012. [`synth`] draws a hand of
//! our own proportions for tests, previews and glyphs; it is not a scanned or learned model.

use crate::image::Rgba;

/// Points per hand.
pub const LANDMARKS: usize = 21;
/// The most hands tracked at once.
pub const MAX_HANDS: usize = 4;
/// The most detections one frame may hand to the tracker.
pub const MAX_DETECTIONS: usize = 16;
/// The most points one drawn stroke keeps.
pub const MAX_STROKE: usize = 2048;

/// Landmark indices by name.
pub mod joint {
    pub const WRIST: usize = 0;
    pub const THUMB_CMC: usize = 1;
    pub const THUMB_TIP: usize = 4;
    pub const INDEX_MCP: usize = 5;
    pub const INDEX_TIP: usize = 8;
    pub const MIDDLE_MCP: usize = 9;
    pub const MIDDLE_TIP: usize = 12;
    pub const RING_MCP: usize = 13;
    pub const RING_TIP: usize = 16;
    pub const PINKY_MCP: usize = 17;
    pub const PINKY_TIP: usize = 20;
    /// The five fingertips, thumb first.
    pub const TIPS: [usize; 5] = [THUMB_TIP, INDEX_TIP, MIDDLE_TIP, RING_TIP, PINKY_TIP];
}

/// The bones of the skeleton, as pairs of landmark indices.
pub const BONES: [(usize, usize); 21] = [
    (0, 1),
    (1, 2),
    (2, 3),
    (3, 4),
    (0, 5),
    (5, 6),
    (6, 7),
    (7, 8),
    (5, 9),
    (9, 10),
    (10, 11),
    (11, 12),
    (9, 13),
    (13, 14),
    (14, 15),
    (15, 16),
    (13, 17),
    (17, 18),
    (18, 19),
    (19, 20),
    (0, 17),
];

/// Which of the performer's hands it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    #[default]
    Right,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// One detected hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hand {
    pub side: Side,
    /// How sure the detector is, 0 to 1.
    pub score: f32,
    /// The [`LANDMARKS`] points: `x` and `y` in pixels, `z` the depth relative to the wrist in
    /// the same unit (0 when the detector gives none).
    pub points: [[f32; 3]; LANDMARKS],
}

impl Hand {
    /// The hand with its score held to 0..1, or nothing when a point is not a finite number or
    /// lies absurdly far outside any picture.
    pub fn sanitized(mut self) -> Option<Hand> {
        if self.points.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1.0e6) {
            return None;
        }
        self.score = if self.score.is_finite() { self.score.clamp(0.0, 1.0) } else { 0.0 };
        Some(self)
    }

    /// Landmark `i` in the picture.
    pub fn at(&self, i: usize) -> [f32; 2] {
        self.points.get(i).map_or([0.0, 0.0], |p| [p[0], p[1]])
    }
}

/// Something that finds hands and their landmarks in a picture.
pub trait HandDetector: Send {
    fn detect(&mut self, image: &Rgba) -> Result<Vec<Hand>, String>;
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// A speed-based low-pass filter for one number: slow motion is smoothed hard (no jitter in a
/// still hand), fast motion hardly at all (no lag).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneEuro {
    /// The cutoff at rest, in Hz: lower is steadier.
    pub min_cutoff: f32,
    /// How fast the cutoff rises with speed: higher follows fast moves more closely.
    pub beta: f32,
    /// The cutoff of the speed estimate, in Hz.
    pub d_cutoff: f32,
    x: Option<f32>,
    dx: f32,
}

impl OneEuro {
    pub fn new(min_cutoff: f32, beta: f32) -> OneEuro {
        OneEuro { min_cutoff: min_cutoff.max(0.01), beta: beta.max(0.0), d_cutoff: 1.0, x: None, dx: 0.0 }
    }

    fn alpha(cutoff: f32, dt: f32) -> f32 {
        let tau = 1.0 / (std::f32::consts::TAU * cutoff.max(1.0e-3));
        1.0 / (1.0 + tau / dt)
    }

    /// The filtered value for a new sample `x` taken `dt` seconds after the last one.
    pub fn filter(&mut self, x: f32, dt: f32) -> f32 {
        if !x.is_finite() {
            return self.x.unwrap_or(0.0);
        }
        let dt = if dt.is_finite() { dt.clamp(1.0e-3, 1.0) } else { 1.0 / 30.0 };
        let Some(prev) = self.x else {
            self.x = Some(x);
            self.dx = 0.0;
            return x;
        };
        let speed = (x - prev) / dt;
        self.dx += OneEuro::alpha(self.d_cutoff, dt) * (speed - self.dx);
        let cutoff = self.min_cutoff + self.beta * self.dx.abs();
        let y = prev + OneEuro::alpha(cutoff, dt) * (x - prev);
        self.x = Some(y);
        y
    }

    /// Forgets the past: the next sample passes unchanged.
    pub fn reset(&mut self) {
        self.x = None;
        self.dx = 0.0;
    }
}

/// The lengths of the four fingers from knuckle to tip, in palm lengths (index first).
const FINGER_LEN: [f32; 4] = [0.83, 0.93, 0.85, 0.68];
/// Wrist to middle knuckle, in palm lengths.
const PALM_LEN: f32 = 0.93;
/// Wrist to middle knuckle over the width across the knuckles.
const LEN_OVER_WIDTH: f32 = 1.7;

/// What a gesture reader measures on a hand. Lengths are in pixels unless said otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Features {
    /// The middle of the palm.
    pub palm: [f32; 2],
    /// The hand's size: wrist to middle knuckle, or the width across the knuckles scaled to it,
    /// whichever is larger, so a tilted hand keeps its size.
    pub size: f32,
    /// The width across the knuckles that goes with [`Features::size`].
    pub palm_width: f32,
    /// How folded the thumb and each finger is: 0 straight, 1 folded (thumb first).
    pub curl: [f32; 5],
    /// Thumb tip to index tip, in palm widths.
    pub pinch: f32,
    /// Halfway between the thumb tip and the index tip.
    pub pinch_point: [f32; 2],
    /// Index tip to middle tip, in palm widths.
    pub spread: f32,
    /// The hand's turn in the picture plane, in radians: 0 with the fingers up, positive
    /// clockwise as the picture shows it.
    pub roll: f32,
    /// 1 with the palm to the camera, −1 with the back of the hand, near 0 edge on.
    pub facing: f32,
}

impl Features {
    pub fn of(hand: &Hand) -> Features {
        use joint::{INDEX_MCP, INDEX_TIP, MIDDLE_MCP, MIDDLE_TIP, PINKY_MCP, THUMB_TIP, WRIST};
        let p = |i: usize| hand.at(i);
        let wrist = p(WRIST);
        let size = dist(wrist, p(MIDDLE_MCP)).max(LEN_OVER_WIDTH * dist(p(INDEX_MCP), p(PINKY_MCP))).max(1.0e-3);
        let unit = size / PALM_LEN;
        let palm_width = size / LEN_OVER_WIDTH;
        let mut curl = [0.0f32; 5];
        curl[0] = 1.0 - ((dist(p(THUMB_TIP), p(PINKY_MCP)) / unit - 0.3) / 0.7).clamp(0.0, 1.0);
        for (i, (c, len)) in curl.iter_mut().skip(1).zip(FINGER_LEN).enumerate() {
            let (mcp, tip) = (p(INDEX_MCP + 4 * i), p(INDEX_TIP + 4 * i));
            let reach = (dist(tip, wrist) - dist(mcp, wrist)) / (len * unit);
            *c = 1.0 - reach.clamp(0.0, 1.0);
        }
        let (thumb, index) = (p(THUMB_TIP), p(INDEX_TIP));
        let up = [p(MIDDLE_MCP)[0] - wrist[0], p(MIDDLE_MCP)[1] - wrist[1]];
        let a = [p(INDEX_MCP)[0] - wrist[0], p(INDEX_MCP)[1] - wrist[1]];
        let b = [p(PINKY_MCP)[0] - wrist[0], p(PINKY_MCP)[1] - wrist[1]];
        let cross = a[0] * b[1] - a[1] * b[0];
        let sine = cross / (a[0].hypot(a[1]) * b[0].hypot(b[1])).max(1.0e-6);
        // an open hand seen flat has about 0.57 between those two directions
        let seen = (sine / 0.5).clamp(-1.0, 1.0);
        Features {
            palm: [(wrist[0] + p(INDEX_MCP)[0] + p(PINKY_MCP)[0]) / 3.0, (wrist[1] + p(INDEX_MCP)[1] + p(PINKY_MCP)[1]) / 3.0],
            size,
            palm_width,
            curl,
            pinch: dist(thumb, index) / palm_width,
            pinch_point: [(thumb[0] + index[0]) * 0.5, (thumb[1] + index[1]) * 0.5],
            spread: dist(index, p(MIDDLE_TIP)) / palm_width,
            roll: up[0].atan2(-up[1]),
            facing: match hand.side {
                Side::Right => -seen,
                Side::Left => seen,
            },
        }
    }

    /// How far the hand is, 0 at `near` and 1 at `far`, from its size against the two sizes
    /// measured when the work box was calibrated.
    pub fn depth(&self, near: f32, far: f32) -> f32 {
        if !(near.is_finite() && far.is_finite()) || near <= far || far <= 0.0 {
            return 0.5;
        }
        // size falls as 1/distance: work in 1/size
        let (n, f, s) = (1.0 / near, 1.0 / far, 1.0 / self.size.max(1.0e-3));
        ((s - n) / (f - n)).clamp(0.0, 1.0)
    }
}

/// The shape a hand makes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Shape {
    /// All fingers out.
    Open,
    /// The index finger out, the others folded.
    Point,
    /// Thumb and index tips together.
    Pinch,
    /// All fingers folded.
    Fist,
    /// Index and middle fingers out and together.
    Pen,
    /// Index and middle fingers out and apart.
    Vee,
    /// None of them: a hand at rest, or between shapes.
    #[default]
    Relaxed,
}

/// A finger counts as out below this curl and as folded above [`FOLDED`].
pub const STRAIGHT: f32 = 0.35;
pub const FOLDED: f32 = 0.6;
/// A pinch closes at this many palm widths between thumb and index tips, and opens at
/// [`PINCH_OPEN`]: a hand that is nearly pinching does not flicker.
pub const PINCH_CLOSE: f32 = 0.25;
pub const PINCH_OPEN: f32 = 0.40;
/// Index and middle tips closer than this many palm widths are together (a pen), farther are
/// apart (a V).
pub const TOGETHER: f32 = 0.8;

impl Shape {
    /// The shape of a hand from its measures; `pinching` is the pinch state with its two
    /// thresholds already applied ([`HandTracker`] keeps it).
    pub fn of(f: &Features, pinching: bool) -> Shape {
        let out = |i: usize| f.curl.get(i).is_some_and(|c| *c <= STRAIGHT);
        let folded = |i: usize| f.curl.get(i).is_some_and(|c| *c >= FOLDED);
        if (1..5).all(folded) {
            Shape::Fist
        } else if pinching {
            Shape::Pinch
        } else if (1..5).all(out) {
            Shape::Open
        } else if out(1) && out(2) && folded(3) && folded(4) {
            if f.spread < TOGETHER { Shape::Pen } else { Shape::Vee }
        } else if out(1) && folded(2) && folded(3) && folded(4) {
            Shape::Point
        } else {
            Shape::Relaxed
        }
    }
}

/// A hand followed over frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tracked {
    /// Stays the same while the hand is followed.
    pub id: u32,
    /// The steadied hand.
    pub hand: Hand,
    pub features: Features,
    pub shape: Shape,
    /// The pinch state, with its two thresholds.
    pub pinching: bool,
    /// The palm's speed in pixels a second.
    pub velocity: [f32; 2],
    /// Seconds since it was first seen.
    pub age: f64,
    /// Seconds since it was last detected; 0 when it was seen in the newest frame.
    pub unseen: f64,
}

#[derive(Clone, Debug)]
struct Track {
    out: Tracked,
    filters: Vec<[OneEuro; 3]>,
    born: f64,
    seen: f64,
    /// Frames in a row the detector named the other side.
    other_side: u8,
}

/// Associates detections frame to frame into hands that keep their identity, and steadies them.
#[derive(Clone, Debug)]
pub struct HandTracker {
    tracks: Vec<Track>,
    shown: Vec<Tracked>,
    next: u32,
    last: Option<f64>,
    /// Seconds a hand may go unseen before it is forgotten.
    pub patience: f64,
    /// Detections below this score are not used.
    pub min_score: f32,
    /// The filter's cutoff at rest (Hz) and its speed gain, for points in picture heights.
    pub smoothing: (f32, f32),
}

impl Default for HandTracker {
    fn default() -> Self {
        HandTracker::new(0.3)
    }
}

impl HandTracker {
    pub fn new(patience: f64) -> HandTracker {
        let patience = if patience.is_finite() { patience.clamp(0.0, 10.0) } else { 0.3 };
        HandTracker { tracks: Vec::new(), shown: Vec::new(), next: 0, last: None, patience, min_score: 0.5, smoothing: (1.2, 18.0) }
    }

    /// The hands followed now.
    pub fn hands(&self) -> &[Tracked] {
        &self.shown
    }

    /// Forgets every hand.
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.shown.clear();
        self.last = None;
    }

    /// Takes one frame's detections, seen at time `t` (seconds) in a picture `height` pixels
    /// high; returns the hands followed now. A frame with a time before the last one is taken as
    /// a new start.
    pub fn update(&mut self, hands: &[Hand], height: f32, t: f64) -> &[Tracked] {
        let t = if t.is_finite() { t } else { self.last.unwrap_or(0.0) };
        if self.last.is_some_and(|l| t < l) {
            self.clear();
        }
        let dt = self.last.map_or(1.0 / 30.0, |l| (t - l) as f32).clamp(1.0e-3, 1.0);
        self.last = Some(t);
        let height = if height.is_finite() && height > 1.0 { height } else { 1.0 };
        let seen: Vec<(Hand, Features)> =
            hands.iter().take(MAX_DETECTIONS).filter_map(|h| h.sanitized()).filter(|h| h.score >= self.min_score).map(|h| (h, Features::of(&h))).collect();
        // every track against every detection, nearest first; the palm is expected where its
        // speed carries it
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (ti, tr) in self.tracks.iter().enumerate() {
            let ahead = (t - tr.seen) as f32;
            let at = [tr.out.features.palm[0] + tr.out.velocity[0] * ahead, tr.out.features.palm[1] + tr.out.velocity[1] * ahead];
            for (di, (h, f)) in seen.iter().enumerate() {
                let near = dist(at, f.palm).min(dist(tr.out.features.palm, f.palm));
                let mut cost = near / tr.out.features.size.max(f.size);
                if h.side != tr.out.hand.side {
                    cost *= 1.5;
                }
                if cost < 2.5 {
                    pairs.push((cost, ti, di));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut track_used = vec![false; self.tracks.len()];
        let mut det_used = vec![false; seen.len()];
        for (_, ti, di) in pairs {
            let (Some(tu), Some(du)) = (track_used.get_mut(ti), det_used.get_mut(di)) else { continue };
            if *tu || *du {
                continue;
            }
            *tu = true;
            *du = true;
            if let (Some(tr), Some((h, _))) = (self.tracks.get_mut(ti), seen.get(di)) {
                tr.take(h, height, dt, t, self.smoothing);
            }
        }
        for (tr, used) in self.tracks.iter_mut().zip(&track_used) {
            if !used {
                tr.out.unseen = t - tr.seen;
                tr.out.age = t - tr.born;
            }
        }
        let patience = self.patience;
        self.tracks.retain(|tr| tr.out.unseen <= patience);
        for ((h, f), used) in seen.iter().zip(&det_used) {
            if !used && self.tracks.len() < MAX_HANDS {
                let id = self.next;
                self.next = self.next.wrapping_add(1);
                let pinching = f.pinch <= PINCH_CLOSE;
                let out = Tracked { id, hand: *h, features: *f, shape: Shape::of(f, pinching), pinching, velocity: [0.0, 0.0], age: 0.0, unseen: 0.0 };
                let mut tr = Track { out, filters: vec![[OneEuro::new(self.smoothing.0, self.smoothing.1); 3]; LANDMARKS], born: t, seen: t, other_side: 0 };
                tr.take(h, height, dt, t, self.smoothing);
                self.tracks.push(tr);
            }
        }
        self.shown.clear();
        self.shown.extend(self.tracks.iter().map(|tr| tr.out));
        &self.shown
    }
}

impl Track {
    fn take(&mut self, h: &Hand, height: f32, dt: f32, t: f64, smoothing: (f32, f32)) {
        let before = self.out.features.palm;
        let fresh = self.seen == t && self.born == t;
        let mut hand = *h;
        // the side is kept unless the detector insists on the other one
        if h.side == self.out.hand.side {
            self.other_side = 0;
        } else {
            self.other_side = self.other_side.saturating_add(1);
            if self.other_side < 10 {
                hand.side = self.out.hand.side;
            } else {
                self.other_side = 0;
            }
        }
        for (p, f) in hand.points.iter_mut().zip(self.filters.iter_mut()) {
            for (v, one) in p.iter_mut().zip(f.iter_mut()) {
                one.min_cutoff = smoothing.0.max(0.01);
                one.beta = smoothing.1.max(0.0);
                *v = one.filter(*v / height, dt) * height;
            }
        }
        let f = Features::of(&hand);
        let pinching = if self.out.pinching { f.pinch < PINCH_OPEN } else { f.pinch <= PINCH_CLOSE };
        let raw = if fresh { [0.0, 0.0] } else { [(f.palm[0] - before[0]) / dt, (f.palm[1] - before[1]) / dt] };
        let velocity = [self.out.velocity[0] + 0.5 * (raw[0] - self.out.velocity[0]), self.out.velocity[1] + 0.5 * (raw[1] - self.out.velocity[1])];
        self.out = Tracked { id: self.out.id, hand, features: f, shape: Shape::of(&f, pinching), pinching, velocity, age: t - self.born, unseen: 0.0 };
        self.seen = t;
    }
}

/// What a drawn stroke is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StrokeKind {
    /// A closed loop: its middle and its half width and half height.
    Loop { centre: [f32; 2], radius: [f32; 2] },
    /// A straight line from `a` to `b`.
    Line { a: [f32; 2], b: [f32; 2] },
    /// An open curve.
    Curve,
}

/// A stroke as read, with how well it fits, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeRead {
    pub kind: StrokeKind,
    pub score: f32,
}

/// The length of a stroke.
pub fn stroke_length(points: &[[f32; 2]]) -> f32 {
    points.iter().zip(points.iter().skip(1)).take(MAX_STROKE).map(|(a, b)| dist(*a, *b)).sum()
}

/// Reads a drawn stroke: a loop when its ends meet, a line when it is straight, else a curve.
/// Nothing for a stroke too short to mean anything (fewer than four points, or shorter than
/// `min_length`).
pub fn read_stroke(points: &[[f32; 2]], min_length: f32) -> Option<StrokeRead> {
    let points = points.get(..points.len().min(MAX_STROKE))?;
    if points.len() < 4 || points.iter().flatten().any(|v| !v.is_finite()) {
        return None;
    }
    let length = stroke_length(points);
    if !(length.is_finite() && length > min_length.max(1.0e-3)) {
        return None;
    }
    let (first, last) = (*points.first()?, *points.last()?);
    let gap = dist(first, last);
    let mut lo = first;
    let mut hi = first;
    for p in points {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    let straight = gap / length;
    if straight > 0.9 {
        return Some(StrokeRead { kind: StrokeKind::Line { a: first, b: last }, score: ((straight - 0.9) / 0.1).clamp(0.0, 1.0) });
    }
    // a circle of this length is length/π across: the ends meet when the gap is a small part of that
    let across = length / std::f32::consts::PI;
    if gap < 0.35 * across {
        let centre = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
        let radius = [((hi[0] - lo[0]) * 0.5).max(1.0e-3), ((hi[1] - lo[1]) * 0.5).max(1.0e-3)];
        // how far the points stray from the ellipse through the box
        let stray = points
            .iter()
            .map(|p| {
                let (x, y) = ((p[0] - centre[0]) / radius[0], (p[1] - centre[1]) / radius[1]);
                (x.hypot(y) - 1.0).abs()
            })
            .sum::<f32>()
            / points.len() as f32;
        let closed = 1.0 - gap / (0.35 * across);
        return Some(StrokeRead { kind: StrokeKind::Loop { centre, radius }, score: (closed * (1.0 - stray).clamp(0.0, 1.0)).clamp(0.0, 1.0) });
    }
    Some(StrokeRead { kind: StrokeKind::Curve, score: (1.0 - straight).clamp(0.0, 1.0) })
}

/// Which way a circle was drawn, as the points were given (`y` down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Clockwise,
    Anticlockwise,
}

/// Watches a moving point for full circles: it adds up how much the direction of travel turns
/// and reports each whole turn, once, with its sense. Standing still, wandering or a turn drawn
/// too slowly or too small adds up to nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Winding {
    last: Option<[f32; 2]>,
    heading: Option<[f32; 2]>,
    turned: f32,
    travelled: f32,
    since: f64,
    moved: f64,
}

impl Winding {
    /// Forgets the turn so far.
    pub fn reset(&mut self) {
        *self = Winding::default();
    }

    /// How much of a turn has been drawn, 0 to 1.
    pub fn progress(&self) -> f32 {
        (self.turned.abs() / std::f32::consts::TAU).clamp(0.0, 1.0)
    }

    /// Takes the point at time `t` (seconds). `step` is the least move that counts (smaller is
    /// jitter) and `min_round` the least distance a full circle must cover.
    pub fn push(&mut self, p: [f32; 2], t: f64, step: f32, min_round: f32) -> Option<Turn> {
        if !(p[0].is_finite() && p[1].is_finite() && t.is_finite()) {
            return None;
        }
        let step = if step.is_finite() { step.max(1.0e-3) } else { 1.0 };
        let Some(last) = self.last else {
            self.last = Some(p);
            self.since = t;
            self.moved = t;
            return None;
        };
        // a pause or a turn that drags on starts over
        if t - self.moved > 0.5 || t - self.since > 2.5 || t < self.moved {
            self.reset();
            self.last = Some(p);
            self.since = t;
            self.moved = t;
            return None;
        }
        let d = [p[0] - last[0], p[1] - last[1]];
        let len = d[0].hypot(d[1]);
        if len < step {
            return None;
        }
        self.last = Some(p);
        self.moved = t;
        let dir = [d[0] / len, d[1] / len];
        if let Some(h) = self.heading {
            let angle = (h[0] * dir[1] - h[1] * dir[0]).atan2(h[0] * dir[0] + h[1] * dir[1]);
            // turning back the other way starts a new circle
            if self.turned != 0.0 && angle.signum() != self.turned.signum() && angle.abs() > 0.6 {
                self.turned = 0.0;
                self.travelled = 0.0;
                self.since = t;
            }
            self.turned += angle;
            self.travelled += len;
        }
        self.heading = Some(dir);
        if self.turned.abs() >= std::f32::consts::TAU {
            let turn = if self.turned > 0.0 { Turn::Clockwise } else { Turn::Anticlockwise };
            let big = self.travelled >= min_round;
            self.turned = 0.0;
            self.travelled = 0.0;
            self.since = t;
            return big.then_some(turn);
        }
        None
    }
}

/// A drawn hand: the shape, where its wrist is, how long its palm is (pixels), its turn in the
/// picture plane (radians, clockwise), which hand it is and whether its back is to the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Synth {
    pub shape: Shape,
    pub wrist: [f32; 2],
    pub size: f32,
    pub roll: f32,
    pub side: Side,
    pub back: bool,
}

impl Default for Synth {
    fn default() -> Self {
        Synth { shape: Shape::Open, wrist: [0.0, 0.0], size: 100.0, roll: 0.0, side: Side::Right, back: false }
    }
}

/// A hand of our own proportions in the given shape, as a camera would see it: for tests,
/// previews and the glyphs that explain a gesture.
pub fn synth(s: Synth) -> Hand {
    // knuckle position and lean (degrees) of each finger, and its three bone lengths
    const FINGERS: [([f32; 2], f32, [f32; 3]); 4] = [
        ([-0.20, -0.88], -9.0, [0.40, 0.24, 0.19]),
        ([0.00, -0.93], 0.0, [0.45, 0.27, 0.21]),
        ([0.18, -0.88], 8.0, [0.41, 0.25, 0.19]),
        ([0.33, -0.78], 17.0, [0.32, 0.19, 0.17]),
    ];
    const THUMB: [f32; 3] = [0.30, 0.24, 0.20];
    // curl of the thumb and each finger
    let curl: [f32; 5] = match s.shape {
        Shape::Open => [0.0; 5],
        Shape::Point => [0.9, 0.0, 1.0, 1.0, 1.0],
        Shape::Fist => [1.0; 5],
        Shape::Pen | Shape::Vee => [0.9, 0.0, 0.0, 1.0, 1.0],
        Shape::Relaxed => [0.35, 0.3, 0.35, 0.4, 0.45],
        Shape::Pinch => [0.0, 0.5, 0.15, 0.2, 0.25],
    };
    let mut p = [[0.0f32; 2]; LANDMARKS];
    let mut t = [-0.2f32, -0.2];
    p[1] = t;
    for (j, len) in THUMB.iter().enumerate() {
        let a = (-52.0 + curl[0] * 42.0 * (j as f32 + 1.0)).to_radians();
        t = [t[0] + a.sin() * len, t[1] - a.cos() * len];
        p[2 + j] = t;
    }
    for (i, (base, lean, lens)) in FINGERS.iter().enumerate() {
        let mut q = *base;
        p[5 + 4 * i] = q;
        let lean = lean
            + match (s.shape, i) {
                (Shape::Vee, 0) => -9.0,
                (Shape::Vee, 1) => 8.0,
                (Shape::Pen, 0) => 4.0,
                (Shape::Pen, 1) => -2.0,
                _ => 0.0,
            };
        let a = lean.to_radians();
        let mut bend = 0.0f32;
        for (j, len) in lens.iter().enumerate() {
            bend += curl[i + 1] * 84.0;
            let k = bend.to_radians().cos();
            q = [q[0] + a.sin() * len * k, q[1] - a.cos() * len * k];
            p[6 + 4 * i + j] = q;
        }
    }
    if s.shape == Shape::Pinch {
        // the thumb tip meets the index tip
        let (tip, mcp) = (p[8], p[2]);
        p[4] = [tip[0] - 0.02, tip[1] + 0.03];
        p[3] = [(mcp[0] + p[4][0]) * 0.5 - 0.1, (mcp[1] + p[4][1]) * 0.5 + 0.02];
    }
    // a right hand, palm to the camera, has its thumb on the picture's right
    let flip = match (s.side, s.back) {
        (Side::Right, false) | (Side::Left, true) => -1.0,
        _ => 1.0,
    };
    let size = if s.size.is_finite() { s.size } else { 100.0 };
    let (sin, cos) = if s.roll.is_finite() { s.roll.sin_cos() } else { (0.0, 1.0) };
    let mut points = [[0.0f32; 3]; LANDMARKS];
    for (out, q) in points.iter_mut().zip(p) {
        let (u, v) = (q[0] * flip, q[1]);
        *out = [s.wrist[0] + size * (u * cos - v * sin), s.wrist[1] + size * (u * sin + v * cos), 0.0];
    }
    Hand { side: s.side, score: 1.0, points }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn shape_of(shape: Shape) -> Shape {
        let h = synth(Synth { shape, wrist: [300.0, 400.0], ..Synth::default() });
        let f = Features::of(&h);
        Shape::of(&f, f.pinch <= PINCH_CLOSE)
    }

    #[test]
    fn every_drawn_shape_is_read_back_at_any_size_turn_and_side() {
        for shape in [Shape::Open, Shape::Point, Shape::Pinch, Shape::Fist, Shape::Pen, Shape::Vee, Shape::Relaxed] {
            assert_eq!(shape_of(shape), shape);
            for (size, roll, side, back) in [(40.0, 0.7, Side::Left, false), (260.0, -1.2, Side::Right, true), (90.0, 3.0, Side::Left, true)] {
                let h = synth(Synth { shape, wrist: [500.0, 300.0], size, roll, side, back });
                let f = Features::of(&h);
                assert_eq!(Shape::of(&f, f.pinch <= PINCH_CLOSE), shape, "{shape:?} at size {size}, roll {roll}, {side:?}, back {back}");
            }
        }
    }

    #[test]
    fn measures_follow_the_hand() {
        let open =
            |roll: f32, side: Side, back: bool, size: f32| Features::of(&synth(Synth { roll, side, back, size, wrist: [400.0, 400.0], ..Synth::default() }));
        let f = open(0.0, Side::Right, false, 100.0);
        assert!(f.facing > 0.5, "a palm to the camera: {}", f.facing);
        assert!(open(0.0, Side::Right, true, 100.0).facing < -0.5, "the back of the hand");
        assert!(open(0.0, Side::Left, false, 100.0).facing > 0.5, "either hand");
        assert!(f.roll.abs() < 0.05, "fingers up: {}", f.roll);
        let turned = open(0.6, Side::Right, false, 100.0);
        assert!((turned.roll - 0.6).abs() < 0.05, "{}", turned.roll);
        assert!(turned.facing > 0.5, "turning in the picture keeps the palm facing");
        let far = open(0.0, Side::Right, false, 50.0);
        assert!(far.size < f.size && far.depth(120.0, 40.0) > f.depth(120.0, 40.0), "a smaller hand is farther");
        assert!((far.pinch - f.pinch).abs() < 0.01, "the pinch measure does not depend on distance");
        assert_eq!(f.depth(f32::NAN, 0.0), 0.5);
    }

    #[test]
    fn the_filter_steadies_a_still_hand_and_follows_a_fast_one() {
        let mut still = OneEuro::new(1.2, 18.0);
        let mut worst = 0.0f32;
        for i in 0..120 {
            let noise = if i % 2 == 0 { 0.004 } else { -0.004 };
            let y = still.filter(0.5 + noise, 1.0 / 30.0);
            if i > 30 {
                worst = worst.max((y - 0.5).abs());
            }
        }
        assert!(worst < 0.002, "jitter is at least halved: {worst}");
        let mut fast = OneEuro::new(1.2, 18.0);
        let mut y = 0.0;
        for i in 0..15 {
            y = fast.filter(i as f32 * 0.05, 1.0 / 30.0);
        }
        assert!(0.7 - y < 0.05, "a fast move lags by less than a frame's travel: {y}");
        assert!(fast.filter(f32::NAN, 0.0).is_finite());
    }

    fn at(x: f32, y: f32, shape: Shape, side: Side) -> Hand {
        synth(Synth { shape, wrist: [x, y], side, ..Synth::default() })
    }

    #[test]
    fn hands_keep_their_identity_and_are_forgotten_after_the_patience() {
        let mut t = HandTracker::new(0.3);
        t.update(&[at(300.0, 500.0, Shape::Open, Side::Left), at(900.0, 500.0, Shape::Open, Side::Right)], 720.0, 0.0);
        let (left, right) = (t.hands()[0].id, t.hands()[1].id);
        // they move, the detector lists them the other way round and misnames one side once
        for i in 1..=10 {
            let dx = i as f32 * 12.0;
            t.update(
                &[at(900.0 - dx, 500.0, Shape::Open, if i == 4 { Side::Left } else { Side::Right }), at(300.0 + dx, 500.0, Shape::Open, Side::Left)],
                720.0,
                f64::from(i) / 30.0,
            );
        }
        let now = t.hands();
        assert_eq!(now.len(), 2);
        let l = now.iter().find(|h| h.id == left).unwrap();
        let r = now.iter().find(|h| h.id == right).unwrap();
        assert!(l.features.palm[0] < r.features.palm[0] && l.hand.side == Side::Left && r.hand.side == Side::Right);
        assert!(l.velocity[0] > 100.0 && r.velocity[0] < -100.0, "{:?} {:?}", l.velocity, r.velocity);
        // one hand goes: it stays, unseen, for the patience, then is forgotten
        t.update(&[at(420.0, 500.0, Shape::Open, Side::Left)], 720.0, 0.5);
        let gone = t.hands().iter().find(|h| h.id == right).unwrap();
        assert!(gone.unseen > 0.1 && gone.unseen <= 0.3);
        t.update(&[at(420.0, 500.0, Shape::Open, Side::Left)], 720.0, 0.8);
        assert!(t.hands().iter().all(|h| h.id != right));
        // a new hand is a new identity
        t.update(&[at(420.0, 500.0, Shape::Open, Side::Left), at(900.0, 300.0, Shape::Fist, Side::Right)], 720.0, 0.9);
        assert!(t.hands().iter().any(|h| h.id != left && h.id != right && h.shape == Shape::Fist));
    }

    #[test]
    fn a_pinch_closes_and_opens_at_different_gaps_and_weak_or_broken_detections_are_ignored() {
        let mut t = HandTracker::new(0.3);
        t.smoothing = (1000.0, 0.0);
        let mut hand = |gap: f32, time: f64| {
            let mut h = at(400.0, 400.0, Shape::Pinch, Side::Right);
            let w = Features::of(&h).palm_width;
            h.points[joint::THUMB_TIP] = [h.points[joint::INDEX_TIP][0] + gap * w, h.points[joint::INDEX_TIP][1], 0.0];
            t.update(&[h], 720.0, time).first().map(|x| x.pinching)
        };
        assert_eq!(hand(0.6, 0.0), Some(false));
        assert_eq!(hand(0.32, 0.1), Some(false), "between the thresholds an open pinch stays open");
        assert_eq!(hand(0.2, 0.2), Some(true));
        assert_eq!(hand(0.32, 0.3), Some(true), "and a closed one stays closed");
        assert_eq!(hand(0.5, 0.4), Some(false));
        let mut t = HandTracker::default();
        let mut weak = at(400.0, 400.0, Shape::Open, Side::Right);
        weak.score = 0.2;
        let mut broken = at(400.0, 400.0, Shape::Open, Side::Right);
        broken.points[3][1] = f32::NAN;
        assert!(t.update(&[weak, broken], 720.0, 0.0).is_empty());
        let many = vec![at(400.0, 400.0, Shape::Open, Side::Right); 200];
        let spread: Vec<Hand> = many.iter().enumerate().map(|(i, h)| Hand { points: h.points.map(|p| [p[0] + i as f32 * 900.0, p[1], 0.0]), ..*h }).collect();
        assert!(t.update(&spread, 720.0, 0.1).len() <= MAX_HANDS);
    }

    fn circle(n: usize, turns: f32, r: f32) -> Vec<[f32; 2]> {
        (0..=n).map(|i| (i as f32 / n as f32 * turns * std::f32::consts::TAU).sin_cos()).map(|(s, c)| [500.0 + r * c, 300.0 + r * s]).collect()
    }

    #[test]
    fn strokes_are_read_as_a_loop_a_line_or_a_curve() {
        let ring = circle(48, 0.97, 120.0);
        let read = read_stroke(&ring, 50.0).unwrap();
        let StrokeKind::Loop { centre, radius } = read.kind else { panic!("{read:?}") };
        assert!((centre[0] - 500.0).abs() < 8.0 && (radius[0] - 120.0).abs() < 8.0 && read.score > 0.6, "{read:?}");
        let line: Vec<[f32; 2]> = (0..30).map(|i| [100.0 + i as f32 * 10.0, 200.0 + (i % 2) as f32 * 2.0]).collect();
        assert!(matches!(read_stroke(&line, 50.0).unwrap().kind, StrokeKind::Line { .. }));
        let arc = circle(30, 0.5, 120.0);
        assert_eq!(read_stroke(&arc, 50.0).unwrap().kind, StrokeKind::Curve);
        assert!(read_stroke(&ring, 5000.0).is_none(), "too short to mean anything");
        assert!(read_stroke(&[[0.0, 0.0], [f32::NAN, 1.0], [2.0, 2.0], [3.0, 3.0]], 0.0).is_none());
        assert!(read_stroke(&[], 0.0).is_none());
    }

    #[test]
    fn a_full_circle_is_one_turn_with_its_sense_and_wandering_is_none() {
        let mut w = Winding::default();
        let mut turns = Vec::new();
        for (i, p) in circle(60, 1.1, 80.0).into_iter().enumerate() {
            turns.extend(w.push(p, i as f64 / 60.0, 2.0, 200.0));
        }
        assert_eq!(turns, vec![Turn::Clockwise], "y is down, so increasing angle is clockwise on screen");
        let mut w = Winding::default();
        let mut turns = Vec::new();
        for (i, p) in circle(60, 1.1, 80.0).into_iter().rev().enumerate() {
            turns.extend(w.push(p, i as f64 / 60.0, 2.0, 200.0));
        }
        assert_eq!(turns, vec![Turn::Anticlockwise]);
        // a tiny circle, a slow one and a straight sweep are nothing
        let mut w = Winding::default();
        assert!(circle(60, 1.2, 6.0).into_iter().enumerate().all(|(i, p)| w.push(p, i as f64 / 60.0, 0.2, 200.0).is_none()));
        let mut w = Winding::default();
        assert!(circle(60, 1.2, 80.0).into_iter().enumerate().all(|(i, p)| w.push(p, i as f64 / 10.0, 2.0, 200.0).is_none()));
        let mut w = Winding::default();
        assert!((0..200).all(|i| w.push([i as f32 * 5.0, 100.0 + (i % 3) as f32], f64::from(i) / 60.0, 2.0, 200.0).is_none()));
    }

    proptest! {
        #[test]
        fn hostile_hands_never_break_the_tracker(vals in proptest::collection::vec(proptest::num::f32::ANY, 0..400), t in proptest::num::f64::ANY, height in proptest::num::f32::ANY) {
            let hands: Vec<Hand> = vals
                .chunks(64)
                .map(|c| {
                    let mut points = [[0.0f32; 3]; LANDMARKS];
                    for (p, v) in points.iter_mut().flatten().zip(c) {
                        *p = *v;
                    }
                    Hand { side: Side::Left, score: c.first().copied().unwrap_or(1.0), points }
                })
                .collect();
            let mut tr = HandTracker::default();
            tr.update(&hands, height, 0.0);
            let out = tr.update(&hands, height, t).to_vec();
            prop_assert!(out.len() <= MAX_HANDS);
            for h in out {
                prop_assert!(h.hand.points.iter().flatten().all(|v| v.is_finite()));
                prop_assert!(h.features.pinch.is_finite() && h.features.size.is_finite() && h.features.roll.is_finite());
            }
            let pts: Vec<[f32; 2]> = vals.chunks(2).map(|c| [c[0], c.get(1).copied().unwrap_or(0.0)]).collect();
            let _ = read_stroke(&pts, 1.0);
            let mut w = Winding::default();
            for p in &pts {
                let _ = w.push(*p, t, vals.first().copied().unwrap_or(1.0), 10.0);
            }
        }
    }
}
