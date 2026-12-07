//! Mattes into roto shapes.
//!
//! `track.roto` takes a matte (from the AI segmentation node, a key or `track.cutout`), snaps its
//! edges to the footage with a guided filter, and traces it into Bézier shapes, which can follow
//! a plane track. `track.cutout` is the built-in, model-free prompted cut-out: a point on the
//! subject, an optional point on the background and a box.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::geom::{apply_h, homography_dlt};
use weavecraft_vision::roto::{ColourRegion, Prompt, RotoShape, Segmenter, refine_matte, shapes};

use crate::vis::{gray, mask_image, matte, pixels, rgba, tracks};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.roto",
            "Matte to Shapes",
            place(),
            "Refines a matte's edges against the footage and traces it into Bézier shapes whose points can be moved on the footage; wire a plane track to make the shapes follow it.",
            roto,
        )
        .i("matte", K::Texture)
        .i("in", K::Texture)
        .i("plane", K::Track)
        .o("matte", K::Texture)
        .o("shapes", K::Track)
        .o("count", K::Control)
        .o("anchor", K::Track)
        .o("plane", K::Track)
        .p("radius", "Edge radius (px)", 4.0, 1.0, 32.0)
        .p("softness", "Edge softness", 0.001, 0.00001, 0.1)
        .p("tolerance", "Shape tolerance (px)", 1.0, 0.1, 20.0)
        .p("follow", "Follow plane", 1.0, 0.0, 1.0)
        .p("hold", "Keep traced shapes", 0.0, 0.0, 1.0)
        .t("edits", "Point edits", "", true),
    );
    v.push(
        NodeDef::new(
            "track.cutout",
            "Prompted Cut-out",
            place(),
            "Cuts out the region around a point by its colour (no model needed): a point on the subject, one on the background and a box around it.",
            cutout,
        )
        .i("in", K::Texture)
        .o("matte", K::Texture)
        .p("x", "Subject X", 0.5, 0.0, 1.0)
        .p("y", "Subject Y", 0.5, 0.0, 1.0)
        .p("bx", "Background X", 0.05, 0.0, 1.0)
        .p("by", "Background Y", 0.05, 0.0, 1.0)
        .p("x0", "Box left", 0.2, 0.0, 1.0)
        .p("y0", "Box top", 0.2, 0.0, 1.0)
        .p("x1", "Box right", 0.8, 0.0, 1.0)
        .p("y1", "Box bottom", 0.8, 0.0, 1.0),
    );
}

/// The most point edits a Matte to Shapes node keeps.
pub const MAX_EDITS: usize = 4000;

/// A moved shape point: shape, point, and where it goes in the frame the shapes were traced in
/// (0..1 of the picture).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointEdit {
    pub shape: usize,
    pub point: usize,
    pub x: f64,
    pub y: f64,
}

/// Reads the Point edits text: one `<shape> <point> <x> <y>` per line; others are skipped.
pub fn parse_edits(text: &str) -> Vec<PointEdit> {
    let mut out: Vec<PointEdit> = Vec::new();
    for line in text.lines().take(MAX_EDITS) {
        let w: Vec<&str> = line.split_whitespace().collect();
        let [s, k, x, y] = w.as_slice() else { continue };
        let (Ok(shape), Ok(point), Ok(x), Ok(y)) = (s.parse::<usize>(), k.parse::<usize>(), x.parse::<f64>(), y.parse::<f64>()) else { continue };
        if shape < 400 && point < 10_000 && x.is_finite() && y.is_finite() && (-1.0..=2.0).contains(&x) && (-1.0..=2.0).contains(&y) {
            out.retain(|e| (e.shape, e.point) != (shape, point));
            out.push(PointEdit { shape, point, x, y });
        }
    }
    out
}

/// Writes point edits as text, one per line.
pub fn edits_text(edits: &[PointEdit]) -> String {
    edits.iter().map(|e| format!("{} {} {:.5} {:.5}\n", e.shape, e.point, e.x, e.y)).collect()
}

