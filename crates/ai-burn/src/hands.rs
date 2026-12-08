//! AI Hand Tracking: the hands in a camera picture, each as 21 points with a left or right and
//! a score, on the hand card (`weavecraft_ai::card::HAND_TRACKING`).
//!
//! The publisher's bundle holds two graphs, read and run as they are ([`crate::tflite`]). The
//! first finds palms in the whole picture, squeezed into 192×192 with its shape kept (the rest
//! black): 2016 boxes on a fixed grid of anchors, each with a score and seven points. The second
//! takes a 224×224 crop around one hand, turned so the wrist is at the bottom, and gives the 21
//! points, whether a hand is there, and which hand it is.
//!
//! As in the published method (F. Zhang et al., *MediaPipe Hands: On-device Real-time Hand
//! Tracking*, 2020), the palm graph does not run on every frame: a hand that was found is
//! followed by cropping the next picture around its points, and the palm graph looks for new
//! hands only while fewer are followed than asked for. The numbers that tie the two graphs
//! together (the anchor grid, the box scales, the crop's size and shift) are the ones published
//! with the model.
//!
//! The picture is taken as the camera saw it, not mirrored. The hand graph's left-or-right number
//! is high for what a mirror would call a left hand, which in such a picture is the person's own
//! right hand (checked on a photograph of a right hand, seen from both sides).

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::HAND_TRACKING;
use weavecraft_ai::{AiError, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::tflite::{Graph, stored_entry};

/// Points per hand.
pub const POINTS: usize = 21;
/// The most hands followed at once.
pub const MAX_HANDS: usize = 4;
/// Numbers per hand in the output: left or right, the score, then x, y and depth of each point.
const PACKED: usize = 2 + 3 * POINTS;
/// A palm or a hand counts from this score.
const THRESHOLD: f32 = 0.5;
/// The largest bundle read (the published one is under 8 MB).
const MAX_BUNDLE: u64 = 64 << 20;
/// The points whose box places the next crop: the palm and the first finger joints, so curling
/// the fingers does not move it.
const BOX_POINTS: [usize; 12] = [0, 1, 2, 3, 5, 6, 9, 10, 13, 14, 17, 18];

/// One hand as the model found it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The person's own left hand (else the right).
    pub left: bool,
    /// How sure the model is that this is a hand, 0 to 1.
    pub score: f32,
    /// The 21 points in picture pixels: x, y, and depth relative to the wrist in the same unit.
    pub points: [[f32; 3]; POINTS],
}

/// The hands as the flat numbers a job returns.
pub fn pack(hands: &[Found]) -> Vec<f32> {
    let mut out = Vec::with_capacity(1 + hands.len() * PACKED);
    out.push(hands.len() as f32);
    for h in hands {
        out.push(if h.left { 0.0 } else { 1.0 });
        out.push(h.score);
        out.extend(h.points.iter().flatten());
    }
    out
}

/// Reads [`pack`]'s numbers back; a hand with a number that is not finite is left out.
pub fn unpack(numbers: &[f32]) -> Vec<Found> {
    let mut out = Vec::new();
    for chunk in numbers.get(1..).unwrap_or_default().as_chunks::<PACKED>().0.iter().take(MAX_HANDS) {
        if chunk.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let mut points = [[0.0f32; 3]; POINTS];
        for (p, v) in points.iter_mut().flatten().zip(chunk.iter().skip(2)) {
            *p = *v;
        }
        out.push(Found { left: chunk.first().is_some_and(|s| *s < 0.5), score: chunk.get(1).copied().unwrap_or(0.0).clamp(0.0, 1.0), points });
    }
    out
}

/// A square of the picture, turned: its middle, its side and its turn (radians, clockwise as the
/// picture shows it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Roi {
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    pub rot: f32,
}

