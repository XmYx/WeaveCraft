//! Planar and mesh-warp tracking nodes, and a corner pin that puts an image onto a tracked plane.
//!
//! `track.plane` follows a four-corner region by a homography (inverse compositional, robust).
//! Layers are made by wiring: a plane's `front` input takes the corners of a plane in front of
//! it, whose pixels it then ignores. `track.mesh` follows a deforming surface with a vertex mesh.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::geom::{apply_h, homography_dlt};
use weavecraft_vision::mesh::{MeshParams, MeshTracker};
use weavecraft_vision::planar::{PlanarParams, PlanarTracker, in_quad};

use crate::ai::{Job, fingerprint, picture_srgb};
use crate::track_head::{face_box, read_faces};
use crate::vis::{Fresh, deadline, pixels, tracks, work_gray};
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};
use weavecraft_ai::card::FACE_TRACKING;
use weavecraft_ai::{Input, Request};
use weavecraft_vision::camera::Intrinsics;
use weavecraft_vision::geom::pnp_planar;

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.plane",
            "Plane Tracker",
            place(),
            "Follows a flat region through perspective motion; regions in front (wired to Front) are ignored, so planes can be layered.",
            plane,
        )
        .i("in", K::Texture)
        .i("front", K::Track)
        .o("corners", K::Track)
        .o("error", K::Control)
        .o("x", K::Control)
        .o("y", K::Control)
        .o("angle", K::Control)
        .o("scale", K::Control)
        .p("x0", "Corner 1 X", 0.3, 0.0, 1.0)
        .p("y0", "Corner 1 Y", 0.3, 0.0, 1.0)
        .p("x1", "Corner 2 X", 0.7, 0.0, 1.0)
        .p("y1", "Corner 2 Y", 0.3, 0.0, 1.0)
        .p("x2", "Corner 3 X", 0.7, 0.0, 1.0)
        .p("y2", "Corner 3 Y", 0.7, 0.0, 1.0)
        .p("x3", "Corner 4 X", 0.3, 0.0, 1.0)
        .p("y3", "Corner 4 Y", 0.7, 0.0, 1.0)
        .p("levels", "Pyramid levels", 4.0, 1.0, 6.0)
        .p("budget", "Frame budget (ms)", 8.0, 0.0, 100.0)
        .p("work", "Working width (px)", 640.0, 64.0, 4096.0),
    );
    v.push(
        NodeDef::new(
            "track.face",
            "Face Tracker",
            place(),
            "Follows a face in a box you draw, or one found by AI Face Tracking, live or on footage, and turns its position, size and turn into control values; it finds the face again after losing it.",
            face,
        )
            .i("in", K::Texture)
            .o("corners", K::Track)
            .o("found", K::Control)
            .o("x", K::Control)
            .o("y", K::Control)
            .o("size", K::Control)
            .o("roll", K::Control)
            .o("yaw", K::Control)
            .o("pitch", K::Control)
            .p("x0", "Box left", 0.35, 0.0, 1.0)
            .p("y0", "Box top", 0.25, 0.0, 1.0)
            .p("x1", "Box right", 0.65, 0.0, 1.0)
            .p("y1", "Box bottom", 0.75, 0.0, 1.0)
            .p("fov", "Field of view (°)", 60.0, 5.0, 150.0)
            .p("budget", "Frame budget (ms)", 8.0, 0.0, 100.0)
            .p("work", "Working width (px)", 480.0, 64.0, 4096.0)
            .c("ai", "Find faces (AI)", 0, &["Off", "On"]),
    );
    v.push(
        NodeDef::new("track.mesh", "Mesh Warp Tracker", place(), "Follows a bending or stretching surface (cloth, skin, paper) with a mesh of vertices.", mesh)
            .i("in", K::Texture)
            .o("mesh", K::Track)
            .o("error", K::Control)
            .p("x0", "Left", 0.3, 0.0, 1.0)
            .p("y0", "Top", 0.3, 0.0, 1.0)
            .p("x1", "Right", 0.7, 0.0, 1.0)
            .p("y1", "Bottom", 0.7, 0.0, 1.0)
            .p("cells", "Cells", 6.0, 1.0, 16.0)
            .p("stiffness", "Stiffness", 0.02, 0.0, 1.0)
            .p("budget", "Frame budget (ms)", 8.0, 0.0, 100.0)
            .p("work", "Working width (px)", 640.0, 64.0, 4096.0),
    );
    v.push(
        NodeDef::new("track.pin", "Corner Pin", place(), "Puts an image onto four tracked corners (a plane track) over the frame.", pin)
            .i("in", K::Texture)
            .i("insert", K::Texture)
            .i("corners", K::Track)
            .o("out", K::Texture)
            .p("opacity", "Opacity", 1.0, 0.0, 1.0),
    );
}

