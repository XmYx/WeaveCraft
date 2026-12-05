//! Projection mapping: take a slice of a texture, pin its four corners anywhere on the output
//! (a perspective warp, so a projector can hit a surface at an angle) and fade its edges so two
//! overlapping projectors blend into one picture.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, input, pv, set, side};

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut d = NodeDef::new(
        "texture.warp",
        "Projection Warp",
        Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
        "Takes a slice of a texture, pins its corners on the output and softens its edges for projector blending.",
        warp,
    )
    .i("in", K::Texture)
    .o("out", K::Texture)
    .p("slice_x", "Slice left", 0.0, 0.0, 1.0)
    .p("slice_y", "Slice top", 0.0, 0.0, 1.0)
    .p("slice_w", "Slice width", 1.0, 0.001, 1.0)
    .p("slice_h", "Slice height", 1.0, 0.001, 1.0);
    for (key, label, x, y) in CORNERS {
        d = d.p(&format!("{key}_x"), &format!("{label} X"), x, -2.0, 3.0).p(&format!("{key}_y"), &format!("{label} Y"), y, -2.0, 3.0);
    }
    v.push(
        d.p("edge_l", "Soft edge left", 0.0, 0.0, 0.5)
            .p("edge_r", "Soft edge right", 0.0, 0.0, 0.5)
            .p("edge_t", "Soft edge top", 0.0, 0.0, 0.5)
            .p("edge_b", "Soft edge bottom", 0.0, 0.0, 0.5)
            .p("gamma", "Edge curve", 2.2, 0.2, 5.0)
            .size(),
    );
}

/// The corners in the order the homography uses: (0,0), (1,0), (1,1), (0,1) of the slice.
const CORNERS: [(&str, &str, f64, f64); 4] =
    [("tl", "Top left", 0.0, 0.0), ("tr", "Top right", 1.0, 0.0), ("br", "Bottom right", 1.0, 1.0), ("bl", "Bottom left", 0.0, 1.0)];

/// A 3×3 projective map, row major.
pub type Mat3 = [[f64; 3]; 3];

/// The projective map that takes the unit square's corners (0,0), (1,0), (1,1), (0,1) to `q`'s,
/// in that order (Heckbert's closed form). `None` when the quad is degenerate.
pub fn square_to_quad(q: [[f64; 2]; 4]) -> Option<Mat3> {
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = q;
    let (dx1, dx2, dx3) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, dy3) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let m = if dx3.abs() < 1e-12 && dy3.abs() < 1e-12 {
        [[x1 - x0, x2 - x1, x0], [y1 - y0, y2 - y1, y0], [0.0, 0.0, 1.0]]
    } else {
        let den = dx1 * dy2 - dx2 * dy1;
        if den.abs() < 1e-12 {
            return None;
        }
        let g = (dx3 * dy2 - dx2 * dy3) / den;
        let h = (dx1 * dy3 - dx3 * dy1) / den;
        [[x1 - x0 + g * x1, x3 - x0 + h * x3, x0], [y1 - y0 + g * y1, y3 - y0 + h * y3, y0], [g, h, 1.0]]
    };
    (m.iter().flatten().all(|v| v.is_finite()) && invert(&m).is_some()).then_some(m)
}

