//! Shape and pattern generators on the render clock: signed-distance shapes (circle, rectangle,
//! rounded rectangle, ring, polygon, star) for the Shape node, and repeating patterns (grid,
//! checker, stripes, rings, dots) for the Pattern node, each edge smoothed over about a pixel.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, pv, set, side};

/// The Shape node's kinds, in its Kind choice's order.
pub(crate) const SHAPE_KINDS: &[&str] = &["Circle", "Rectangle", "Rounded rectangle", "Ring", "Polygon", "Star"];
const PATTERNS: &[&str] = &["Grid", "Checker", "Stripes", "Rings", "Dots"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "texture.pattern",
            "Pattern",
            place,
            "A repeating pattern: grid lines, a checkerboard, stripes, rings or dots, turned, scrolled and drawn between two colours with smooth edges.",
            pattern,
        )
        .i("x", K::Control)
        .i("y", K::Control)
        .i("rotate", K::Control)
        .o("out", K::Texture)
        .c("kind", "Kind", 1, PATTERNS)
        .plog("count", "Repeats", 8.0, 0.25, 512.0)
        .p("line", "Line width", 0.5, 0.0, 1.0)
        .p("rotate", "Rotate (°)", 0.0, -3600.0, 3600.0)
        .p("x", "Move X", 0.0, -1.0e4, 1.0e4)
        .p("y", "Move Y", 0.0, -1.0e4, 1.0e4)
        .p("speed_x", "Scroll X (per s)", 0.0, -100.0, 100.0)
        .p("speed_y", "Scroll Y (per s)", 0.0, -100.0, 100.0)
        .p("soft", "Edge softness (px)", 1.0, 0.0, 64.0)
        .p("r0", "Back red", 0.05, 0.0, 1.0)
        .p("g0", "Back green", 0.05, 0.0, 1.0)
        .p("b0", "Back blue", 0.08, 0.0, 1.0)
        .p("r1", "Front red", 0.95, 0.0, 1.0)
        .p("g1", "Front green", 0.95, 0.0, 1.0)
        .p("b1", "Front blue", 0.95, 0.0, 1.0)
        .size(),
    );
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A finite number held to `±limit`; anything else is 0.
fn held(v: f64, limit: f32) -> f32 {
    let v = v as f32;
    if v.is_finite() { v.clamp(-limit, limit) } else { 0.0 }
}

/// The signed distance from `(x, y)` (shape units, centred) to a shape of `kind` with outer
/// radius `r`: negative inside. `inner` is the ring's or star's inner radius as a fraction of `r`,
/// `corner` the rounded rectangle's corner radius as a fraction of `r`, `sides` the polygon's or
/// star's points.
pub(crate) fn shape_distance(kind: usize, x: f32, y: f32, r: f32, inner: f32, corner: f32, sides: usize) -> f32 {
    let len = (x * x + y * y).sqrt();
    match kind {
        0 => len - r,
        1 | 2 => {
            let corner = if corner.is_finite() { corner.clamp(0.0, 1.0) } else { 0.0 };
            let round = if kind == 2 { corner * r } else { 0.0 };
            let (qx, qy) = (x.abs() - (r - round), y.abs() - (r - round));
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            outside + qx.max(qy).min(0.0) - round
        }
        3 => {
            let inner = if inner.is_finite() { inner.clamp(0.0, 1.0) } else { 0.5 };
            let ri = r * inner;
            (len - (r + ri) * 0.5).abs() - (r - ri) * 0.5
        }
        _ => {
            let n = sides.clamp(3, 64) as f32;
            let sector = TAU / n;
            // the polygon is the star whose valleys sit on its edges' midpoints
            let valley = if kind == 4 {
                (PI / n).cos()
            } else if inner.is_finite() {
                inner.clamp(0.01, 1.0)
            } else {
                0.5
            };
            star_distance(x, y, r, r * valley, sector)
        }
    }
}