/// The four corners from parameters `at..at + 8`, in pixels of a `w × h` frame.
fn quad(p: &[f64], at: usize, w: usize, h: usize) -> [(f64, f64); 4] {
    let c = |k: usize| (pv(p, at + 2 * k) * w as f64 - 0.5, pv(p, at + 2 * k + 1) * h as f64 - 0.5);
    [c(0), c(1), c(2), c(3)]
}

struct Plane {
    held: Fresh,
    tracker: Option<PlanarTracker>,
    key: Vec<f64>,
    size: (usize, usize),
    /// Frames in a row the fit has failed.
    lost: u32,
}

fn plane(_: &Setup) -> Box<dyn Processor> {
    Box::new(Plane { held: Fresh::default(), tracker: None, key: Vec::new(), size: (0, 0), lost: 0 })
}

/// Frames a plane may fail before the whole frame is searched for it.
const RELOCATE_AFTER: u32 = 2;

/// Tracks one frame and, after a few failures, searches the whole frame; returns whether the
/// plane is held.
fn follow(t: &mut PlanarTracker, g: &weavecraft_vision::Gray, ignore: &dyn Fn(f64, f64) -> bool, budget: f64, lost: &mut u32) -> bool {
    let ok = t.track_within(g, ignore, deadline(budget));
    *lost = if ok { 0 } else { lost.saturating_add(1) };
    if *lost >= RELOCATE_AFTER && t.relocate(g, 0.7) {
        *lost = 0;
    }
    *lost == 0
}

/// The centre, angle (degrees) and scale of a quad against its reference, in normalised units.
fn placement(now: &[(f64, f64); 4], reference: &[(f64, f64); 4], w: usize, h: usize) -> (f64, f64, f64, f64) {
    let c = now.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / 4.0, a.1 + p.1 / 4.0));
    let edge = |q: &[(f64, f64); 4]| ((q[1].0 - q[0].0 + q[2].0 - q[3].0) * 0.5, (q[1].1 - q[0].1 + q[2].1 - q[3].1) * 0.5);
    let (a, b) = (edge(now), edge(reference));
    let angle = (a.1.atan2(a.0) - b.1.atan2(b.0)).to_degrees();
    let angle = (angle + 540.0).rem_euclid(360.0) - 180.0;
    let scale = a.0.hypot(a.1) / b.0.hypot(b.1).max(1e-9);
    ((c.0 + 0.5) / w.max(1) as f64, (c.1 + 0.5) / h.max(1) as f64, angle, scale)
}

impl Processor for Plane {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        // a live source holds its last frame between new ones: track each frame once
        if !self.held.fresh(img) {
            return;
        }
        let g = work_gray(img, pv(p, 10));
        // new corners, pyramid or frame size: this frame becomes the reference (the budget
        // can change while it runs)
        let key: Vec<f64> = p.iter().enumerate().filter(|(k, _)| *k != 9).map(|(_, v)| *v).collect();
        if self.tracker.is_none() || self.key != key || self.size != (g.width, g.height) {
            self.key = key;
            self.size = (g.width, g.height);
            self.lost = 0;
            let params = PlanarParams { levels: count(pv(p, 8), 6).max(1), ..PlanarParams::default() };
            self.tracker = PlanarTracker::new(&g, quad(p, 0, g.width, g.height), params);
        } else if let Some(t) = &mut self.tracker {
            let front: Vec<(f64, f64)> =
                input(i, 1).track().map(|t| pixels(t, g.width, g.height).into_iter().map(|q| (q.1, q.2)).collect()).unwrap_or_default();
            let fq = (front.len() >= 4).then(|| [front[0], front[1], front[2], front[3]]);
            follow(t, &g, &|x, y| fq.as_ref().is_some_and(|q| in_quad(q, x, y)), pv(p, 9), &mut self.lost);
        }
        let Some(t) = &self.tracker else { return };
        let score = if t.ok { 1.0 } else { 0.0 };
        let corners = t.corners();
        set(o, 0, tracks(corners.iter().enumerate().map(|(k, c)| (k as u32, c.0, c.1, score)), g.width, g.height));
        set(o, 1, Value::Control(f64::from(t.error)));
        let (x, y, angle, scale) = placement(&corners, &t.quad, g.width, g.height);
        for (slot, v) in [(2, x), (3, y), (4, angle), (5, scale)] {
            set(o, slot, Value::Control(v));
        }
    }
}