/// The inverse of `m`, or `None` when it has none.
pub fn invert(m: &Mat3) -> Option<Mat3> {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let co = [e * i - f * h, f * g - d * i, d * h - e * g];
    let det = a * co[0] + b * co[1] + c * co[2];
    if !det.is_finite() || det.abs() < 1e-15 {
        return None;
    }
    let inv = [
        [co[0] / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [co[1] / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [co[2] / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ];
    inv.iter().flatten().all(|v| v.is_finite()).then_some(inv)
}

/// `m` applied to the point `(x, y)`; `None` behind the projection.
pub fn project(m: &Mat3, x: f64, y: f64) -> Option<(f64, f64)> {
    let w = m[2][0] * x + m[2][1] * y + m[2][2];
    if w.abs() < 1e-12 {
        return None;
    }
    Some(((m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w))
}

struct Warp;

fn warp(_: &Setup) -> Box<dyn Processor> {
    Box::new(Warp)
}

/// How much of the picture shows `d` in from an edge `width` wide: 0 at the edge, 1 inside.
fn ramp(d: f64, width: f64, gamma: f64) -> f64 {
    if width <= 1e-9 { 1.0 } else { (d / width).clamp(0.0, 1.0).powf(gamma) }
}

impl Processor for Warp {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 17)), side(pv(p, 18)));
        let Some(src) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            return;
        };
        let quad = [[pv(p, 4), pv(p, 5)], [pv(p, 6), pv(p, 7)], [pv(p, 8), pv(p, 9)], [pv(p, 10), pv(p, 11)]];
        let mut img = Image::new(w, h);
        let Some(back) = square_to_quad(quad).and_then(|m| invert(&m)) else {
            set(o, 0, Value::Texture(Arc::new(img)));
            return;
        };
        let (sx, sy) = (pv(p, 0), pv(p, 1));
        let (sw, sh) = (pv(p, 2).min(1.0 - sx).max(0.001), pv(p, 3).min(1.0 - sy).max(0.001));
        let (el, er, et, eb, gamma) = (pv(p, 12), pv(p, 13), pv(p, 14), pv(p, 15), pv(p, 16));
        let (wf, hf) = (f64::from(img.width), f64::from(img.height));
        let width = img.width as usize;
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = (((k % width) as f64 + 0.5) / wf, ((k / width) as f64 + 0.5) / hf);
            let Some((u, v)) = project(&back, x, y) else { continue };
            if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                continue;
            }
            let fade = ramp(u, el, gamma) * ramp(1.0 - u, er, gamma) * ramp(v, et, gamma) * ramp(1.0 - v, eb, gamma);
            let c = src.sample((sx + u * sw) as f32, (sy + v * sh) as f32);
            let f = fade as f32;
            *px = [c[0] * f, c[1] * f, c[2] * f, c[3]];
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_square_maps_onto_its_quad_and_back() {
        let q = [[0.1, 0.2], [0.9, 0.1], [0.8, 0.95], [0.2, 0.7]];
        let m = square_to_quad(q).unwrap();
        for (corner, want) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].iter().zip(q) {
            let (x, y) = project(&m, corner.0, corner.1).unwrap();
            assert!((x - want[0]).abs() < 1e-9 && (y - want[1]).abs() < 1e-9);
        }
        let back = invert(&m).unwrap();
        let (u, v) = project(&back, 0.8, 0.95).unwrap();
        assert!((u - 1.0).abs() < 1e-9 && (v - 1.0).abs() < 1e-9);
        assert!(square_to_quad([[0.0, 0.0]; 4]).is_none(), "a collapsed quad has no map");
    }

    fn params(corners: [[f64; 2]; 4], edge_l: f64) -> Vec<f64> {
        let mut p = vec![0.0, 0.0, 1.0, 1.0];
        p.extend(corners.iter().flatten());
        p.extend([edge_l, 0.0, 0.0, 0.0, 1.0, 40.0, 40.0]);
        p
    }

    #[test]
    fn a_warped_texture_lands_inside_its_corners_with_soft_edges() {
        let src = Value::Texture(Arc::new(Image::filled(8, 8, [1.0, 1.0, 1.0, 1.0])));
        let mut n = warp(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None];
        // the right half of the output only
        n.process(&Cx::at(0.0, 0.016, 0), &params([[0.5, 0.0], [1.0, 0.0], [1.0, 1.0], [0.5, 1.0]], 0.0), &[&src], &mut o);
        let img = o[0].texture().unwrap().clone();
        assert!(img.get(5, 20)[0] == 0.0 && img.get(35, 20)[0] > 0.99);
        // a soft left edge darkens towards the edge
        n.process(&Cx::at(0.0, 0.016, 0), &params([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], 0.5), &[&src], &mut o);
        let soft = o[0].texture().unwrap();
        assert!(soft.get(1, 20)[0] < soft.get(10, 20)[0] && soft.get(10, 20)[0] < soft.get(30, 20)[0]);
    }
}
