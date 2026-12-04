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

use crate::vis::{gray, pixels, tracks};
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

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
        .p("x0", "Corner 1 X", 0.3, 0.0, 1.0)
        .p("y0", "Corner 1 Y", 0.3, 0.0, 1.0)
        .p("x1", "Corner 2 X", 0.7, 0.0, 1.0)
        .p("y1", "Corner 2 Y", 0.3, 0.0, 1.0)
        .p("x2", "Corner 3 X", 0.7, 0.0, 1.0)
        .p("y2", "Corner 3 Y", 0.7, 0.0, 1.0)
        .p("x3", "Corner 4 X", 0.3, 0.0, 1.0)
        .p("y3", "Corner 4 Y", 0.7, 0.0, 1.0)
        .p("levels", "Pyramid levels", 4.0, 1.0, 6.0),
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
            .p("stiffness", "Stiffness", 0.02, 0.0, 1.0),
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
    tracker: Option<PlanarTracker>,
    key: Vec<f64>,
    size: (usize, usize),
}

fn plane(_: &Setup) -> Box<dyn Processor> {
    Box::new(Plane { tracker: None, key: Vec::new(), size: (0, 0) })
}

impl Processor for Plane {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let g = gray(img);
        // new corners, pyramid or frame size: this frame becomes the reference
        if self.tracker.is_none() || self.key != p || self.size != (g.width, g.height) {
            self.key = p.to_vec();
            self.size = (g.width, g.height);
            let params = PlanarParams { levels: count(pv(p, 8), 6).max(1), ..PlanarParams::default() };
            self.tracker = PlanarTracker::new(&g, quad(p, 0, g.width, g.height), params);
        } else if let Some(t) = &mut self.tracker {
            let front: Vec<(f64, f64)> =
                input(i, 1).track().map(|t| pixels(t, g.width, g.height).into_iter().map(|q| (q.1, q.2)).collect()).unwrap_or_default();
            let fq = (front.len() >= 4).then(|| [front[0], front[1], front[2], front[3]]);
            t.track(&g, &|x, y| fq.as_ref().is_some_and(|q| in_quad(q, x, y)));
        }
        let Some(t) = &self.tracker else { return };
        let score = if t.ok { 1.0 } else { 0.0 };
        set(o, 0, tracks(t.corners().iter().enumerate().map(|(k, c)| (k as u32, c.0, c.1, score)), g.width, g.height));
        set(o, 1, Value::Control(f64::from(t.error)));
    }
}

struct Mesh {
    tracker: Option<MeshTracker>,
    key: Vec<f64>,
    size: (usize, usize),
}

fn mesh(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mesh { tracker: None, key: Vec::new(), size: (0, 0) })
}

impl Processor for Mesh {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let g = gray(img);
        if self.tracker.is_none() || self.key != p || self.size != (g.width, g.height) {
            self.key = p.to_vec();
            self.size = (g.width, g.height);
            let (w, h) = (g.width as f64, g.height as f64);
            let cells = count(pv(p, 4), 16).max(1);
            let params = MeshParams { cells_x: cells, cells_y: cells, stiffness: pv(p, 5).max(0.0), ..MeshParams::default() };
            self.tracker = MeshTracker::new(&g, (pv(p, 0) * w, pv(p, 1) * h, pv(p, 2) * w, pv(p, 3) * h), params);
        } else if let Some(t) = &mut self.tracker {
            t.track(&g);
        }
        let Some(t) = &self.tracker else { return };
        set(o, 0, tracks(t.verts.iter().enumerate().map(|(k, v)| (k as u32, v.0, v.1, 1.0)), g.width, g.height));
        set(o, 1, Value::Control(f64::from(t.error)));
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
        let p = def.resolve(&Default::default());
        let mut n = plane(&setup());
        let mut o = vec![Value::None, Value::None];
        for f in 0..6 {
            n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(2.0 * f as f32, f as f32), &Value::None], &mut o);
        }
        let c = o[0].track().unwrap().points.clone();
        assert_eq!(c.len(), 4);
        // corner 1 started at 0.3 of the frame and moved 10 px right, 5 px down
        assert!(((c[0].x - 0.3) * 160.0 - 10.0).abs() < 0.2 && ((c[0].y - 0.3) * 120.0 - 5.0).abs() < 0.2, "{:?}", c[0]);
        // pin a white card onto it
        let card = Value::Texture(Arc::new(Image::filled(8, 8, [1.0, 1.0, 1.0, 1.0])));
        let mut po = vec![Value::None];
        pin(&setup()).process(&Cx::at(0.0, 0.03, 0), &[1.0], &[&frame(0.0, 0.0), &card, &o[0]], &mut po);
        let out = po[0].texture().unwrap();
        assert_eq!(out.px[70 * 160 + 80], [1.0, 1.0, 1.0, 1.0]);
        assert_ne!(out.px[5 * 160 + 5], [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn a_mesh_outputs_its_vertices() {
        let def = crate::def("track.mesh").unwrap();
        let p = def.resolve(&Default::default());
        let mut n = mesh(&setup());
        let mut o = vec![Value::None, Value::None];
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(0.0, 0.0)], &mut o);
        n.process(&Cx::at(0.0, 0.03, 0), &p, &[&frame(1.0, 0.0)], &mut o);
        assert_eq!(o[0].track().unwrap().points.len(), 49);
        assert!(o[1].control().unwrap() < 0.05);
    }
}
