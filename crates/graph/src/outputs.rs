//! The show's outputs: each one is a window, windowed or full screen on a display, showing the
//! main picture or any node's texture, through its own projection mapping (the part of the
//! picture it shows, a corner pin or mesh warp, soft edges for blending overlapping projectors,
//! and masks). Saved with the document, so a show opens on the same outputs.
//!
//! This is the model and its bounds; the app draws it.

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

use crate::NodeId;

/// Outputs one document keeps.
pub const MAX_OUTPUTS: usize = 16;
/// Displays an output can be put on (0-based numbers below this).
pub const MAX_DISPLAYS: u8 = 16;
/// Warp control points per side, at most (2 is a corner pin).
pub const MAX_GRID: u8 = 9;
/// Masks per output.
pub const MAX_MASKS: usize = 16;
/// How far a warp point may lie outside the output, in output widths.
const REACH: f32 = 2.0;

/// One output window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub name: String,
    #[serde(default)]
    pub source: OutputSource,
    /// Whether its window is open.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub fullscreen: bool,
    /// The display it fills when full screen, 0-based in the system's order.
    #[serde(default)]
    pub display: u8,
    #[serde(default, skip_serializing_if = "Mapping::is_plain")]
    pub mapping: Mapping,
}

impl Output {
    /// A new open output on `display` showing the main picture, unmapped.
    pub fn new(name: &str, display: u8) -> Output {
        Output { name: name.to_string(), source: OutputSource::Main, enabled: true, fullscreen: false, display, mapping: Mapping::default() }
    }

    /// The same output with every value held to its bounds.
    pub fn sanitized(mut self) -> Output {
        self.name = clean_name(&self.name);
        self.display = self.display.min(MAX_DISPLAYS - 1);
        self.mapping = std::mem::take(&mut self.mapping).sanitized();
        self
    }
}

/// What an output shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutputSource {
    /// The document's picture (its Texture Out).
    #[default]
    Main,
    /// One node's texture output.
    Node { node: NodeId, port: u16 },
}

/// How one output's picture is laid on its window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    /// The part of the picture shown: left, top, width, height, as fractions of the picture.
    #[serde(default = "full")]
    pub slice: [f32; 4],
    /// Warp control points across and down (2 × 2 is a corner pin with perspective).
    #[serde(default = "two")]
    pub cols: u8,
    #[serde(default = "two")]
    pub rows: u8,
    /// Where each control point lands on the window, as fractions of it, row by row from the
    /// top left. Points may lie outside the window.
    #[serde(default)]
    pub points: Vec<[f32; 2]>,
    /// Soft edges as fractions of the picture: left, right, top, bottom (0 to 0.5).
    #[serde(default)]
    pub edges: [f32; 4],
    /// The blend curve's steepness (1 is a straight ramp).
    #[serde(default = "two_f")]
    pub curve: f32,
    /// The display gamma the blend is corrected for.
    #[serde(default = "gamma")]
    pub gamma: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<Mask>,
}

fn full() -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}
fn two() -> u8 {
    2
}
fn two_f() -> f32 {
    2.0
}
fn gamma() -> f32 {
    2.2
}

impl Default for Mapping {
    fn default() -> Mapping {
        Mapping { slice: full(), cols: 2, rows: 2, points: grid(2, 2), edges: [0.0; 4], curve: 2.0, gamma: 2.2, masks: Vec::new() }
    }
}

/// The control points of an unwarped `cols` × `rows` grid, row by row.
pub fn grid(cols: u8, rows: u8) -> Vec<[f32; 2]> {
    let (c, r) = (cols.clamp(2, MAX_GRID), rows.clamp(2, MAX_GRID));
    let mut v = Vec::with_capacity(usize::from(c) * usize::from(r));
    for j in 0..r {
        for i in 0..c {
            v.push([f32::from(i) / f32::from(c - 1), f32::from(j) / f32::from(r - 1)]);
        }
    }
    v
}

impl Mapping {
    /// Shows the whole picture over the whole window, with nothing masked or faded.
    pub fn is_plain(&self) -> bool {
        *self == Mapping::default()
    }