/// A point on the footage (0..1) taken back into the frame the shapes were traced in, through
/// the plane's motion since then (`anchor`: the plane's corners then, `plane`: now, 0..1). Without
/// both, the point is its own.
pub fn to_anchor(anchor: &[(f64, f64)], plane: &[(f64, f64)], p: (f64, f64)) -> Option<(f64, f64)> {
    if anchor.len() < 4 || plane.len() < 4 {
        return Some(p);
    }
    let h = homography_dlt(&plane[..4], &anchor[..4])?;
    apply_h(&h, p.0, p.1)
}

/// The shapes with their moved points; a point's handles move with it.
fn edited(shapes: &[RotoShape], edits: &[PointEdit], w: usize, h: usize) -> Vec<RotoShape> {
    let mut out = shapes.to_vec();
    for e in edits {
        if let Some(b) = out.get_mut(e.shape).and_then(|s| s.points.get_mut(e.point)) {
            let (dx, dy) = (e.x * w as f64 - 0.5 - b.p.0, e.y * h as f64 - 0.5 - b.p.1);
            let shift = |q: (f64, f64)| (q.0 + dx, q.1 + dy);
            b.p = shift(b.p);
            b.handle_in = shift(b.handle_in);
            b.handle_out = shift(b.handle_out);
        }
    }
    out
}

struct Roto {
    shapes: Vec<RotoShape>,
    key: Vec<f64>,
    /// The plane's corners when the shapes were traced.
    anchor: Option<Vec<(f64, f64)>>,
    edits: Vec<PointEdit>,
}

fn roto(_: &Setup) -> Box<dyn Processor> {
    Box::new(Roto { shapes: Vec::new(), key: Vec::new(), anchor: None, edits: Vec::new() })
}

/// Shapes as track points: shape `s`, point `k` has id `s * 10000 + k`.
pub(crate) fn shape_points(shapes: &[RotoShape]) -> Vec<(u32, f64, f64, f32)> {
    shapes
        .iter()
        .take(400)
        .enumerate()
        .flat_map(|(s, sh)| sh.points.iter().take(9999).enumerate().map(move |(k, b)| ((s * 10_000 + k) as u32, b.p.0, b.p.1, 1.0)))
        .collect()
}

impl Processor for Roto {
    fn set_texts(&mut self, texts: &[String]) {
        self.edits = parse_edits(texts.first().map_or("", String::as_str));
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(m) = input(i, 0).texture() else { return };
        let mut mask = matte(m);
        if let Some(img) = input(i, 1).texture().filter(|g| g.width == m.width && g.height == m.height) {
            mask = refine_matte(&mask, &gray(img), count(pv(p, 0), 32).max(1), pv(p, 1) as f32);
        }
        let (w, h) = (mask.width, mask.height);
        let plane: Option<Vec<(f64, f64)>> =
            input(i, 2).track().map(|t| pixels(t, w, h).into_iter().take(4).map(|q| (q.1, q.2)).collect()).filter(|c: &Vec<(f64, f64)>| c.len() == 4);
        let follow = pv(p, 3) >= 0.5 && plane.is_some();
        // following a plane or held, the shapes are traced once (and then ride the plane); the
        // point edits are made in the frame they were traced in
        let once = follow || pv(p, 4) >= 0.5;
        if !(once && self.key == p && !self.shapes.is_empty()) {
            self.key = p.to_vec();
            self.shapes = shapes(&mask, pv(p, 2));
            self.anchor = plane.clone();
        }
        let base = edited(&self.shapes, &self.edits, w, h);
        let out = match (follow, &self.anchor, &plane) {
            (true, Some(a), Some(c)) => homography_dlt(a, c).map(|hm| base.iter().map(|s| s.transformed(&hm)).collect()).unwrap_or(base),
            _ => base,
        };
        let n = out.len();
        let corners = |c: &[(f64, f64)]| tracks(c.iter().enumerate().map(|(k, q)| (k as u32, q.0, q.1, 1.0)).collect(), w, h);
        set(o, 0, Value::Texture(Arc::new(mask_image(&mask))));
        set(o, 1, tracks(shape_points(&out), w, h));
        set(o, 2, Value::Control(n as f64));
        set(o, 3, self.anchor.as_deref().filter(|_| follow).map_or(Value::None, corners));
        set(o, 4, plane.as_deref().filter(|_| follow).map_or(Value::None, corners));
    }
}

struct Cutout;

