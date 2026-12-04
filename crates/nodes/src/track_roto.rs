//! Mattes into roto shapes.
//!
//! `track.roto` takes a matte (from the AI segmentation node, a key or `track.cutout`), snaps its
//! edges to the footage with a guided filter, and traces it into Bézier shapes, which can follow
//! a plane track. `track.cutout` is the built-in, model-free prompted cut-out: a point on the
//! subject, an optional point on the background and a box.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::geom::homography_dlt;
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
            "Refines a matte's edges against the footage and traces it into editable Bézier shapes; wire a plane track to make the shapes follow it.",
            roto,
        )
        .i("matte", K::Texture)
        .i("in", K::Texture)
        .i("plane", K::Track)
        .o("matte", K::Texture)
        .o("shapes", K::Track)
        .o("count", K::Control)
        .p("radius", "Edge radius (px)", 4.0, 1.0, 32.0)
        .p("softness", "Edge softness", 0.001, 0.00001, 0.1)
        .p("tolerance", "Shape tolerance (px)", 1.0, 0.1, 20.0)
        .p("follow", "Follow plane", 1.0, 0.0, 1.0),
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

struct Roto {
    shapes: Vec<RotoShape>,
    key: Vec<f64>,
    /// The plane's corners when the shapes were traced.
    anchor: Option<Vec<(f64, f64)>>,
}

fn roto(_: &Setup) -> Box<dyn Processor> {
    Box::new(Roto { shapes: Vec::new(), key: Vec::new(), anchor: None })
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
        // with a plane to follow, the shapes are traced once and then ride the plane
        let out = if follow && self.key == p && !self.shapes.is_empty() {
            match (&self.anchor, &plane) {
                (Some(a), Some(c)) => {
                    homography_dlt(a, c).map(|hm| self.shapes.iter().map(|s| s.transformed(&hm)).collect()).unwrap_or_else(|| self.shapes.clone())
                }
                _ => self.shapes.clone(),
            }
        } else {
            self.key = p.to_vec();
            self.shapes = shapes(&mask, pv(p, 2));
            self.anchor = plane;
            self.shapes.clone()
        };
        let n = out.len();
        set(o, 0, Value::Texture(Arc::new(mask_image(&mask))));
        set(o, 1, tracks(shape_points(&out), w, h));
        set(o, 2, Value::Control(n as f64));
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
        let mut ro = vec![Value::None, Value::None, Value::None];
        roto(&s).process(&Cx::at(0.0, 0.03, 0), &rp, &[&mo[0], &frame, &Value::None], &mut ro);
        assert_eq!(ro[2].control(), Some(1.0));
        assert!(ro[1].track().is_some_and(|t| t.points.len() >= 8));
    }
}