struct Mesh {
    held: Fresh,
    tracker: Option<MeshTracker>,
    key: Vec<f64>,
    size: (usize, usize),
}

fn mesh(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mesh { held: Fresh::default(), tracker: None, key: Vec::new(), size: (0, 0) })
}

impl Processor for Mesh {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        // a live source holds its last frame between new ones: track each frame once
        if !self.held.fresh(img) {
            return;
        }
        let g = work_gray(img, pv(p, 7));
        let key: Vec<f64> = p.iter().enumerate().filter(|(k, _)| *k != 6).map(|(_, v)| *v).collect();
        if self.tracker.is_none() || self.key != key || self.size != (g.width, g.height) {
            self.key = key;
            self.size = (g.width, g.height);
            let (w, h) = (g.width as f64, g.height as f64);
            let cells = count(pv(p, 4), 16).max(1);
            let params = MeshParams { cells_x: cells, cells_y: cells, stiffness: pv(p, 5).max(0.0), ..MeshParams::default() };
            self.tracker = MeshTracker::new(&g, (pv(p, 0) * w, pv(p, 1) * h, pv(p, 2) * w, pv(p, 3) * h), params);
        } else if let Some(t) = &mut self.tracker {
            t.track_within(&g, deadline(pv(p, 6)));
        }
        let Some(t) = &self.tracker else { return };
        set(o, 0, tracks(t.verts.iter().enumerate().map(|(k, v)| (k as u32, v.0, v.1, 1.0)), g.width, g.height));
        set(o, 1, Value::Control(f64::from(t.error)));
    }
}

/// The Face Tracker's parameter that boxes faces with AI Face Tracking.
const FACE_AI: usize = 7;

struct Face {
    held: Fresh,
    tracker: Option<PlanarTracker>,
    key: Vec<f64>,
    size: (usize, usize),
    lost: u32,
    /// AI Face Tracking, when the node finds faces itself.
    job: Job,
    /// The newest face box it found (left, top, right, bottom, 0..1), not yet used.
    found: Option<[f64; 4]>,
    /// Whether the box followed is one AI Face Tracking found.
    by_ai: bool,
    /// Whether the switch to find faces is on.
    ai: bool,
}

fn face(_: &Setup) -> Box<dyn Processor> {
    Box::new(Face::with(Job::for_card("track.face", &FACE_TRACKING)))
}

impl Face {
    fn with(job: Job) -> Face {
        Face { held: Fresh::default(), tracker: None, key: Vec::new(), size: (0, 0), lost: 0, job, found: None, by_ai: false, ai: false }
    }

    /// Sends the picture to AI Face Tracking and keeps the box of the first face in its newest
    /// result.
    fn find(&mut self, cx: &Cx, img: &Image) {
        self.job.submit(cx, 0.0, fingerprint(img), 0.0, || Some(Request::new().with(Input::Picture(picture_srgb(img)?)).ok()?.param("faces", 1.0)));
        if let Some(frame) = self.job.take()
            && let Some(numbers) = frame.output.vector()
            && let Some((_, points)) = read_faces(numbers).into_iter().next()
            && let Some(b) = face_box(&points)
        {
            let (w, h) = (f64::from(img.width.max(1)), f64::from(img.height.max(1)));
            self.found = Some([(b.0 + 0.5) / w, (b.1 + 0.5) / h, (b.2 + 0.5) / w, (b.3 + 0.5) / h]);
        }
    }
}

/// Whether the region a tracker follows has left the face box found for it: its middle is off
/// by more than a quarter of the box, or its size by more than a third.
fn strayed(corners: &[(f64, f64); 4], b: [f64; 4], w: f64, h: f64) -> bool {
    let c = corners.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / 4.0, a.1 + p.1 / 4.0));
    let (bx, by, bw) = ((b[0] + b[2]) * 0.5 * w, (b[1] + b[3]) * 0.5 * h, ((b[2] - b[0]) * w).max(1.0));
    let width = ((corners[1].0 - corners[0].0).abs() + (corners[2].0 - corners[3].0).abs()) * 0.5;
    (c.0 - bx).hypot(c.1 - by) > 0.25 * bw || !(0.75..=1.33).contains(&(width / bw))
}

