//! AI Face Tracking: the faces in a camera picture, each as 478 points of its surface with a
//! score, on the face card (`weavecraft_ai::card::FACE_TRACKING`).
//!
//! The publisher's bundle holds the graphs, read and run as they are ([`crate::tflite`]). The
//! first finds faces in the whole picture, squeezed into 128×128 with its shape kept (the rest
//! black) and given in −1..1: 896 boxes on a fixed grid of anchors, each with a score and six
//! points (the eyes, the nose tip, the mouth and the ears). The second takes a 256×256 crop
//! around one face, turned so the eyes are level, and gives the 478 points (x and y in crop
//! pixels, depth in the same unit) and how sure it is that a face is there. The bundle's third
//! graph (expressions) is not used.
//!
//! As with the hands ([`crate::hands`]), the detector does not run on every frame: a face that
//! was found is followed by cropping the next picture around its own points, and the detector
//! looks for new faces only while fewer are followed than asked for. The numbers that tie the
//! graphs together (the anchor grid, the box scale, the crop's size and turn) are the ones
//! published with the model (V. Bazarevsky et al., *BlazeFace*, 2019; Y. Kartynnik et al.,
//! *Real-time Facial Surface Geometry from Monocular Video on Mobile GPUs*, 2019).

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::FACE_TRACKING;
use weavecraft_ai::{AiError, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::hands::{Roi, crop};
use crate::tflite::{Graph, stored_entry};

/// Points per face.
pub const POINTS: usize = 478;
/// The most faces followed at once.
pub const MAX_FACES: usize = 4;
/// Numbers per face in the output: the score, then x, y and depth of each point.
const PACKED: usize = 1 + 3 * POINTS;
/// A face counts from this score.
const THRESHOLD: f32 = 0.5;
/// The largest bundle read (the published one is under 4 MB).
const MAX_BUNDLE: u64 = 64 << 20;
/// The outer corners of the eyes in the face's points: the one on the picture's left (the
/// person's right eye), then the other. The crop that follows a face is turned so they are level.
const EYE_CORNERS: [usize; 2] = [33, 263];
/// How much wider than the face (its box, or its points) a crop is.
const CROP_SCALE: f32 = 1.5;

/// One face as the model found it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// How sure the model is that this is a face, 0 to 1.
    pub score: f32,
    /// The 478 points in picture pixels: x, y, and depth (towards the camera is negative) in
    /// the same unit.
    pub points: Vec<[f32; 3]>,
}

/// The faces as the flat numbers a job returns.
pub fn pack(faces: &[Found]) -> Vec<f32> {
    let mut out = Vec::with_capacity(1 + faces.len() * PACKED);
    out.push(faces.len() as f32);
    for f in faces {
        out.push(f.score);
        out.extend(f.points.iter().take(POINTS).flatten());
        out.extend(std::iter::repeat_n(f32::NAN, 3 * POINTS.saturating_sub(f.points.len())));
    }
    out
}

/// Reads [`pack`]'s numbers back; a face with a number that is not finite is left out.
pub fn unpack(numbers: &[f32]) -> Vec<Found> {
    let mut out = Vec::new();
    for chunk in numbers.get(1..).unwrap_or_default().as_chunks::<PACKED>().0.iter().take(MAX_FACES) {
        if chunk.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let points = chunk.get(1..).unwrap_or_default().as_chunks::<3>().0.to_vec();
        out.push(Found { score: chunk.first().copied().unwrap_or(0.0).clamp(0.0, 1.0), points });
    }
    out
}