impl Roi {
    pub(crate) fn sound(&self, w: f32, h: f32) -> bool {
        let all = [self.cx, self.cy, self.size, self.rot];
        all.iter().all(|v| v.is_finite())
            && self.size >= 8.0
            && self.size <= 4.0 * w.max(h)
            && self.cx.abs() <= 4.0 * w.max(h)
            && self.cy.abs() <= 4.0 * w.max(h)
    }

    /// The picture point of a place in the square, 0..1 across and down.
    pub(crate) fn at(&self, u: f32, v: f32) -> [f32; 2] {
        let (s, c) = self.rot.sin_cos();
        [self.cx + self.size * ((u - 0.5) * c - (v - 0.5) * s), self.cy + self.size * ((u - 0.5) * s + (v - 0.5) * c)]
    }
}

/// The palm graph's anchors: the middles of its grid cells, 0..1, two per cell of the 24×24 grid
/// then six per cell of the 12×12 grid.
pub fn anchors() -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(2016);
    for (cells, per) in [(24usize, 2usize), (12, 6)] {
        for y in 0..cells {
            for x in 0..cells {
                for _ in 0..per {
                    out.push([(x as f32 + 0.5) / cells as f32, (y as f32 + 0.5) / cells as f32]);
                }
            }
        }
    }
    out
}

/// A palm the first graph found, in the squeezed square (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palm {
    /// Left, top, right, bottom.
    pub rect: [f32; 4],
    pub wrist: [f32; 2],
    /// The middle finger's first joint.
    pub middle: [f32; 2],
    pub score: f32,
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> f32 {
    let ix = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let iy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - ix * iy;
    if union > 0.0 { ix * iy / union } else { 0.0 }
}

