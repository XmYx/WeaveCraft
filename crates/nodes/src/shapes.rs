//! 2D vector paths for mapping and generative pictures. A path travels on a geometry wire as its
//! points in order (z = 0, the frame spanning -1..1 with y up); Shape Path makes polygons, stars,
//! circles, spirals and lines, Path Resample spaces points evenly and finds the point a fraction of
//! the way along, and Draw Path strokes and fills a path into a texture.

use std::f32::consts::TAU;
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Points, Processor, Setup, Value, count, ctl, input, pv, set, side};

/// The most points one path is made or resampled with.
pub const MAX_PATH: usize = 4096;
/// The most segments Draw Path strokes, so a hostile path cannot stall the render clock.
const MAX_STROKE: usize = 1024;

const SHAPES: &[&str] = &["Polygon", "Star", "Circle", "Spiral", "Line"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Geometry, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new("geometry.path", "Shape Path", place(), "A 2D path: a polygon, star, circle, spiral or line, as points in order.", shape_path)
            .i("turn", K::Control)
            .o("path", K::Geometry)
            .c("shape", "Shape", 0, SHAPES)
            .p("sides", "Sides or points", 5.0, 2.0, 64.0)
            .p("radius", "Radius", 0.6, 0.0, 2.0)
            .p("inner", "Inner radius (star)", 0.5, 0.0, 1.0)
            .p("turns", "Turns (spiral)", 3.0, 0.5, 32.0)
            .p("resolution", "Points (circle, spiral)", 128.0, 8.0, 4096.0)
            .p("rotation", "Rotation (turns)", 0.0, -1.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "geometry.path_resample",
            "Path Resample",
            place(),
            "Spaces a path's points evenly, optionally trimmed, and gives the point a fraction of the way along.",
            resample,
        )
        .i("path", K::Geometry)
        .i("at", K::Control)
        .o("path", K::Geometry)
        .o("x", K::Control)
        .o("y", K::Control)
        .p("points", "Points", 64.0, 2.0, 4096.0)
        .c("closed", "Closed", 1, &["Open", "Closed"])
        .p("start", "Trim start", 0.0, 0.0, 1.0)
        .p("end", "Trim end", 1.0, 0.0, 1.0)
        .p("at", "Point at", 0.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "geometry.path_draw",
            "Draw Path",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Strokes and fills a 2D path into a texture.",
            draw,
        )
        .i("path", K::Geometry)
        .o("out", K::Texture)
        .size()
        .p("stroke", "Line width (px)", 3.0, 0.0, 64.0)
        .c("fill", "Fill", 0, &["None", "Even-odd"])
        .c("closed", "Closed", 1, &["Open", "Closed"])
        .p("r", "Red", 1.0, 0.0, 1.0)
        .p("g", "Green", 1.0, 0.0, 1.0)
        .p("b", "Blue", 1.0, 0.0, 1.0),
    );
}

fn path_out(pts: Vec<[f32; 2]>) -> Value {
    let n = pts.len();
    Value::Geometry(Arc::new(Points::new(pts.into_iter().map(|[x, y]| [x, y, 0.0]).collect(), vec![[1.0; 4]; n])))
}

fn path_in(v: &Value) -> Vec<[f32; 2]> {
    v.geometry().map_or_else(Vec::new, |g| g.pos.iter().take(MAX_PATH).filter(|p| p[0].is_finite() && p[1].is_finite()).map(|p| [p[0], p[1]]).collect())
}

/// The points of a shape.
pub fn shape(kind: usize, sides: usize, radius: f32, inner: f32, turns: f32, resolution: usize, rotation: f32) -> Vec<[f32; 2]> {
    let at = |a: f32, r: f32| [r * (a + rotation * TAU).cos(), r * (a + rotation * TAU).sin()];
    let sides = sides.clamp(2, 64);
    let res = resolution.clamp(8, MAX_PATH);
    match kind {
        1 => (0..sides * 2).map(|k| at(k as f32 / (sides * 2) as f32 * TAU + TAU / 4.0, if k % 2 == 0 { radius } else { radius * inner })).collect(),
        2 => (0..res).map(|k| at(k as f32 / res as f32 * TAU, radius)).collect(),
        3 => (0..res)
            .map(|k| {
                let t = k as f32 / (res - 1) as f32;
                at(t * turns * TAU, radius * t)
            })
            .collect(),
        4 => vec![at(TAU / 2.0, radius), at(0.0, radius)],
        _ => (0..sides).map(|k| at(k as f32 / sides as f32 * TAU + TAU / 4.0, radius)).collect(),
    }
}