    /// The control point at column `i`, row `j`.
    pub fn point(&self, i: usize, j: usize) -> [f32; 2] {
        self.points.get(j * usize::from(self.cols) + i).copied().unwrap_or([0.0, 0.0])
    }

    /// Where the picture's point at `u`, `v` (0..1 across the slice) lands on the window: a
    /// perspective warp for a corner pin, the blend of the four nearest points in a larger grid.
    pub fn warp(&self, u: f32, v: f32) -> [f32; 2] {
        let fin = |x: f32| if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
        let (u, v) = (fin(u), fin(v));
        if self.cols <= 2 && self.rows <= 2 {
            return perspective([self.point(0, 0), self.point(1, 0), self.point(1, 1), self.point(0, 1)], u, v);
        }
        let (c, r) = (f32::from(self.cols.max(2) - 1), f32::from(self.rows.max(2) - 1));
        let (fx, fy) = (u * c, v * r);
        let i = (fx.floor() as usize).min(usize::from(self.cols.max(2)) - 2);
        let j = (fy.floor() as usize).min(usize::from(self.rows.max(2)) - 2);
        let (s, t) = (fx - i as f32, fy - j as f32);
        let (a, b, cc, d) = (self.point(i, j), self.point(i + 1, j), self.point(i + 1, j + 1), self.point(i, j + 1));
        let lerp = |k: usize| (1.0 - t) * ((1.0 - s) * a[k] + s * b[k]) + t * ((1.0 - s) * d[k] + s * cc[k]);
        [lerp(0), lerp(1)]
    }

    /// The same warp on a `cols` × `rows` grid: the new points sit where the current warp puts
    /// them, so changing the grid does not move the picture.
    pub fn with_grid(&self, cols: u8, rows: u8) -> Mapping {
        let (c, r) = (cols.clamp(2, MAX_GRID), rows.clamp(2, MAX_GRID));
        let points = grid(c, r).into_iter().map(|[u, v]| self.warp(u, v)).collect();
        Mapping { cols: c, rows: r, points, ..self.clone() }
    }

    /// How bright the picture is at `u`, `v` (0..1 across the slice) after the soft edges:
    /// 1 inside, falling to 0 at a faded edge, so two overlapping projectors add up to one.
    pub fn blend(&self, u: f32, v: f32) -> f32 {
        let fin = |x: f32| if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
        let (u, v) = (fin(u), fin(v));
        let [l, r, t, b] = self.edges;
        let ramp = |x: f32, w: f32| if w > 1.0e-4 { edge_curve((x / w).clamp(0.0, 1.0), self.curve, self.gamma) } else { 1.0 };
        ramp(u, l) * ramp(1.0 - u, r) * ramp(v, t) * ramp(1.0 - v, b)
    }

    /// The mapping with every value finite and held to its bounds; a point list that does not
    /// fit the grid is replaced by an unwarped grid.
    pub fn sanitized(mut self) -> Mapping {
        let unit = |x: f32, lo: f32, hi: f32, or: f32| if x.is_finite() { x.clamp(lo, hi) } else { or };
        let [x, y, w, h] = self.slice;
        let (x, y) = (unit(x, 0.0, 0.999, 0.0), unit(y, 0.0, 0.999, 0.0));
        self.slice = [x, y, unit(w, 0.001, 1.0, 1.0).min(1.0 - x), unit(h, 0.001, 1.0, 1.0).min(1.0 - y)];
        self.cols = self.cols.clamp(2, MAX_GRID);
        self.rows = self.rows.clamp(2, MAX_GRID);
        if self.points.len() != usize::from(self.cols) * usize::from(self.rows) {
            self.points = grid(self.cols, self.rows);
        }
        for p in &mut self.points {
            *p = [unit(p[0], -REACH, 1.0 + REACH, 0.0), unit(p[1], -REACH, 1.0 + REACH, 0.0)];
        }
        for e in &mut self.edges {
            *e = unit(*e, 0.0, 0.5, 0.0);
        }
        self.curve = unit(self.curve, 1.0, 8.0, 2.0);
        self.gamma = unit(self.gamma, 1.0, 3.0, 2.2);
        self.masks.truncate(MAX_MASKS);
        for m in &mut self.masks {
            let [x, y, w, h] = m.rect;
            m.rect = [unit(x, -1.0, 2.0, 0.0), unit(y, -1.0, 2.0, 0.0), unit(w, 0.0, 3.0, 0.5), unit(h, 0.0, 3.0, 0.5)];
            m.feather = unit(m.feather, 0.0, 0.5, 0.0);
        }
        self
    }
}