/// Yaw, pitch and roll (degrees) and relative size of a region that faced the camera in the
/// reference: its reference corners at unit depth against where they are now.
fn head_turn(now: &[(f64, f64); 4], reference: &[(f64, f64); 4], k: &Intrinsics) -> Option<(f64, f64, f64, f64)> {
    let world: Vec<nalgebra::Vector3<f64>> = reference.iter().map(|p| k.unproject(p.0, p.1)).collect();
    let image: Vec<nalgebra::Vector2<f64>> = now
        .iter()
        .map(|p| {
            let (x, y) = k.normalize(p.0, p.1);
            nalgebra::Vector2::new(x, y)
        })
        .collect();
    let pose = pnp_planar(&world, &image)?;
    let r = pose.r;
    let yaw = r[(0, 2)].atan2(r[(2, 2)]).to_degrees();
    let pitch = (-r[(1, 2)]).clamp(-1.0, 1.0).asin().to_degrees();
    let roll = r[(1, 0)].atan2(r[(1, 1)]).to_degrees();
    // the reference region sits at depth 1, so the size follows the inverse of the new depth
    let depth = pose.apply(&(world.iter().fold(nalgebra::Vector3::zeros(), |a, p| a + p) / 4.0)).z;
    (depth > 1e-6).then_some((yaw, pitch, roll, 1.0 / depth))
}

impl Processor for Face {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let ai = pv(p, FACE_AI) >= 0.5;
        self.ai = ai;
        if ai {
            self.find(cx, img);
        }
        // a live source holds its last frame between new ones: track each frame once
        if !self.held.fresh(img) {
            return;
        }
        let g = work_gray(img, pv(p, 6));
        let (w, h) = (g.width as f64, g.height as f64);
        let key: Vec<f64> = p.iter().enumerate().filter(|(k, _)| *k != 5).map(|(_, v)| *v).collect();
        // a face AI Face Tracking found is boxed again when the region followed has strayed
        // from it or was lost; until it finds one (or when it cannot run) the box drawn by hand
        // is followed
        let found = self.found.take().filter(|b| !self.by_ai || self.lost > 0 || self.tracker.as_ref().is_none_or(|t| strayed(&t.corners(), *b, w, h)));
        let fresh_key = self.key != key || self.size != (g.width, g.height);
        if self.tracker.is_none() || fresh_key || found.is_some() {
            self.key = key;
            self.size = (g.width, g.height);
            self.lost = 0;
            let b = match found {
                Some(b) if ai => b,
                _ => [pv(p, 0), pv(p, 1), pv(p, 2), pv(p, 3)],
            };
            self.by_ai = ai && found.is_some();
            let (x0, y0, x1, y1) = (b[0] * w - 0.5, b[1] * h - 0.5, b[2] * w - 0.5, b[3] * h - 0.5);
            self.tracker = PlanarTracker::new(&g, [(x0, y0), (x1, y0), (x1, y1), (x0, y1)], PlanarParams::default());
        } else if let Some(t) = &mut self.tracker {
            follow(t, &g, &|_, _| false, pv(p, 5), &mut self.lost);
        }
        let Some(t) = &self.tracker else {
            // a box with nothing to follow in it is a problem the user can fix by moving it
            set(o, 1, Value::Control(0.0));
            return;
        };
        let held = self.lost == 0;
        let corners = t.corners();
        set(o, 0, tracks(corners.iter().enumerate().map(|(k, c)| (k as u32, c.0, c.1, if held { 1.0 } else { 0.0 })), g.width, g.height));
        set(o, 1, Value::Control(if held { 1.0 } else { 0.0 }));
        if !held {
            return;
        }
        let (x, y, roll2d, _) = placement(&corners, &t.quad, g.width, g.height);
        let k = Intrinsics::pinhole(w, h, w * 0.5 / (pv(p, 4).clamp(5.0, 150.0).to_radians() * 0.5).tan());
        let (yaw, pitch, roll, size) = head_turn(&corners, &t.quad, &k).unwrap_or((0.0, 0.0, roll2d, 1.0));
        for (slot, v) in [(2, x), (3, y), (4, size), (5, roll), (6, yaw), (7, pitch)] {
            set(o, slot, Value::Control(v));
        }
    }

    fn problem(&self) -> Option<String> {
        // only while the switch is on does the job run, and so report
        self.job.problem().filter(|_| self.ai).map(|e| format!("{e}; following the box drawn by hand"))
    }
}