/// `pts` resampled to `n` evenly spaced points from fraction `start` to `end` of its length.
pub fn resample_path(pts: &[[f32; 2]], closed: bool, n: usize, start: f32, end: f32) -> Vec<[f32; 2]> {
    let mut ring: Vec<[f32; 2]> = pts.to_vec();
    if closed && let Some(first) = pts.first() {
        ring.push(*first);
    }
    let lens: Vec<f32> = ring.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).collect();
    let total: f32 = lens.iter().sum();
    let n = n.clamp(2, MAX_PATH);
    if ring.len() < 2 || total <= 0.0 || !total.is_finite() {
        return ring.first().map_or_else(Vec::new, |p| vec![*p; n]);
    }
    let (a, b) = (start.clamp(0.0, 1.0), end.clamp(0.0, 1.0));
    let mut out = Vec::with_capacity(n);
    let mut seg = 0;
    let mut walked = 0.0;
    for k in 0..n {
        let target = (a + (b - a) * k as f32 / (n - 1) as f32) * total;
        while seg + 1 < lens.len() && walked + lens[seg] < target {
            walked += lens[seg];
            seg += 1;
        }
        if target < walked {
            // trimmed backwards (end before start): walk from the beginning again
            seg = 0;
            walked = 0.0;
            while seg + 1 < lens.len() && walked + lens[seg] < target {
                walked += lens[seg];
                seg += 1;
            }
        }
        let t = if lens[seg] > 0.0 { ((target - walked) / lens[seg]).clamp(0.0, 1.0) } else { 0.0 };
        let (p, q) = (ring[seg], ring[seg + 1]);
        out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
    }
    out
}

struct ShapePath;

fn shape_path(_: &Setup) -> Box<dyn Processor> {
    Box::new(ShapePath)
}

impl Processor for ShapePath {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let rot = (ctl(i, 0, 0.0) + pv(p, 6)) as f32;
        let pts = shape(
            count(pv(p, 0).round(), 4),
            count(pv(p, 1), 64),
            pv(p, 2) as f32,
            pv(p, 3) as f32,
            pv(p, 4) as f32,
            count(pv(p, 5), MAX_PATH),
            if rot.is_finite() { rot } else { 0.0 },
        );
        set(o, 0, path_out(pts));
    }
}

struct Resample;

fn resample(_: &Setup) -> Box<dyn Processor> {
    Box::new(Resample)
}

impl Processor for Resample {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let pts = path_in(input(i, 0));
        let closed = pv(p, 1) >= 0.5;
        let out = resample_path(&pts, closed, count(pv(p, 0), MAX_PATH), pv(p, 2) as f32, pv(p, 3) as f32);
        let at = ctl(i, 1, pv(p, 4)).clamp(0.0, 1.0) as f32;
        let point = resample_path(&pts, closed, 2, at, at).first().copied().unwrap_or([0.0, 0.0]);
        set(o, 0, path_out(out));
        set(o, 1, Value::Control(f64::from(point[0])));
        set(o, 2, Value::Control(f64::from(point[1])));
    }
}

struct Draw;

fn draw(_: &Setup) -> Box<dyn Processor> {
    Box::new(Draw)
}

/// The path in pixel coordinates of a `w` × `h` texture.
fn to_px(pts: &[[f32; 2]], w: u32, h: u32) -> Vec<[f32; 2]> {
    pts.iter().map(|p| [(p[0] * 0.5 + 0.5) * w as f32, (0.5 - p[1] * 0.5) * h as f32]).collect()
}

/// Draws `pts` (in the -1..1 frame) into `img`.
pub fn draw_path(img: &mut Image, pts: &[[f32; 2]], closed: bool, stroke: f32, fill: bool, c: [f32; 3]) {
    draw_rings(img, &[pts], closed, stroke, fill, c);
}