/// The blend curve at `x` (0 at the edge, 1 inside): an S-shaped ramp of steepness `p`, then
/// corrected for the display's `gamma` so the light, not the signal, adds up across an overlap
/// (the curve of P. Bourke, "Edge blending using commodity projectors", 2004).
pub fn edge_curve(x: f32, p: f32, gamma: f32) -> f32 {
    let x = if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    let p = if p.is_finite() { p.clamp(0.1, 16.0) } else { 2.0 };
    let s = if x < 0.5 { 0.5 * (2.0 * x).powf(p) } else { 1.0 - 0.5 * (2.0 * (1.0 - x)).powf(p) };
    let g = if gamma.is_finite() { gamma.max(0.1) } else { 1.0 };
    s.clamp(0.0, 1.0).powf(1.0 / g)
}

/// The unit square's point `u`, `v` mapped onto the quadrilateral `q` (top left, top right,
/// bottom right, bottom left) by the perspective transform that takes the square's corners to
/// `q`'s (P. Heckbert, "Fundamentals of Texture Mapping and Image Warping", 1989, §2.2.3). A
/// degenerate quadrilateral falls back to the bilinear blend of its corners.
pub fn perspective(q: [[f32; 2]; 4], u: f32, v: f32) -> [f32; 2] {
    let [p0, p1, p2, p3] = q.map(|p| [f64::from(p[0]), f64::from(p[1])]);
    let (u, v) = (f64::from(u), f64::from(v));
    let bilinear = || {
        let l = |k: usize| (1.0 - v) * ((1.0 - u) * p0[k] + u * p1[k]) + v * ((1.0 - u) * p3[k] + u * p2[k]);
        [l(0) as f32, l(1) as f32]
    };
    let (dx1, dx2, dx3) = (p1[0] - p2[0], p3[0] - p2[0], p0[0] - p1[0] + p2[0] - p3[0]);
    let (dy1, dy2, dy3) = (p1[1] - p2[1], p3[1] - p2[1], p0[1] - p1[1] + p2[1] - p3[1]);
    let (g, h) = if dx3.abs() < 1.0e-12 && dy3.abs() < 1.0e-12 {
        (0.0, 0.0)
    } else {
        let det = dx1 * dy2 - dx2 * dy1;
        if det.abs() < 1.0e-12 {
            return bilinear();
        }
        ((dx3 * dy2 - dx2 * dy3) / det, (dx1 * dy3 - dx3 * dy1) / det)
    };
    let (a, b, c) = (p1[0] - p0[0] + g * p1[0], p3[0] - p0[0] + h * p3[0], p0[0]);
    let (d, e, f) = (p1[1] - p0[1] + g * p1[1], p3[1] - p0[1] + h * p3[1], p0[1]);
    let w = g * u + h * v + 1.0;
    if w.abs() < 1.0e-9 || !w.is_finite() {
        return bilinear();
    }
    let out = [((a * u + b * v + c) / w) as f32, ((d * u + e * v + f) / w) as f32];
    if out.iter().all(|x| x.is_finite()) { out } else { bilinear() }
}

/// A part of the window painted black (or, inverted, everything but that part).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    #[serde(default)]
    pub shape: MaskShape,
    /// Left, top, width, height on the window, as fractions of it.
    pub rect: [f32; 4],
    /// The soft border, as a fraction of the window.
    #[serde(default)]
    pub feather: f32,
    /// Black outside the shape instead of inside it.
    #[serde(default)]
    pub invert: bool,
}