struct Pin;

fn pin(_: &Setup) -> Box<dyn Processor> {
    Box::new(Pin)
}

impl Processor for Pin {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(bg) = input(i, 0).texture() else { return };
        let mut out: Image = (**bg).clone();
        let (Some(ins), Some(c)) = (input(i, 1).texture(), input(i, 2).track()) else {
            set(o, 0, Value::Texture(Arc::new(out)));
            return;
        };
        let (w, h) = (out.width as usize, out.height as usize);
        let corners: Vec<(f64, f64)> = pixels(c, w, h).into_iter().take(4).map(|q| (q.1, q.2)).collect();
        let (iw, ih) = (f64::from(ins.width), f64::from(ins.height));
        let src = [(0.0, 0.0), (iw, 0.0), (iw, ih), (0.0, ih)];
        if corners.len() == 4
            && let Some(hm) = homography_dlt(&corners, &src)
        {
            let q = [corners[0], corners[1], corners[2], corners[3]];
            let a = pv(p, 0).clamp(0.0, 1.0) as f32;
            for y in 0..h {
                for x in 0..w {
                    if !in_quad(&q, x as f64, y as f64) {
                        continue;
                    }
                    let Some((u, v)) = apply_h(&hm, x as f64, y as f64) else { continue };
                    let s = ins.sample((u / iw) as f32, (v / ih) as f32);
                    let k = s[3] * a;
                    let d = &mut out.px[y * w + x];
                    for ch in 0..3 {
                        d[ch] += (s[ch] - d[ch]) * k;
                    }
                }
            }
        }
        set(o, 0, Value::Texture(Arc::new(out)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(dx: f32, dy: f32) -> Value {
        let mut img = Image::new(160, 120);
        for y in 0..120 {
            for x in 0..160 {
                let (xf, yf) = (x as f32 - dx, y as f32 - dy);
                let v = 0.5 + 0.2 * (xf * 0.21).sin() * (yf * 0.17).cos() + 0.15 * ((xf + 2.0 * yf) * 0.09).sin();
                img.px[y * 160 + x] = [v, v, v, 1.0];
            }
        }
        Value::Texture(Arc::new(img))
    }

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 }
    }