/// The signed distance to a star with points at radius `outer` (one on +x) and valleys at
/// radius `valley`, one point per `sector` radians: fold the point into half a sector and
/// measure to the edge from a point to its valley.
fn star_distance(x: f32, y: f32, outer: f32, valley: f32, sector: f32) -> f32 {
    let len = (x * x + y * y).sqrt();
    let mut a = y.atan2(x).rem_euclid(sector);
    if a > sector * 0.5 {
        a = sector - a;
    }
    let (px, py) = (len * a.cos(), len * a.sin());
    let (ax, ay) = (outer, 0.0);
    let (bx, by) = (valley * (sector * 0.5).cos(), valley * (sector * 0.5).sin());
    let (ex, ey) = (bx - ax, by - ay);
    let t = (((px - ax) * ex + (py - ay) * ey) / (ex * ex + ey * ey).max(1e-12)).clamp(0.0, 1.0);
    let (dx, dy) = (px - (ax + ex * t), py - (ay + ey * t));
    let dist = (dx * dx + dy * dy).sqrt();
    // the origin is inside: the side of the edge it lies on is the inside
    let cross = |qx: f32, qy: f32| ex * (qy - ay) - ey * (qx - ax);
    if cross(px, py) * cross(0.0, 0.0) >= 0.0 { -dist } else { dist }
}

/// How much of the front colour the pattern of `kind` shows at cell coordinates `(u, v)`, with
/// edges smoothed over `aa` cells. `width` is the line, stripe or dot size as a fraction of a cell.
pub(crate) fn pattern_cover(kind: usize, u: f32, v: f32, width: f32, aa: f32) -> f32 {
    let aa = aa.max(1e-6);
    // distance to the nearest whole number, 0..0.5
    let edge = |t: f32| {
        let f = t - t.floor();
        f.min(1.0 - f)
    };
    let cover = |d: f32| (0.5 - d / aa).clamp(0.0, 1.0);
    match kind {
        0 => cover(edge(u).min(edge(v)) - width * 0.5),
        1 => {
            let parity = if (u.floor() + v.floor()).rem_euclid(2.0) >= 1.0 { 1.0 } else { 0.0 };
            // blend to grey at a border so the squares' edges do not shimmer
            let near = (edge(u).min(edge(v)) / aa).clamp(0.0, 1.0);
            lerp(0.5, parity, near)
        }
        2 => cover(edge(u - 0.5) - width * 0.5),
        3 => cover(edge((u * u + v * v).sqrt() - 0.5) - width * 0.5),
        _ => {
            let (cu, cv) = (u - u.floor() - 0.5, v - v.floor() - 0.5);
            cover((cu * cu + cv * cv).sqrt() - width * 0.5)
        }
    }
}

struct Pattern;

fn pattern(_: &Setup) -> Box<dyn Processor> {
    Box::new(Pattern)
}