/// Draws several rings of one path (a shape with holes, separate pieces): each is stroked, and
/// the fill is even-odd over all of them.
pub fn draw_rings(img: &mut Image, rings: &[&[[f32; 2]]], closed: bool, stroke: f32, fill: bool, c: [f32; 3]) {
    let (w, h) = (img.width, img.height);
    let mut edges: Vec<([f32; 2], [f32; 2])> = Vec::new();
    for pts in rings {
        let px = to_px(pts, w, h);
        edges.extend(px.windows(2).map(|s| (s[0], s[1])));
        if (closed || fill)
            && px.len() > 2
            && let (Some(a), Some(b)) = (px.last(), px.first())
        {
            edges.push((*a, *b));
        }
    }
    let paint = |img: &mut Image, x: u32, y: u32, cover: f32| {
        if let Some(d) = img.px.get_mut(y as usize * w as usize + x as usize) {
            let a = cover.clamp(0.0, 1.0);
            for (k, ch) in c.iter().enumerate() {
                d[k] = d[k] * (1.0 - a) + ch * a;
            }
            d[3] = d[3].max(a);
        }
    };
    if fill && edges.len() > 2 {
        for y in 0..h {
            let cy = y as f32 + 0.5;
            let mut xs: Vec<f32> =
                edges.iter().filter(|(a, b)| (a[1] <= cy) != (b[1] <= cy)).map(|(a, b)| a[0] + (cy - a[1]) / (b[1] - a[1]) * (b[0] - a[0])).collect();
            xs.sort_by(f32::total_cmp);
            for pair in xs.chunks(2) {
                if let [x0, x1] = pair {
                    let (from, to) = (x0.max(0.0).round() as u32, x1.min(w as f32).round() as u32);
                    for x in from..to.min(w) {
                        paint(img, x, y, 1.0);
                    }
                }
            }
        }
    }
    let r = stroke / 2.0;
    if r > 0.0 {
        for (a, b) in edges.iter().take(MAX_STROKE) {
            let x0 = (a[0].min(b[0]) - r - 1.0).floor().max(0.0) as u32;
            let x1 = (a[0].max(b[0]) + r + 1.0).ceil().clamp(0.0, w as f32) as u32;
            let y0 = (a[1].min(b[1]) - r - 1.0).floor().max(0.0) as u32;
            let y1 = (a[1].max(b[1]) + r + 1.0).ceil().clamp(0.0, h as f32) as u32;
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len2 = (dx * dx + dy * dy).max(1.0e-12);
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px_, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let t = (((px_ - a[0]) * dx + (py - a[1]) * dy) / len2).clamp(0.0, 1.0);
                    let d = ((px_ - a[0] - t * dx).powi(2) + (py - a[1] - t * dy).powi(2)).sqrt();
                    // a pixel-wide soft edge
                    paint(img, x, y, r + 0.5 - d);
                }
            }
        }
    }
}

impl Processor for Draw {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut img = Image::new(side(pv(p, 0)), side(pv(p, 1)));
        // a path of several rings (from Path Curve or Path Boolean) draws each ring
        let rings = crate::paths::rings_in(input(i, 0));
        let refs: Vec<&[[f32; 2]]> = rings.iter().map(Vec::as_slice).collect();
        let c = [pv(p, 5) as f32, pv(p, 6) as f32, pv(p, 7) as f32];
        draw_rings(&mut img, &refs, pv(p, 4) >= 0.5, pv(p, 2).clamp(0.0, 64.0) as f32, pv(p, 3) >= 0.5, c);
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_have_their_points() {
        assert_eq!(shape(0, 6, 1.0, 0.5, 1.0, 64, 0.0).len(), 6);
        let star = shape(1, 5, 1.0, 0.4, 1.0, 64, 0.0);
        assert_eq!(star.len(), 10);
        let r: Vec<f32> = star.iter().map(|p| (p[0] * p[0] + p[1] * p[1]).sqrt()).collect();
        assert!(r[0] > r[1] && (r[1] - 0.4).abs() < 1.0e-4);
        // a spiral widens as it turns
        let s = shape(3, 2, 1.0, 0.0, 3.0, 200, 0.0);
        assert!((s[199][0].hypot(s[199][1])) > s[50][0].hypot(s[50][1]));
    }

    #[test]
    fn resampling_spaces_points_evenly_and_trims() {
        let square = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let r = resample_path(&square, true, 9, 0.0, 1.0);
        let steps: Vec<f32> = r.windows(2).map(|w| (w[1][0] - w[0][0]).abs() + (w[1][1] - w[0][1]).abs()).collect();
        assert!(steps.iter().all(|s| (s - 0.5).abs() < 1.0e-4), "{steps:?}");
        assert_eq!(r[8], [0.0, 0.0]);
        let half = resample_path(&square, true, 2, 0.5, 0.5);
        assert_eq!(half[0], [1.0, 1.0]);
        assert!(resample_path(&[], false, 4, 0.0, 1.0).is_empty());
    }

    #[test]
    fn a_filled_shape_covers_its_inside_only() {
        let mut img = Image::new(64, 64);
        draw_path(&mut img, &shape(0, 4, 0.8, 0.5, 1.0, 8, 0.125), true, 0.0, true, [1.0, 0.0, 0.0]);
        assert_eq!(img.get(32, 32)[0], 1.0);
        assert_eq!(img.get(1, 1)[3], 0.0);
        let mut line = Image::new(64, 64);
        draw_path(&mut line, &[[-1.0, 0.0], [1.0, 0.0]], false, 4.0, false, [1.0, 1.0, 1.0]);
        assert!(line.get(32, 32)[3] > 0.9 && line.get(32, 10)[3] == 0.0);
    }
}