    #[test]
    fn a_plane_follows_and_pins() {
        let def = crate::def("track.plane").unwrap();
        let mut p = def.resolve(&Default::default());
        p[9] = 0.0; // no frame budget: the result must not depend on the machine's speed
        let mut n = plane(&setup());
        let mut o = vec![Value::None; 6];
        for f in 0..6 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(2.0 * f as f32, f as f32), &Value::None], &mut o);
        }
        let c = o[0].track().unwrap().points.clone();
        assert_eq!(c.len(), 4);
        // corner 1 started at 0.3 of the frame and moved 10 px right, 5 px down
        assert!(((c[0].x - 0.3) * 160.0 - 10.0).abs() < 0.2 && ((c[0].y - 0.3) * 120.0 - 5.0).abs() < 0.2, "{:?}", c[0]);
        // the plane's centre moved right and down; it did not turn or grow
        assert!(o[2].control().unwrap() > 0.5 && o[3].control().unwrap() > 0.5);
        assert!(o[4].control().unwrap().abs() < 0.5 && (o[5].control().unwrap() - 1.0).abs() < 0.01);
        // pin a white card onto it
        let card = Value::Texture(Arc::new(Image::filled(8, 8, [1.0, 1.0, 1.0, 1.0])));
        let mut po = vec![Value::None];
        pin(&setup()).process(&Cx::at(0.0, 0.03, 0), &[1.0], &[&frame(0.0, 0.0), &card, &o[0]], &mut po);
        let out = po[0].texture().unwrap();
        assert_eq!(out.px[70 * 160 + 80], [1.0, 1.0, 1.0, 1.0]);
        assert_ne!(out.px[5 * 160 + 5], [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn a_face_box_turns_into_position_and_turn_controls() {
        let def = crate::def("track.face").unwrap();
        let mut p = def.resolve(&Default::default());
        p[5] = 0.0;
        let mut n = face(&setup());
        let mut o = vec![Value::None; 8];
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(0.0, 0.0)], &mut o);
        let x0 = o[2].control().unwrap();
        for f in 1..=4 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(3.0 * f as f32, 0.0)], &mut o);
        }
        assert_eq!(o[1].control(), Some(1.0), "the face is held");
        assert!(o[2].control().unwrap() > x0, "it moved right");
        assert!(o[6].control().unwrap().abs() < 2.0 && (o[4].control().unwrap() - 1.0).abs() < 0.02, "a sideways slide is no turn and no size change");
        // a jump far beyond frame-to-frame tracking is found again within a few frames
        for _ in 0..4 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(45.0, 20.0)], &mut o);
        }
        assert_eq!(o[1].control(), Some(1.0));
    }

    #[test]
    fn finding_faces_without_the_model_says_so_and_follows_the_hand_box() {
        // no engine for the face card is registered in this test process
        let def = crate::def("track.face").unwrap();
        let mut p = def.resolve(&Default::default());
        p[5] = 0.0;
        p[FACE_AI] = 1.0;
        let mut n = face(&setup());
        let mut o = vec![Value::None; 8];
        for f in 0..3 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(2.0 * f as f32, 0.0)], &mut o);
        }
        let problem = n.problem().unwrap_or_default();
        assert!(problem.contains("AI Face Tracking") && problem.contains("by hand"), "{problem}");
        assert_eq!(o[1].control(), Some(1.0), "the hand-drawn box is still followed");
        p[FACE_AI] = 0.0;
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(6.0, 0.0)], &mut o);
        assert!(n.problem().is_none(), "with the switch off nothing is missing");
    }

    /// A stand-in face model: one face in a fixed place of the picture.
    struct FixedFace;

    static FIXED_FACES: weavecraft_ai::card::ModelCard = weavecraft_ai::card::ModelCard { id: "nodes-fixed-face", nodes: &[], ..weavecraft_ai::fake::FAKE };

    impl weavecraft_ai::Runner for FixedFace {
        fn card(&self) -> &'static weavecraft_ai::card::ModelCard {
            &FIXED_FACES
        }
        fn load(&self, _: &[std::path::PathBuf]) -> Result<Box<dyn weavecraft_ai::Loaded>, weavecraft_ai::AiError> {
            Ok(Box::new(FixedFace))
        }
        fn needs_files(&self) -> bool {
            false
        }
    }

    impl weavecraft_ai::Loaded for FixedFace {
        fn run(&mut self, _: &Request, _: &weavecraft_ai::RunCx) -> Result<weavecraft_ai::Output, weavecraft_ai::AiError> {
            let mut v = vec![1.0, 0.95];
            v.extend(crate::track_head::tests::face_points(110.0, 60.0, 250.0).iter().flatten());
            Ok(weavecraft_ai::Output::Vector(Arc::from(v)))
        }
    }

    #[test]
    fn a_face_found_by_the_model_is_boxed_without_drawing() {
        weavecraft_ai::runtime().register(Arc::new(FixedFace)).unwrap();
        let def = crate::def("track.face").unwrap();
        let mut p = def.resolve(&Default::default());
        p[5] = 0.0;
        p[FACE_AI] = 1.0;
        let mut n = Face::with(Job::for_card("track.face", &FIXED_FACES));
        let mut o = vec![Value::None; 8];
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(0.0, 0.0)], &mut o);
        let drawn = o[2].control().unwrap();
        n.job.wait();
        for f in 1..=3 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(f as f32, 0.0)], &mut o);
        }
        assert!(n.problem().is_none(), "{:?}", n.problem());
        assert_eq!(o[1].control(), Some(1.0));
        // the face is right of the box drawn by default (the middle): the region followed moved there
        let x = o[2].control().unwrap();
        assert!(x > drawn + 0.1 && (x - 110.5 / 160.0).abs() < 0.08, "{drawn} then {x}");
    }

    #[test]
    fn a_mesh_outputs_its_vertices() {
        let def = crate::def("track.mesh").unwrap();
        let mut p = def.resolve(&Default::default());
        p[6] = 0.0;
        let mut n = mesh(&setup());
        let mut o = vec![Value::None, Value::None];
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(0.0, 0.0)], &mut o);
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(1.0, 0.0)], &mut o);
        assert_eq!(o[0].track().unwrap().points.len(), 49);
        assert!(o[1].control().unwrap() < 0.05);
    }
}