impl Processor for Pattern {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 15)), side(pv(p, 16)));
        let kind = count(pv(p, 0), PATTERNS.len() - 1);
        let repeats = held(pv(p, 1), 512.0).max(0.25);
        let width = held(pv(p, 2), 1.0).clamp(0.0, 1.0);
        let turn = held(ctl(i, 2, pv(p, 3)), 3600.0).to_radians();
        let time = if cx.time.is_finite() { cx.time.clamp(0.0, 1.0e7) } else { 0.0 };
        let scroll = |speed: f64| held((time * speed) % 4096.0, 4096.0);
        let mx = held(ctl(i, 0, pv(p, 4)), 1.0e4) + scroll(pv(p, 6));
        let my = held(ctl(i, 1, pv(p, 5)), 1.0e4) + scroll(pv(p, 7));
        let (fw, fh) = (w as f32, h as f32);
        let short = fw.min(fh);
        // one pixel in cells, times the softness
        let aa = held(pv(p, 8), 64.0).max(0.0) * repeats / short + 1e-4;
        let back = [pv(p, 9) as f32, pv(p, 10) as f32, pv(p, 11) as f32];
        let front = [pv(p, 12) as f32, pv(p, 13) as f32, pv(p, 14) as f32];
        let (s, c) = turn.sin_cos();
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            // centred, in units of the shorter side, so cells stay square
            let x = ((k % w as usize) as f32 + 0.5 - fw * 0.5) / short;
            let y = ((k / w as usize) as f32 + 0.5 - fh * 0.5) / short;
            let (rx, ry) = (x * c + y * s, -x * s + y * c);
            let t = pattern_cover(kind, rx * repeats + mx, ry * repeats + my, width, aa);
            *px = [lerp(back[0], front[0], t), lerp(back[1], front[1], t), lerp(back[2], front[2], t), 1.0];
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The share of a 2×2 square around the origin a shape covers, by sampling.
    fn area(kind: usize, inner: f32, corner: f32, sides: usize) -> f32 {
        let n = 200;
        let mut inside = 0;
        for j in 0..n {
            for k in 0..n {
                let (x, y) = (k as f32 / n as f32 * 2.0 - 1.0, j as f32 / n as f32 * 2.0 - 1.0);
                if shape_distance(kind, x, y, 0.8, inner, corner, sides) < 0.0 {
                    inside += 1;
                }
            }
        }
        inside as f32 / (n * n) as f32
    }

    #[test]
    fn shapes_cover_what_their_geometry_says() {
        let circle = area(0, 0.5, 0.2, 5);
        let square = area(1, 0.5, 0.2, 5);
        let rounded = area(2, 0.5, 0.5, 5);
        let ring = area(3, 0.5, 0.2, 5);
        assert!((circle - PI * 0.16).abs() < 0.02, "circle {circle}");
        assert!((square - 0.64).abs() < 0.02, "square {square}");
        assert!(rounded < square && rounded > circle, "rounded {rounded}");
        assert!((ring - circle * 0.75).abs() < 0.02, "ring {ring}");
        // more sides come closer to the circle from inside; a star is thinner than its polygon
        let (tri, hex, many) = (area(4, 0.5, 0.0, 3), area(4, 0.5, 0.0, 6), area(4, 0.5, 0.0, 48));
        assert!(tri < hex && hex < many && many <= circle + 0.005, "{tri} {hex} {many}");
        assert!(area(5, 0.4, 0.0, 5) < area(4, 0.5, 0.0, 5));
        assert!(area(5, 0.4, 0.0, 5) < area(5, 0.7, 0.0, 5), "a fatter star covers more");
    }

    #[test]
    fn distances_are_signed_and_hostile_values_stay_finite() {
        for kind in 0..SHAPE_KINDS.len() {
            assert!(shape_distance(kind, 0.95, 0.95, 0.5, 0.5, 0.2, 5) > 0.0, "{kind}: a far corner is outside");
            for v in [f32::NAN, f32::INFINITY, -1.0e30] {
                let d = shape_distance(kind, 0.1, 0.0, 0.5, v, v, usize::MAX);
                assert!(d.is_finite(), "{kind} at {v}");
            }
        }
        assert!(shape_distance(3, 0.0, 0.0, 0.5, 0.5, 0.0, 5) > 0.0, "a ring's middle is a hole");
        assert!(shape_distance(5, 0.1, 0.0, 0.5, 0.5, 0.0, 5) < 0.0, "a star's middle is filled");
    }

    #[test]
    fn patterns_cover_their_share_of_a_cell() {
        let mean = |kind: usize, width: f32| {
            let n = 100;
            let mut sum = 0.0;
            for j in 0..n {
                for k in 0..n {
                    sum += pattern_cover(kind, k as f32 * 0.037, j as f32 * 0.041, width, 0.01);
                }
            }
            sum / (n * n) as f32
        };
        assert!((mean(1, 0.0) - 0.5).abs() < 0.05, "a checkerboard is half and half");
        assert!((mean(2, 0.3) - 0.3).abs() < 0.05, "stripes cover their width");
        assert!(mean(0, 0.1) < mean(0, 0.3), "wider grid lines cover more");
        assert!((mean(4, 0.5) - PI * 0.0625).abs() < 0.05, "dots cover their circle");
        assert!(mean(3, 0.5) > 0.3 && mean(3, 0.5) < 0.7, "rings");
    }

    #[test]
    fn a_pattern_turns_scrolls_and_keeps_its_colours() {
        let d = crate::def("texture.pattern").unwrap();
        let run = |set: &[(&str, f64)], time: f64| {
            let p = d.resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).chain([("width".into(), 48.0), ("height".into(), 32.0)]).collect());
            let mut n = pattern(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            let mut o = vec![Value::None];
            n.process(&Cx::at(time, 1.0 / 60.0, 0), &p, &[], &mut o);
            o[0].texture().unwrap().px.clone()
        };
        let base = run(&[("kind", 2.0)], 0.0);
        assert!(base.iter().all(|q| (0.05..=0.95).contains(&q[0])));
        assert_ne!(base, run(&[("kind", 2.0), ("rotate", 45.0)], 0.0));
        assert_eq!(base, run(&[("kind", 2.0)], 3.0), "nothing moves without a scroll speed");
        assert_ne!(base, run(&[("kind", 2.0), ("speed_x", 0.3)], 1.0));
    }
}