fn cutout(_: &Setup) -> Box<dyn Processor> {
    Box::new(Cutout)
}

impl Processor for Cutout {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let (w, h) = (f64::from(img.width), f64::from(img.height));
        let prompt = Prompt {
            positive: vec![(pv(p, 0) * w, pv(p, 1) * h)],
            negative: vec![(pv(p, 2) * w, pv(p, 3) * h)],
            rect: Some((pv(p, 4) * w, pv(p, 5) * h, pv(p, 6) * w, pv(p, 7) * h)),
        };
        if let Ok(mask) = ColourRegion.segment(&rgba(img), &prompt) {
            set(o, 0, Value::Texture(Arc::new(mask_image(&mask))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Image;

    #[test]
    fn a_cut_out_disc_becomes_one_shape() {
        let mut img = Image::new(80, 60);
        for y in 0..60 {
            for x in 0..80 {
                let inside = ((x as f32 - 40.0).powi(2) + (y as f32 - 30.0).powi(2)).sqrt() < 15.0;
                img.px[y * 80 + x] = if inside { [0.9, 0.3, 0.2, 1.0] } else { [0.2, 0.4, 0.8, 1.0] };
            }
        }
        let frame = Value::Texture(Arc::new(img));
        let s = Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 };
        let mut mo = vec![Value::None];
        let cp = crate::def("track.cutout").unwrap().resolve(&Default::default());
        cutout(&s).process(&Cx::at(0.0, 0.03, 0), &cp, &[&frame], &mut mo);
        assert!(mo[0].texture().is_some());
        let rp = crate::def("track.roto").unwrap().resolve(&Default::default());
        let mut ro = vec![Value::None; 5];
        let mut node = roto(&s);
        node.process(&Cx::at(0.0, 0.03, 0), &rp, &[&mo[0], &frame, &Value::None], &mut ro);
        assert_eq!(ro[2].control(), Some(1.0));
        assert!(ro[1].track().is_some_and(|t| t.points.len() >= 8));

        // a point edit moves that point of the shape, and only it
        let before = ro[1].track().unwrap().points.clone();
        node.set_texts(&[edits_text(&[PointEdit { shape: 0, point: 2, x: 0.05, y: 0.9 }])]);
        node.process(&Cx::at(0.0, 0.03, 0), &rp, &[&mo[0], &frame, &Value::None], &mut ro);
        let after = ro[1].track().unwrap().points.clone();
        let moved: Vec<u32> = before.iter().zip(&after).filter(|(a, b)| (a.x - b.x).abs() + (a.y - b.y).abs() > 1e-4).map(|(a, _)| a.id).collect();
        assert_eq!(moved, vec![2]);
        assert!((after[2].x - 0.05).abs() < 0.01 && (after[2].y - 0.9).abs() < 0.01, "{:?}", after[2]);
    }

    #[test]
    fn edits_text_round_trips_and_hostile_lines_are_skipped() {
        let e = vec![PointEdit { shape: 1, point: 4, x: 0.25, y: 0.5 }];
        assert_eq!(parse_edits(&edits_text(&e)), e);
        let parsed = parse_edits("1 4 0.1 0.1\n1 4 0.25 0.5\n999 0 0 0\nx y z w\n0 0 nan 0\n0 0 1e300 0\n\u{0}");
        assert_eq!(parsed, e, "the last edit of a point wins; bad lines are skipped");
        assert!(parse_edits(&"0 0 0.5 0.5\n".repeat(MAX_EDITS * 3)).len() <= MAX_EDITS);
    }

    #[test]
    fn a_point_on_a_moved_plane_goes_back_to_where_it_was_traced() {
        let anchor = [(0.2, 0.2), (0.6, 0.2), (0.6, 0.6), (0.2, 0.6)];
        let plane: Vec<(f64, f64)> = anchor.iter().map(|(x, y)| (x + 0.1, y + 0.05)).collect();
        let (x, y) = to_anchor(&anchor, &plane, (0.5, 0.45)).unwrap();
        assert!((x - 0.4).abs() < 1e-6 && (y - 0.4).abs() < 1e-6);
        assert_eq!(to_anchor(&[], &[], (0.3, 0.3)), Some((0.3, 0.3)));
    }
}