/// The detector's anchors: the middles of its grid cells, 0..1, two per cell of the 16×16 grid
/// then six per cell of the 8×8 grid.
pub fn anchors() -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(896);
    for (cells, per) in [(16usize, 2usize), (8, 6)] {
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

/// A face the detector found, in the squeezed square (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    /// Left, top, right, bottom.
    pub rect: [f32; 4],
    /// The eye on the picture's left (the person's right eye), then the other.
    pub eyes: [[f32; 2]; 2],
    pub score: f32,
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> f32 {
    let ix = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let iy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - ix * iy;
    if union > 0.0 { ix * iy / union } else { 0.0 }
}

/// The faces in the detector's output: `boxes` holds 16 numbers per anchor (the box's middle and
/// size, then six points, in input pixels from the anchor) and `scores` one. The strongest
/// first, a box that overlaps a stronger one left out.
pub fn decode(boxes: &[f32], scores: &[f32], anchors: &[[f32; 2]], side: f32) -> Vec<Detection> {
    let mut found: Vec<Detection> = Vec::new();
    for ((raw, score), a) in boxes.as_chunks::<16>().0.iter().zip(scores).zip(anchors) {
        let score = 1.0 / (1.0 + (-score.clamp(-100.0, 100.0)).exp());
        if score.is_nan() || score < THRESHOLD || raw.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let at = |k: usize| [raw[k] / side + a[0], raw[k + 1] / side + a[1]];
        let ([cx, cy], w, h) = (at(0), raw[2] / side, raw[3] / side);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        found.push(Detection { rect: [cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0], eyes: [at(4), at(6)], score });
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for d in found {
        if kept.len() < 2 * MAX_FACES && kept.iter().all(|k| overlap(k.rect, d.rect) < 0.3) {
            kept.push(d);
        }
    }
    kept
}

/// The turn that brings the direction from `from` to `to` level (pointing right).
fn level(from: [f32; 2], to: [f32; 2]) -> f32 {
    let rot = -(-(to[1] - from[1])).atan2(to[0] - from[0]);
    rot - std::f32::consts::TAU * ((rot + std::f32::consts::PI) / std::f32::consts::TAU).floor()
}

/// The crop for a face found in a picture `w` by `h`: around its box, turned so the eyes are
/// level, 1.5 times the box's longer side.
pub fn roi_of_detection(d: &Detection, w: f32, h: f32) -> Roi {
    let side = w.max(h);
    let place = |q: [f32; 2]| [q[0] * side - (side - w) / 2.0, q[1] * side - (side - h) / 2.0];
    let rot = level(place(d.eyes[0]), place(d.eyes[1]));
    let [cx, cy] = place([(d.rect[0] + d.rect[2]) / 2.0, (d.rect[1] + d.rect[3]) / 2.0]);
    let long = (d.rect[2] - d.rect[0]).max(d.rect[3] - d.rect[1]) * side;
    Roi { cx, cy, size: CROP_SCALE * long, rot }
}

/// The crop that follows a face into the next picture: around all its points, turned so the
/// outer eye corners are level, 1.5 times their box. Nothing for too few points.
pub fn roi_of_points(points: &[[f32; 3]]) -> Option<Roi> {
    let p = |i: usize| points.get(i).map(|q| [q[0], q[1]]);
    let rot = level(p(EYE_CORNERS[0])?, p(EYE_CORNERS[1])?);
    let (s, c) = rot.sin_cos();
    // the box of the points in the turned frame
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for q in points {
        let r = [q[0] * c + q[1] * s, -q[0] * s + q[1] * c];
        lo = [lo[0].min(r[0]), lo[1].min(r[1])];
        hi = [hi[0].max(r[0]), hi[1].max(r[1])];
    }
    let (u, v) = ((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0);
    let long = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    Some(Roi { cx: u * c - v * s, cy: u * s + v * c, size: CROP_SCALE * long, rot })
}

/// The landmark graph's numbers (x, y, depth in crop pixels) as points of the picture.
pub fn project(roi: &Roi, marks: &[f32], side: f32) -> Vec<[f32; 3]> {
    marks
        .as_chunks::<3>()
        .0
        .iter()
        .take(POINTS)
        .map(|m| {
            let [x, y] = roi.at(m[0] / side, m[1] / side);
            [x, y, m[2] / side * roi.size]
        })
        .collect()
}

/// Whether two crops are around the same face.
fn same_face(a: &Roi, b: &Roi) -> bool {
    (a.cx - b.cx).hypot(a.cy - b.cy) < 0.3 * a.size.max(b.size)
}

/// The engine's runner for the face card.
pub struct FacesRunner;

impl Runner for FacesRunner {
    fn card(&self) -> &'static ModelCard {
        &FACE_TRACKING
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let fail = |why: String| AiError::Load { label: FACE_TRACKING.label.to_string(), why };
        let path = files.first().ok_or_else(|| fail("no model file".into()))?;
        let size = std::fs::metadata(path).map_err(|e| fail(e.to_string()))?.len();
        if size > MAX_BUNDLE {
            return Err(fail("the model file is larger than this model can be".into()));
        }
        let bundle = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
        let (device, place) = pick();
        let faces = guarded(|| Faces::read(&bundle, device, place)).ok_or_else(|| fail("the graphics layer stopped".into()))?.map_err(fail)?;
        log::info!("AI Face Tracking loaded on the {place}");
        Ok(Box::new(faces))
    }
}

struct Faces {
    detector: Graph,
    marks: Graph,
    anchors: Vec<[f32; 2]>,
    device: Device,
    place: &'static str,
    /// The crops of the faces followed from the last picture.
    following: Vec<Roi>,
    pictures: u64,
}

impl Faces {
    fn read(bundle: &[u8], device: Device, place: &'static str) -> Result<Faces, String> {
        let detector = Graph::read(stored_entry(bundle, "face_detector.tflite")?, &device)?;
        let marks = Graph::read(stored_entry(bundle, "face_landmarks_detector.tflite")?, &device)?;
        if detector.size[0] != detector.size[1] || marks.size[0] != marks.size[1] {
            return Err("the model's graphs do not take square pictures".into());
        }
        Ok(Faces { detector, marks, anchors: anchors(), device, place, following: Vec::new(), pictures: 0 })
    }

    /// Runs `graph` on `pictures` crops laid end to end.
    fn forward(&self, graph: &Graph, planes: Vec<f32>, pictures: usize) -> Result<Vec<Vec<f32>>, String> {
        let n = graph.size[0];
        guarded(|| graph.run(Tensor::<4>::from_data(TensorData::new(planes, [pictures, 3, n, n]), &self.device))).ok_or("the engine stopped while running")?
    }

    /// The faces in the whole picture, as crops.
    fn look(&self, p: &Picture) -> Result<Vec<Roi>, String> {
        let (w, h) = (p.width as f32, p.height as f32);
        let n = self.detector.size[0];
        let whole = Roi { cx: w / 2.0, cy: h / 2.0, size: w.max(h), rot: 0.0 };
        // the detector takes −1..1
        let planes = crop(p, &whole, n).into_iter().map(|v| v * 2.0 - 1.0).collect();
        let outs = self.forward(&self.detector, planes, 1)?;
        let (Some(boxes), Some(scores)) = (outs.first(), outs.get(1)) else { return Err("the face detector gave no boxes".into()) };
        if boxes.len() != self.anchors.len() * 16 || scores.len() != self.anchors.len() {
            return Err("the face detector's boxes do not match its anchors".into());
        }
        Ok(decode(boxes, scores, &self.anchors, n as f32).iter().map(|d| roi_of_detection(d, w, h)).filter(|r| r.sound(w, h)).collect())
    }

    /// The face in each crop, read in one run, with the crop that follows it; nothing for a crop
    /// with no face in it.
    fn read_faces(&self, p: &Picture, crops: &[Roi]) -> Result<Vec<Option<(Found, Roi)>>, String> {
        if crops.is_empty() {
            return Ok(Vec::new());
        }
        let n = self.marks.size[0];
        let mut planes = Vec::with_capacity(crops.len() * 3 * n * n);
        for roi in crops {
            planes.extend(crop(p, roi, n));
        }
        let outs = self.forward(&self.marks, planes, crops.len())?;
        let (Some(marks), Some(there)) = (outs.first(), outs.get(1)) else { return Err("the face graph gave no points".into()) };
        if marks.len() != crops.len() * 3 * POINTS || there.len() != crops.len() {
            return Err("the face graph's points do not match its crops".into());
        }
        let mut out = Vec::with_capacity(crops.len());
        for ((roi, marks), there) in crops.iter().zip(marks.chunks(3 * POINTS)).zip(there) {
            // the face score is given before the logistic
            let score = 1.0 / (1.0 + (-there.clamp(-100.0, 100.0)).exp());
            if marks.iter().any(|v| !v.is_finite()) || score.is_nan() || score < THRESHOLD {
                out.push(None);
                continue;
            }
            let points = project(roi, marks, n as f32);
            let next = roi_of_points(&points).filter(|r| r.sound(p.width as f32, p.height as f32));
            out.push(next.map(|next| (Found { score: score.clamp(0.0, 1.0), points }, next)));
        }
        Ok(out)
    }

    fn infer(&mut self, p: &Picture, want: usize, cx: &RunCx) -> Result<Vec<Found>, AiError> {
        let fail = |why: String| AiError::Run { label: FACE_TRACKING.label.into(), why };
        let mut crops = std::mem::take(&mut self.following);
        self.pictures = self.pictures.wrapping_add(1);
        // new faces are looked for while fewer are followed than wanted: at once when none is,
        // every third picture otherwise
        if crops.len() < want && (crops.is_empty() || self.pictures.is_multiple_of(3)) {
            for r in self.look(p).map_err(fail)? {
                if crops.len() < want && crops.iter().all(|k| !same_face(k, &r)) {
                    crops.push(r);
                }
            }
        }
        cx.check()?;
        crops.truncate(want);
        let mut found = Vec::new();
        for (face, next) in self.read_faces(p, &crops).map_err(fail)?.into_iter().flatten() {
            if self.following.iter().all(|k| !same_face(k, &next)) {
                self.following.push(next);
                found.push(face);
            }
        }
        Ok(found)
    }
}

impl Loaded for Faces {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let picture = request.picture().ok_or_else(|| AiError::input("AI Face Tracking needs a picture"))?;
        cx.check()?;
        let want = request.get("faces", 1.0, 1.0, MAX_FACES as f64) as usize;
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
        assert_eq!(a.len(), 896);
        assert_eq!(a[0], a[1]);
        assert!((a[2][0] - 1.5 / 16.0).abs() < 1e-6);
        assert!((a[512][0] - 0.5 / 8.0).abs() < 1e-6 && (a[895][1] - 7.5 / 8.0).abs() < 1e-6);
    }

    /// The 16 numbers of a box at the square's `(cx, cy)`, `size` wide, seen from `anchor`, with
    /// the eyes `tilt` apart in height.
    fn raw(anchor: [f32; 2], cx: f32, cy: f32, size: f32, tilt: f32) -> Vec<f32> {
        let mut v = vec![(cx - anchor[0]) * 128.0, (cy - anchor[1]) * 128.0, size * 128.0, size * 128.0];
        for (dx, dy) in [(-0.2, -0.1 - tilt), (0.2, -0.1 + tilt), (0.0, 0.05), (0.0, 0.2), (-0.45, 0.0), (0.45, 0.0)] {
            v.extend([(cx + dx * size - anchor[0]) * 128.0, (cy + dy * size - anchor[1]) * 128.0]);
        }
        v
    }

    #[test]
    fn overlapping_boxes_are_one_face_and_the_crop_is_level_with_the_eyes() {
        let a = anchors();
        let mut boxes = vec![0.0f32; 896 * 16];
        let mut scores = vec![-20.0f32; 896];
        let mut put = |i: usize, cx: f32, cy: f32, tilt: f32, score: f32| {
            boxes[i * 16..(i + 1) * 16].copy_from_slice(&raw(a[i], cx, cy, 0.25, tilt));
            scores[i] = score;
        };
        // two anchors agree on one face, one more sees a turned face, one is weak
        put(300, 0.3, 0.4, 0.0, 3.0);
        put(301, 0.31, 0.4, 0.0, 5.0);
        put(800, 0.75, 0.6, 0.1, 1.0);
        put(20, 0.1, 0.1, 0.0, -0.5);
        let faces = decode(&boxes, &scores, &a, 128.0);
        assert_eq!(faces.len(), 2, "{faces:?}");
        assert!(faces[0].score > faces[1].score, "the strongest first");
        // a level face in a wide picture: the crop is level, wider than the box, around it
        let roi = roi_of_detection(&faces[0], 1280.0, 720.0);
        let boxed = 0.25 * 1280.0;
        assert!(roi.rot.abs() < 1e-3 && roi.size > boxed, "{roi:?}");
        assert!((roi.cx - 0.31 * 1280.0).abs() < 1.0 && (roi.cy - (0.4 * 1280.0 - 280.0)).abs() < 1.0, "{roi:?}");
        // the eye on the right is lower: the crop turns with it, clockwise as the picture shows
        let turned = roi_of_detection(&faces[1], 1280.0, 720.0);
        assert!(turned.rot > 0.1, "{turned:?}");
        scores[301] = f32::NAN;
        scores[300] = f32::NAN;
        boxes[800 * 16] = f32::INFINITY;
        assert!(decode(&boxes, &scores, &a, 128.0).is_empty());
        assert!(decode(&[], &[], &a, 128.0).is_empty());
    }

    /// A face's points in a crop, 0..256: an oval with the eye corners at 33 and 263.
    fn face_in_crop() -> Vec<f32> {
        let mut v = Vec::new();
        for i in 0..POINTS {
            let t = i as f32 / POINTS as f32 * std::f32::consts::TAU;
            let (mut x, mut y) = (0.5 + 0.3 * t.cos(), 0.5 + 0.38 * t.sin());
            if i == EYE_CORNERS[0] {
                (x, y) = (0.35, 0.42);
            }
            if i == EYE_CORNERS[1] {
                (x, y) = (0.65, 0.42);
            }
            v.extend([x * 256.0, y * 256.0, 0.0]);
        }
        v
    }

    #[test]
    fn a_face_is_followed_by_a_crop_turned_and_sized_like_the_one_it_was_read_in() {
        for rot in [0.0f32, 0.5, -1.0, 2.8] {
            let roi = Roi { cx: 600.0, cy: 400.0, size: 300.0, rot };
            let points = project(&roi, &face_in_crop(), 256.0);
            let next = roi_of_points(&points).unwrap();
            let turn = (next.rot - rot + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            assert!(turn.abs() < 0.05, "the eye-line turn is kept: {} for {rot}", next.rot);
            assert!(same_face(&roi, &next) && next.size > 200.0 && next.size < 400.0, "{next:?}");
        }
        assert!(roi_of_points(&[[1.0, 2.0, 3.0]]).is_none(), "too few points give no crop");
        assert!(!same_face(&Roi { cx: 100.0, cy: 100.0, size: 200.0, rot: 0.0 }, &Roi { cx: 400.0, cy: 100.0, size: 200.0, rot: 0.0 }));
    }

    #[test]
    fn faces_pack_and_unpack_and_odd_numbers_are_no_faces() {
        let face = Found { score: 0.9, points: vec![[1.0, 2.0, 3.0]; POINTS] };
        let other = Found { score: 0.6, points: vec![[4.0, 5.0, 6.0]; POINTS] };
        assert_eq!(unpack(&pack(&[face.clone(), other.clone()])), vec![face.clone(), other]);
        assert!(unpack(&[]).is_empty() && unpack(&[3.0, 1.0]).is_empty());
        let mut broken = pack(&[face]);
        broken[10] = f32::NAN;
        assert!(unpack(&broken).is_empty());
        assert!(unpack(&pack(&[Found { score: 0.9, points: vec![[1.0; 3]; 3] }])).is_empty(), "a face short of points is no face");
        assert!(unpack(&[1.0; 1 + 9 * PACKED]).len() <= MAX_FACES);
    }

    #[test]
    fn a_bundle_that_is_not_the_model_is_refused() {
        let dev = processor();
        assert!(Faces::read(b"not a bundle", dev.clone(), "processor").is_err());
        let zip = crate::tflite::tests::zip_of(&[("face_detector.tflite", b"junk"), ("face_landmarks_detector.tflite", b"junk")]);
        assert!(Faces::read(&zip, dev, "processor").is_err());
    }

    /// The published bundle, when `WEAVECRAFT_FACES_BUNDLE` names it (weights are never in the
    /// repository, so without it these checks have nothing to run on).
    fn bundle() -> Option<Vec<u8>> {
        std::fs::read(std::env::var_os("WEAVECRAFT_FACES_BUNDLE")?).ok()
    }

    #[test]
    fn the_published_graphs_give_the_reference_numbers_on_a_fixed_pattern() {
        let Some(bundle) = bundle() else {
            eprintln!("skipped: set WEAVECRAFT_FACES_BUNDLE to the face model bundle");
            return;
        };
        let faces = Faces::read(&bundle, processor(), "processor").unwrap();
        // the same pattern a separate reference run was given: ((3·row + 5·column + 7·channel) mod 11) / 10
        let pattern = |n: usize| -> Vec<f32> { (0..3 * n * n).map(|k| (((k / n % n) * 3 + (k % n) * 5 + (k / (n * n)) * 7) % 11) as f32 / 10.0).collect() };
        let det = faces.forward(&faces.detector, pattern(128), 1).unwrap();
        assert_eq!((det[0].len(), det[1].len()), (896 * 16, 896));
        let best = (0..896).max_by(|a, b| det[1][*a].total_cmp(&det[1][*b])).unwrap();
        assert_eq!(best, 813);
        assert!((det[1][0] + 4.3818).abs() < 0.02 && (det[1][813] + 1.4850).abs() < 0.02, "{} {}", det[1][0], det[1][813]);
        for (got, want) in det[0][..4].iter().zip([0.4563, 0.0326, 25.7535, 25.7532]) {
            assert!((got - want).abs() < 0.02, "{got} for {want}");
        }
        let marks = faces.forward(&faces.marks, pattern(256), 1).unwrap();
        assert_eq!(marks[0].len(), 3 * POINTS);
        assert!((marks[1][0] + 27.1055).abs() < 0.1, "{}", marks[1][0]);
        for (got, want) in marks[0][..6].iter().zip([116.699, 172.274, -14.130, 125.752, 153.575, -31.914]) {
            assert!((got - want).abs() < 0.1, "{got} for {want}");
        }
        // two crops in one run give each crop the numbers it gets alone
        let two = faces.forward(&faces.marks, [pattern(256), vec![0.5; 3 * 256 * 256]].concat(), 2).unwrap();
        assert_eq!((two[0].len(), two[1].len()), (6 * POINTS, 2));
        assert!((two[0][0] - marks[0][0]).abs() < 0.05 && (two[1][0] - marks[1][0]).abs() < 0.01, "{} {}", two[0][0], two[1][0]);
        // how long a run takes here, for docs/performance.md (printed, not judged)
        let (device, place) = pick();
        let card = Faces::read(&bundle, device, place).unwrap();
        for (on, model) in [("processor", &faces), (place, &card)] {
            for (name, graph, n) in [("face detector", &model.detector, 128), ("face graph, one face", &model.marks, 256)] {
                model.forward(graph, pattern(n), 1).unwrap();
                let started = std::time::Instant::now();
                for _ in 0..10 {
                    model.forward(graph, pattern(n), 1).unwrap();
                }
                eprintln!("AI Face Tracking, {name} on the {on}: {:.1} ms a run", started.elapsed().as_secs_f64() * 100.0);
            }
        }
    }

    #[test]
    fn a_portrait_gives_one_face_with_its_features_where_they_are() {
        let (Some(bundle), Some(path)) = (bundle(), std::env::var_os("WEAVECRAFT_FACES_PHOTO")) else {
            eprintln!("skipped: set WEAVECRAFT_FACES_BUNDLE and WEAVECRAFT_FACES_PHOTO (960×1200 raw RGB bytes of the test portrait)");
            return;
        };
        // the portrait (a public-domain NASA photograph, S69-31741) is not in the repository
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes.len(), 960 * 1200 * 3);
        let rgba = bytes.chunks(3).map(|c| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, 1.0]).collect();
        let p = Picture::new(960, 1200, rgba).unwrap();
        let mut faces = Faces::read(&bundle, processor(), "processor").unwrap();
        // found by the detector in the first picture, then followed from its own points
        for round in 0..3 {
            let found = faces.infer(&p, 2, &RunCx::detached()).unwrap();
            assert_eq!(found.len(), 1, "round {round}");
            assert!(found[0].score > 0.9, "round {round}: {}", found[0].score);
            // where a separate reference run of the same file put the nose tip, chin, outer eye
            // corners and mouth corners
            for (i, want) in
                [(1, [585.3, 353.6]), (152, [597.3, 430.4]), (33, [537.1, 319.6]), (263, [628.7, 304.6]), (61, [560.7, 387.3]), (291, [620.8, 380.1])]
            {
                let got = found[0].points[i];
                assert!((got[0] - want[0]).hypot(got[1] - want[1]) < 6.0, "round {round}, point {i}: {got:?} for {want:?}");
            }
            assert!(found[0].points[1][2] < found[0].points[152][2], "the nose tip is nearer the camera than the chin");
        }
    }

    #[test]
    fn a_picture_with_no_face_gives_no_faces_and_runs_again() {
        let Some(bundle) = bundle() else {
            eprintln!("skipped: set WEAVECRAFT_FACES_BUNDLE to the face model bundle");
            return;
        };
        let mut faces = Faces::read(&bundle, processor(), "processor").unwrap();
        let p = Picture::new(64, 48, vec![[0.2, 0.3, 0.4, 1.0]; 64 * 48]).unwrap();
        for _ in 0..2 {
            let out = faces.run(&Request::new().with(weavecraft_ai::Input::Picture(Arc::new(p.clone()))).unwrap(), &RunCx::detached()).unwrap();
            let Output::Vector(v) = out else { panic!("not numbers") };
            assert!(unpack(&v).is_empty());
        }
    }
}