impl Default for Mask {
    fn default() -> Mask {
        Mask { shape: MaskShape::Rectangle, rect: [0.25, 0.25, 0.5, 0.5], feather: 0.0, invert: false }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskShape {
    #[default]
    Rectangle,
    Ellipse,
}

impl Mask {
    /// The shape's outline on the window (fractions of it), going round once, 32 or 64 points.
    pub fn outline(&self) -> Vec<[f32; 2]> {
        let [x, y, w, h] = self.rect;
        match self.shape {
            MaskShape::Rectangle => {
                // Points along each side, so the feather ring follows the sides closely.
                let corners = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
                let mut v = Vec::with_capacity(32);
                for k in 0..4 {
                    let (a, b) = (corners[k], corners[(k + 1) % 4]);
                    for s in 0..8 {
                        let t = s as f32 / 8.0;
                        v.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
                    }
                }
                v
            }
            MaskShape::Ellipse => (0..64)
                .map(|k| {
                    let a = k as f32 / 64.0 * std::f32::consts::TAU;
                    [x + w * 0.5 * (1.0 + a.cos()), y + h * 0.5 * (1.0 + a.sin())]
                })
                .collect(),
        }
    }

    /// The shape's centre.
    pub fn centre(&self) -> [f32; 2] {
        let [x, y, w, h] = self.rect;
        [x + w * 0.5, y + h * 0.5]
    }
}

/// Every output held to its bounds, at most [`MAX_OUTPUTS`], names unique (a repeated name gets
/// a number).
pub fn sanitized(outputs: Vec<Output>) -> Vec<Output> {
    let mut kept: Vec<Output> = Vec::new();
    for o in outputs.into_iter().take(MAX_OUTPUTS).map(Output::sanitized) {
        let base = if o.name.is_empty() { "Output".to_string() } else { o.name.clone() };
        let mut name = base.clone();
        let mut n = 2;
        while kept.iter().any(|k| k.name == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        kept.push(Output { name, ..o });
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1.0e-4 && (a[1] - b[1]).abs() < 1.0e-4
    }

    #[test]
    fn a_corner_pin_puts_the_corners_on_its_points_and_keeps_straight_lines_straight() {
        let mut m = Mapping::default();
        m.points = vec![[0.1, 0.2], [0.8, 0.0], [0.0, 1.0], [1.0, 0.7]];
        for (u, v, k) in [(0.0, 0.0, 0), (1.0, 0.0, 1), (0.0, 1.0, 2), (1.0, 1.0, 3)] {
            assert!(close(m.warp(u, v), m.points[k]), "corner {k}");
        }
        // three points on one line of the picture stay on one line (perspective, not bilinear)
        let (a, b, c) = (m.warp(0.0, 0.0), m.warp(0.5, 0.5), m.warp(1.0, 1.0));
        let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        assert!(cross.abs() < 1.0e-4, "the diagonal stays straight: {cross}");
    }

    #[test]
    fn a_plain_mapping_leaves_the_picture_where_it_is() {
        let m = Mapping::default();
        for (u, v) in [(0.0, 0.0), (0.3, 0.7), (1.0, 1.0)] {
            assert!(close(m.warp(u, v), [u, v]));
            assert!((m.blend(u, v) - 1.0).abs() < 1.0e-6);
        }
        let back = m.with_grid(5, 4).with_grid(2, 2);
        assert!(back.points.iter().zip(&m.points).all(|(a, b)| close(*a, *b)), "a finer grid and back is the same picture");
    }

    #[test]
    fn a_finer_grid_keeps_the_warp_and_a_moved_point_bends_only_its_own_cells() {
        let mut m = Mapping::default();
        m.points[3] = [0.9, 0.8];
        let g = m.with_grid(5, 5);
        for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            assert!(close(g.warp(u, v), m.warp(u, v)), "the corners stay put");
        }
        let mut h = g.clone();
        h.points[0] = [0.1, 0.1];
        assert!(!close(h.warp(0.05, 0.05), g.warp(0.05, 0.05)), "a point near the moved one moves");
        assert!(close(h.warp(0.9, 0.9), g.warp(0.9, 0.9)), "a point far from it stays");
    }

    #[test]
    fn soft_edges_fade_to_black_at_the_edge_and_two_overlaps_add_up_to_one() {
        let mut left = Mapping { edges: [0.0, 0.2, 0.0, 0.0], gamma: 1.0, ..Mapping::default() };
        let right = Mapping { edges: [0.2, 0.0, 0.0, 0.0], gamma: 1.0, ..Mapping::default() };
        assert!(left.blend(1.0, 0.5) < 1.0e-6 && (left.blend(0.5, 0.5) - 1.0).abs() < 1.0e-6);
        // the overlap: the left picture's u in 0.8..1 lies over the right one's 0..0.2
        for k in 0..=10 {
            let t = k as f32 / 10.0 * 0.2;
            let sum = left.blend(0.8 + t, 0.5) + right.blend(t, 0.5);
            assert!((sum - 1.0).abs() < 1.0e-3, "{t}: {sum}");
        }
        // gamma correction lifts the signal in the overlap
        left.gamma = 2.2;
        assert!(left.blend(0.9, 0.5) > right.blend(0.1, 0.5));
    }

    #[test]
    fn hostile_mappings_are_held_to_their_bounds() {
        let m = Mapping {
            slice: [f32::NAN, 2.0, -1.0, f32::INFINITY],
            cols: 200,
            rows: 0,
            points: vec![[f32::NAN, 1.0e30]; 3],
            edges: [9.0, -1.0, f32::NAN, 0.25],
            curve: f32::NAN,
            gamma: 0.0,
            masks: vec![Mask { rect: [f32::NAN, 9.0, -3.0, 1.0e9], feather: 7.0, ..Mask::default() }; 400],
        }
        .sanitized();
        assert!(m.cols <= MAX_GRID && m.rows >= 2);
        assert_eq!(m.points.len(), usize::from(m.cols) * usize::from(m.rows));
        assert!(m.slice.iter().all(|x| x.is_finite()) && m.slice[0] + m.slice[2] <= 1.0 + 1.0e-6 && m.slice[1] + m.slice[3] <= 1.0 + 1.0e-6);
        assert!(m.edges.iter().all(|e| (0.0..=0.5).contains(e)));
        assert!(m.masks.len() <= MAX_MASKS && m.masks.iter().all(|k| k.rect.iter().all(|x| x.is_finite()) && k.feather <= 0.5));
        for (u, v) in [(0.0, 0.0), (0.5, 0.5), (f32::NAN, 2.0)] {
            assert!(m.warp(u, v).iter().all(|x| x.is_finite()));
            assert!(m.blend(u, v).is_finite());
        }
        // a collapsed corner pin gives finite points, not a division by zero
        let c = Mapping { points: vec![[0.5, 0.5]; 4], ..Mapping::default() };
        assert!(c.warp(0.3, 0.3).iter().all(|x| x.is_finite()));
    }

    #[test]
    fn outputs_are_capped_and_their_names_unique() {
        let many: Vec<Output> = (0..40).map(|_| Output { display: 200, ..Output::new("Wall", 0) }).collect();
        let s = sanitized(many);
        assert_eq!(s.len(), MAX_OUTPUTS);
        assert!(s.iter().all(|o| o.display < MAX_DISPLAYS));
        let mut names: Vec<&str> = s.iter().map(|o| o.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), MAX_OUTPUTS);
    }

    #[test]
    fn a_sparse_output_reads_with_its_defaults() {
        let o: Output = serde_json::from_str(r#"{"name":"Left"}"#).unwrap();
        assert_eq!(o.source, OutputSource::Main);
        assert!(o.mapping.is_plain() && !o.enabled);
        let n: Output = serde_json::from_str(r#"{"name":"P","source":{"kind":"node","node":7,"port":1},"mapping":{"edges":[0,0.1,0,0]}}"#).unwrap();
        assert_eq!(n.source, OutputSource::Node { node: NodeId(7), port: 1 });
        assert_eq!(n.mapping.sanitized().points.len(), 4);
    }
}