/// The palms in the first graph's output: `boxes` holds 18 numbers per anchor (the box's middle
/// and size, then seven points, in input pixels from the anchor) and `scores` one. The strongest
/// first, a box that overlaps a stronger one left out.
pub fn decode(boxes: &[f32], scores: &[f32], anchors: &[[f32; 2]], side: f32) -> Vec<Palm> {
    let mut found: Vec<Palm> = Vec::new();
    for ((raw, score), a) in boxes.as_chunks::<18>().0.iter().zip(scores).zip(anchors) {
        let score = 1.0 / (1.0 + (-score.clamp(-100.0, 100.0)).exp());
        if score.is_nan() || score < THRESHOLD || raw.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let at = |k: usize| [raw[k] / side + a[0], raw[k + 1] / side + a[1]];
        let ([cx, cy], w, h) = (at(0), raw[2] / side, raw[3] / side);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        found.push(Palm { rect: [cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0], wrist: at(4), middle: at(8), score });
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Palm> = Vec::new();
    for p in found {
        if kept.len() < 2 * MAX_HANDS && kept.iter().all(|k| overlap(k.rect, p.rect) < 0.3) {
            kept.push(p);
        }
    }
    kept
}

/// The turn that brings the direction from `from` to `to` upright.
fn upright(from: [f32; 2], to: [f32; 2]) -> f32 {
    let rot = std::f32::consts::FRAC_PI_2 - (-(to[1] - from[1])).atan2(to[0] - from[0]);
    rot - std::f32::consts::TAU * ((rot + std::f32::consts::PI) / std::f32::consts::TAU).floor()
}

/// The crop for a palm found in a picture `w` by `h`: turned so the wrist is under the middle
/// finger, 2.6 times the palm's box, moved half a box towards the fingers.
pub fn roi_of_palm(p: &Palm, w: f32, h: f32) -> Roi {
    let side = w.max(h);
    let place = |q: [f32; 2]| [q[0] * side - (side - w) / 2.0, q[1] * side - (side - h) / 2.0];
    let rot = upright(place(p.wrist), place(p.middle));
    let [cx, cy] = place([(p.rect[0] + p.rect[2]) / 2.0, (p.rect[1] + p.rect[3]) / 2.0]);
    let long = (p.rect[2] - p.rect[0]).max(p.rect[3] - p.rect[1]) * side;
    Roi { cx: cx + 0.5 * long * rot.sin(), cy: cy - 0.5 * long * rot.cos(), size: 2.6 * long, rot }
}

/// The crop that follows a hand into the next picture: around its palm and first finger joints,
/// turned so the wrist is under the knuckles, twice their box, moved a tenth towards the fingers.
pub fn roi_of_points(points: &[[f32; 3]; POINTS]) -> Roi {
    let p = |i: usize| [points[i][0], points[i][1]];
    let knuckles = [((p(5)[0] + p(13)[0]) / 2.0 + p(9)[0]) / 2.0, ((p(5)[1] + p(13)[1]) / 2.0 + p(9)[1]) / 2.0];
    let rot = upright(p(0), knuckles);
    let (s, c) = rot.sin_cos();
    // the box of the points in the turned frame
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for i in BOX_POINTS {
        let [x, y] = p(i);
        let q = [x * c + y * s, -x * s + y * c];
        lo = [lo[0].min(q[0]), lo[1].min(q[1])];
        hi = [hi[0].max(q[0]), hi[1].max(q[1])];
    }
    let (u, v) = ((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0);
    let long = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    Roi { cx: u * c - v * s + 0.1 * long * s, cy: u * s + v * c - 0.1 * long * c, size: 2.0 * long, rot }
}

/// The square `roi` of a picture as `[3, n, n]` planes in 0..1, sampled between pixels; outside
/// the picture is black.
pub fn crop(p: &Picture, roi: &Roi, n: usize) -> Vec<f32> {
    let (w, h) = (p.width as usize, p.height as usize);
    let mut out = vec![0.0f32; 3 * n * n];
    let px = |x: usize, y: usize| p.rgba.get(y * w + x).copied().unwrap_or([0.0; 4]);
    for j in 0..n {
        for i in 0..n {
            let [x, y] = roi.at((i as f32 + 0.5) / n as f32, (j as f32 + 0.5) / n as f32);
            let inside = x >= -1.0 && y >= -1.0 && x <= w as f32 && y <= h as f32;
            if !inside || w == 0 || h == 0 {
                continue;
            }
            let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
            let (x0, y0) = (x.floor() as usize, y.floor() as usize);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let (fx, fy) = (x - x0 as f32, y - y0 as f32);
            let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
            for ch in 0..3 {
                let v = a[ch] * (1.0 - fx) * (1.0 - fy) + b[ch] * fx * (1.0 - fy) + c[ch] * (1.0 - fx) * fy + d[ch] * fx * fy;
                if let Some(slot) = out.get_mut((ch * n + j) * n + i) {
                    *slot = v.clamp(0.0, 1.0);
                }
            }
        }
    }
    out
}

/// The second graph's 63 numbers (x, y, depth in crop pixels) as points of the picture.
pub fn project(roi: &Roi, marks: &[f32], side: f32) -> [[f32; 3]; POINTS] {
    let mut out = [[0.0f32; 3]; POINTS];
    for (o, m) in out.iter_mut().zip(marks.as_chunks::<3>().0) {
        let [x, y] = roi.at(m[0] / side, m[1] / side);
        *o = [x, y, m[2] / side * roi.size];
    }
    out
}

/// Whether two crops are around the same hand.
fn same_hand(a: &Roi, b: &Roi) -> bool {
    (a.cx - b.cx).hypot(a.cy - b.cy) < 0.3 * a.size.max(b.size)
}

/// The engine's runner for the hand card.
pub struct HandsRunner;

impl Runner for HandsRunner {
    fn card(&self) -> &'static ModelCard {
        &HAND_TRACKING
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let fail = |why: String| AiError::Load { label: HAND_TRACKING.label.to_string(), why };
        let path = files.first().ok_or_else(|| fail("no model file".into()))?;
        let size = std::fs::metadata(path).map_err(|e| fail(e.to_string()))?.len();
        if size > MAX_BUNDLE {
            return Err(fail("the model file is larger than this model can be".into()));
        }
        let bundle = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
        let (device, place) = pick();
        let hands = guarded(|| Hands::read(&bundle, device, place)).ok_or_else(|| fail("the graphics layer stopped".into()))?.map_err(fail)?;
        log::info!("AI Hand Tracking loaded on the {place}");
        Ok(Box::new(hands))
    }
}

struct Hands {
    palm: Graph,
    marks: Graph,
    anchors: Vec<[f32; 2]>,
    device: Device,
    place: &'static str,
    /// The crops of the hands followed from the last picture.
    following: Vec<Roi>,
    pictures: u64,
}

impl Hands {
    fn read(bundle: &[u8], device: Device, place: &'static str) -> Result<Hands, String> {
        let palm = Graph::read(stored_entry(bundle, "hand_detector.tflite")?, &device)?;
        let marks = Graph::read(stored_entry(bundle, "hand_landmarks_detector.tflite")?, &device)?;
        if palm.size[0] != palm.size[1] || marks.size[0] != marks.size[1] {
            return Err("the model's graphs do not take square pictures".into());
        }
        Ok(Hands { palm, marks, anchors: anchors(), device, place, following: Vec::new(), pictures: 0 })
    }

    /// Runs `graph` on `pictures` crops laid end to end.
    fn forward(&self, graph: &Graph, planes: Vec<f32>, pictures: usize) -> Result<Vec<Vec<f32>>, String> {
        let n = graph.size[0];
        guarded(|| graph.run(Tensor::<4>::from_data(TensorData::new(planes, [pictures, 3, n, n]), &self.device))).ok_or("the engine stopped while running")?
    }

    /// The palms in the whole picture, as crops.
    fn look(&self, p: &Picture) -> Result<Vec<Roi>, String> {
        let (w, h) = (p.width as f32, p.height as f32);
        let n = self.palm.size[0];
        let whole = Roi { cx: w / 2.0, cy: h / 2.0, size: w.max(h), rot: 0.0 };
        let outs = self.forward(&self.palm, crop(p, &whole, n), 1)?;
        let (Some(boxes), Some(scores)) = (outs.first(), outs.get(1)) else { return Err("the palm graph gave no boxes".into()) };
        if boxes.len() != self.anchors.len() * 18 || scores.len() != self.anchors.len() {
            return Err("the palm graph's boxes do not match its anchors".into());
        }
        Ok(decode(boxes, scores, &self.anchors, n as f32).iter().map(|palm| roi_of_palm(palm, w, h)).filter(|r| r.sound(w, h)).collect())
    }

    /// The hand in each crop, read in one run, with the crop that follows it; nothing for a crop
    /// with no hand in it.
    fn read_hands(&self, p: &Picture, crops: &[Roi]) -> Result<Vec<Option<(Found, Roi)>>, String> {
        if crops.is_empty() {
            return Ok(Vec::new());
        }
        let n = self.marks.size[0];
        let mut planes = Vec::with_capacity(crops.len() * 3 * n * n);
        for roi in crops {
            planes.extend(crop(p, roi, n));
        }
        let outs = self.forward(&self.marks, planes, crops.len())?;
        let (Some(marks), Some(there), Some(handed)) = (outs.first(), outs.get(1), outs.get(2)) else { return Err("the hand graph gave no points".into()) };
        if marks.len() != crops.len() * 3 * POINTS || there.len() != crops.len() || handed.len() != crops.len() {
            return Err("the hand graph's points do not match its crops".into());
        }
        let mut out = Vec::with_capacity(crops.len());
        for (((roi, marks), there), handed) in crops.iter().zip(marks.chunks(3 * POINTS)).zip(there).zip(handed) {
            if marks.iter().any(|v| !v.is_finite()) || there.is_nan() || *there < THRESHOLD {
                out.push(None);
                continue;
            }
            let points = project(roi, marks, n as f32);
            let next = roi_of_points(&points);
            // high for a mirror's left hand: in a picture as the camera saw it, the right one
            let found = Found { left: *handed < 0.5, score: there.clamp(0.0, 1.0), points };
            out.push(next.sound(p.width as f32, p.height as f32).then_some((found, next)));
        }
        Ok(out)
    }

    fn infer(&mut self, p: &Picture, want: usize, cx: &RunCx) -> Result<Vec<Found>, AiError> {
        let fail = |why: String| AiError::Run { label: HAND_TRACKING.label.into(), why };
        let mut crops = std::mem::take(&mut self.following);
        self.pictures = self.pictures.wrapping_add(1);
        // new hands are looked for while fewer are followed than wanted: at once when none is,
        // every third picture otherwise
        if crops.len() < want && (crops.is_empty() || self.pictures.is_multiple_of(3)) {
            for r in self.look(p).map_err(fail)? {
                if crops.len() < want && crops.iter().all(|k| !same_hand(k, &r)) {
                    crops.push(r);
                }
            }
        }
        cx.check()?;
        crops.truncate(want);
        let mut found = Vec::new();
        for (hand, next) in self.read_hands(p, &crops).map_err(fail)?.into_iter().flatten() {
            if self.following.iter().all(|k| !same_hand(k, &next)) {
                self.following.push(next);
                found.push(hand);
            }
        }
        Ok(found)
    }
}

impl Loaded for Hands {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let picture = request.picture().ok_or_else(|| AiError::input("AI Hand Tracking needs a picture"))?;
        cx.check()?;
        let want = request.get("hands", 2.0, 1.0, MAX_HANDS as f64) as usize;
        let found = self.infer(picture, want, cx)?;
        Ok(Output::Vector(Arc::from(pack(&found))))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::processor;

    #[test]
    fn the_anchors_are_the_cell_middles_of_the_two_grids() {
        let a = anchors();
        assert_eq!(a.len(), 2016);
        assert_eq!(a[0], a[1]);
        assert!((a[0][0] - 0.5 / 24.0).abs() < 1e-6 && (a[2][0] - 1.5 / 24.0).abs() < 1e-6);
        assert!((a[1152][0] - 0.5 / 12.0).abs() < 1e-6 && (a[2015][1] - 11.5 / 12.0).abs() < 1e-6);
    }

    /// The 18 numbers of a box at the square's `(cx, cy)`, `size` wide, seen from `anchor`.
    fn raw(anchor: [f32; 2], cx: f32, cy: f32, size: f32) -> Vec<f32> {
        let mut v = vec![(cx - anchor[0]) * 192.0, (cy - anchor[1]) * 192.0, size * 192.0, size * 192.0];
        // wrist under the box's middle, the middle finger's joint above it
        for (dx, dy) in [(0.0, 0.3), (-0.2, 0.0), (0.0, -0.3), (0.1, -0.3), (0.2, -0.2), (-0.3, 0.2), (-0.35, 0.0)] {
            v.extend([(cx + dx * size - anchor[0]) * 192.0, (cy + dy * size - anchor[1]) * 192.0]);
        }
        v
    }

    #[test]
    fn overlapping_boxes_are_one_palm_and_weak_or_broken_ones_are_none() {
        let a = anchors();
        let mut boxes = vec![0.0f32; 2016 * 18];
        let mut scores = vec![-20.0f32; 2016];
        let mut put = |i: usize, cx: f32, cy: f32, score: f32| {
            boxes[i * 18..(i + 1) * 18].copy_from_slice(&raw(a[i], cx, cy, 0.2));
            scores[i] = score;
        };
        // three anchors agree on one palm, one more sees another palm, one is weak
        put(500, 0.3, 0.4, 3.0);
        put(501, 0.31, 0.4, 5.0);
        put(1300, 0.3, 0.41, 2.0);
        put(900, 0.75, 0.6, 1.0);
        put(40, 0.1, 0.1, -0.5);
        let palms = decode(&boxes, &scores, &a, 192.0);
        assert_eq!(palms.len(), 2, "{palms:?}");
        assert!((palms[0].rect[0] - 0.21).abs() < 1e-3 && palms[0].score > palms[1].score, "the strongest of the overlapping ones is kept");
        assert!((palms[1].wrist[1] - 0.66).abs() < 1e-3);
        // an upright palm in a wide picture: the crop is upright, 2.6 boxes wide, moved towards
        // the fingers, and the black bars of the squeeze are taken off
        let roi = roi_of_palm(&palms[0], 1280.0, 720.0);
        assert!(roi.rot.abs() < 1e-3 && (roi.size - 2.6 * 0.2 * 1280.0).abs() < 1.0, "{roi:?}");
        assert!((roi.cx - 0.31 * 1280.0).abs() < 1.0 && (roi.cy - (0.4 * 1280.0 - 280.0 - 0.1 * 1280.0)).abs() < 1.0, "{roi:?}");
        scores[501] = f32::NAN;
        boxes[900 * 18] = f32::INFINITY;
        let palms = decode(&boxes, &scores, &a, 192.0);
        assert_eq!(palms.len(), 1);
        assert!(decode(&[], &[], &a, 192.0).is_empty());
    }

    /// A hand's points in a crop, 0..1: the wrist low in the middle, the knuckles above it.
    fn hand_in_crop() -> Vec<f32> {
        let mut v = Vec::new();
        for i in 0..POINTS {
            let (finger, joint) = (i.saturating_sub(1) / 4, i.saturating_sub(1) % 4);
            let (x, y) = if i == 0 { (0.5, 0.8) } else { (0.3 + 0.1 * finger as f32, 0.55 - 0.08 * joint as f32) };
            v.extend([x * 224.0, y * 224.0, 0.0]);
        }
        v
    }

    #[test]
    fn a_hand_is_followed_by_a_crop_turned_and_sized_like_the_one_it_was_read_in() {
        for rot in [0.0f32, 0.7, -1.2, 2.5] {
            let roi = Roi { cx: 600.0, cy: 400.0, size: 300.0, rot };
            let points = project(&roi, &hand_in_crop(), 224.0);
            let next = roi_of_points(&points);
            assert!((next.rot - rot).abs() < 0.05, "the wrist-to-knuckles turn is kept: {} for {rot}", next.rot);
            assert!(same_hand(&roi, &next) && next.size > 100.0 && next.size < 400.0, "{next:?}");
            // read again in the next crop, the points land where they were
            let wrist = [points[0][0], points[0][1]];
            let back = roi.at(0.5, 0.8);
            assert!((wrist[0] - back[0]).abs() < 1e-3 && (wrist[1] - back[1]).abs() < 1e-3);
        }
        assert!(!same_hand(&Roi { cx: 100.0, cy: 100.0, size: 200.0, rot: 0.0 }, &Roi { cx: 400.0, cy: 100.0, size: 200.0, rot: 0.0 }));
    }

    #[test]
    fn a_crop_turns_with_its_square_and_is_black_outside_the_picture() {
        // a 40×20 picture, black but for one white pixel
        let mut rgba = vec![[0.0f32, 0.0, 0.0, 1.0]; 800];
        rgba[5 * 40 + 30] = [1.0, 0.5, 0.25, 1.0];
        let p = Picture::new(40, 20, rgba).unwrap();
        // the whole picture squeezed into a square: bars above and below stay black
        let whole = crop(&p, &Roi { cx: 20.0, cy: 10.0, size: 40.0, rot: 0.0 }, 40);
        let at = |planes: &[f32], n: usize, ch: usize, row: usize, col: usize| planes[(ch * n + row) * n + col];
        let brightest = (0..1600).max_by(|a, b| whole[*a].total_cmp(&whole[*b])).unwrap();
        assert_eq!((brightest / 40, brightest % 40), (15, 30), "ten rows of bar, then row 5 of the picture");
        assert!(at(&whole, 40, 1, 15, 30) > 0.1 && at(&whole, 40, 0, 2, 30) == 0.0);
        // a quarter turn: the pixel moves with it, to the place the turned square gives it
        let turned = crop(&p, &Roi { cx: 20.0, cy: 10.0, size: 40.0, rot: std::f32::consts::FRAC_PI_2 }, 40);
        let brightest = (0..1600).max_by(|a, b| turned[*a].total_cmp(&turned[*b])).unwrap();
        assert!((9..=10).contains(&(brightest / 40)) && (14..=15).contains(&(brightest % 40)), "row {} column {}", brightest / 40, brightest % 40);
        assert!(crop(&p, &Roi { cx: 5000.0, cy: 5000.0, size: 10.0, rot: 0.0 }, 8).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn hands_pack_and_unpack_and_odd_numbers_are_no_hands() {
        let hand = Found { left: true, score: 0.9, points: [[1.0, 2.0, 3.0]; POINTS] };
        let other = Found { left: false, score: 0.6, points: [[4.0, 5.0, 6.0]; POINTS] };
        assert_eq!(unpack(&pack(&[hand.clone(), other.clone()])), vec![hand.clone(), other]);
        assert!(unpack(&[]).is_empty() && unpack(&[3.0, 1.0]).is_empty());
        let mut broken = pack(&[hand]);
        broken[10] = f32::NAN;
        assert!(unpack(&broken).is_empty());
        assert!(unpack(&[1.0; 1 + 9 * PACKED]).len() <= MAX_HANDS);
    }

    #[test]
    fn a_bundle_that_is_not_the_model_is_refused() {
        let dev = processor();
        assert!(Hands::read(b"not a bundle", dev.clone(), "processor").is_err());
        let zip = crate::tflite::tests::zip_of(&[("hand_detector.tflite", b"junk"), ("hand_landmarks_detector.tflite", b"junk")]);
        assert!(Hands::read(&zip, dev, "processor").is_err());
    }

    /// The published bundle, when `WEAVECRAFT_HANDS_BUNDLE` names it (weights are never in the
    /// repository, so without it these checks have nothing to run on).
    fn bundle() -> Option<Vec<u8>> {
        std::fs::read(std::env::var_os("WEAVECRAFT_HANDS_BUNDLE")?).ok()
    }

    #[test]
    fn the_published_graphs_give_the_reference_numbers_on_a_fixed_pattern() {
        let Some(bundle) = bundle() else {
            eprintln!("skipped: set WEAVECRAFT_HANDS_BUNDLE to the hand model bundle");
            return;
        };
        let hands = Hands::read(&bundle, processor(), "processor").unwrap();
        // the same pattern a separate reference run was given: ((3·row + 5·column + 7·channel) mod 11) / 10
        let pattern = |n: usize| -> Vec<f32> { (0..3 * n * n).map(|k| (((k / n % n) * 3 + (k % n) * 5 + (k / (n * n)) * 7) % 11) as f32 / 10.0).collect() };
        let palm = hands.forward(&hands.palm, pattern(192), 1).unwrap();
        let best = (0..2016).max_by(|a, b| palm[1][*a].total_cmp(&palm[1][*b])).unwrap();
        assert_eq!(best, 0);
        assert!((palm[1][0] + 5.0109).abs() < 0.02, "{}", palm[1][0]);
        let lowest = palm[1].iter().copied().fold(f32::MAX, f32::min);
        assert!((lowest + 19.8974).abs() < 0.05, "{lowest}");
        for (got, want) in palm[0][..4].iter().zip([0.889, 1.539, 17.005, 17.004]) {
            assert!((got - want).abs() < 0.02, "{got} for {want}");
        }
        let marks = hands.forward(&hands.marks, pattern(224), 1).unwrap();
        assert!((marks[1][0] - 0.00142).abs() < 0.001 && (marks[2][0] - 0.76401).abs() < 0.005, "{} {}", marks[1][0], marks[2][0]);
        for (got, want) in marks[0][..6].iter().zip([122.797, 165.62, 0.0, 123.265, 147.457, 2.327]) {
            assert!((got - want).abs() < 0.1, "{got} for {want}");
        }
        // two crops in one run give each crop the numbers it gets alone
        let two = hands.forward(&hands.marks, [pattern(224), vec![0.5; 3 * 224 * 224]].concat(), 2).unwrap();
        assert_eq!((two[0].len(), two[1].len()), (126, 2));
        assert!((two[0][0] - marks[0][0]).abs() < 0.05 && (two[1][0] - marks[1][0]).abs() < 0.001, "{} {}", two[0][0], two[1][0]);
        // how long a run takes here, for docs/performance.md (printed, not judged)
        let (device, place) = pick();
        let card = Hands::read(&bundle, device, place).unwrap();
        for (on, model) in [("processor", &hands), (place, &card)] {
            for (name, graph, n, crops) in
                [("palm graph", &model.palm, 192, 1), ("hand graph, one hand", &model.marks, 224, 1), ("hand graph, two hands", &model.marks, 224, 2)]
            {
                let planes: Vec<f32> = (0..crops).flat_map(|_| pattern(n)).collect();
                model.forward(graph, planes.clone(), crops).unwrap();
                let started = std::time::Instant::now();
                for _ in 0..10 {
                    model.forward(graph, planes.clone(), crops).unwrap();
                }
                eprintln!("AI Hand Tracking, {name} on the {on}: {:.1} ms a run", started.elapsed().as_secs_f64() * 100.0);
            }
        }
    }

    #[test]
    fn a_photograph_of_two_hands_gives_two_hands_where_they_are() {
        let (Some(bundle), Some(path)) = (bundle(), std::env::var_os("WEAVECRAFT_HANDS_PHOTO")) else {
            eprintln!("skipped: set WEAVECRAFT_HANDS_BUNDLE and WEAVECRAFT_HANDS_PHOTO (960×640 raw RGB bytes of the test photograph)");
            return;
        };
        // the photograph (a right hand seen from both sides) is not in the repository
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes.len(), 960 * 640 * 3);
        let rgba = bytes.chunks(3).map(|c| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, 1.0]).collect();
        let p = Picture::new(960, 640, rgba).unwrap();
        let mut hands = Hands::read(&bundle, processor(), "processor").unwrap();
        // found by the palm graph in the first picture, then followed from their own points
        for round in 0..4 {
            let mut found = hands.infer(&p, 2, &RunCx::detached()).unwrap();
            assert_eq!(found.len(), 2, "round {round}");
            found.sort_by(|a, b| a.points[0][0].total_cmp(&b.points[0][0]));
            // where a separate reference run of the same file put the wrist and two fingertips
            for (hand, wrist, index, little) in
                [(&found[0], [209.3, 517.3], [307.2, 81.8], [94.6, 148.6]), (&found[1], [743.0, 539.5], [670.9, 83.1], [877.6, 165.1])]
            {
                assert!(!hand.left && hand.score > 0.9, "round {round}: a right hand, surely a hand: {} {}", hand.left, hand.score);
                for (i, want) in [(0, wrist), (8, index), (20, little)] {
                    let far = (hand.points[i][0] - want[0]).hypot(hand.points[i][1] - want[1]);
                    assert!(far < 12.0, "round {round}, point {i}: {:?} for {want:?}", hand.points[i]);
                }
            }
        }
    }

    #[test]
    fn a_picture_with_no_hand_gives_no_hands_and_runs_again() {
        let Some(bundle) = bundle() else {
            eprintln!("skipped: set WEAVECRAFT_HANDS_BUNDLE to the hand model bundle");
            return;
        };
        let mut hands = Hands::read(&bundle, processor(), "processor").unwrap();
        let p = Picture::new(64, 48, vec![[0.2, 0.3, 0.4, 1.0]; 64 * 48]).unwrap();
        for _ in 0..2 {
            let out = hands.run(&Request::new().with(weavecraft_ai::Input::Picture(Arc::new(p.clone()))).unwrap(), &RunCx::detached()).unwrap();
            let Output::Vector(v) = out else { panic!("not numbers") };
            assert!(unpack(&v).is_empty());
        }
    }
}
