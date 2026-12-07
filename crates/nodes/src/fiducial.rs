//! `track.fiducial`: finds printed square markers in a frame, to fix a shot's scale and orientation
//! automatically.
//!
//! The markers are WeaveCraft's own: a black border one cell wide around a 4×4 grid of black and
//! white cells (6×6 cells in all), 32 of them, each distinct under rotation and at least three bit
//! flips apart, so one misread cell is still recognised. [`marker_image`] draws one for printing.
//!
//! Detection: threshold against the local mean, group dark pixels into blobs, take each blob's four
//! outermost corners, read the grid through the projective map of the quad and look the bits up.
//! Outputs: one track point per marker (its id is the marker's), the units-per-pixel scale from the
//! known printed size, and the marker's angle in the frame.

use std::sync::{Arc, OnceLock};

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::trackaid::box_blur;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Rng, Setup, TrackPoint, Tracks, Value, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// How many distinct markers there are.
pub const MARKERS: usize = 32;
/// The most blobs one frame is searched for markers in.
const MAX_BLOBS: usize = 4000;
/// The most markers one frame reports.
const MAX_FOUND: usize = 64;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.fiducial",
            "Marker Finder",
            place(),
            "Finds printed square markers; gives each one's centre, the scale from its known size, and its angle.",
            finder,
        )
        .i("in", K::Texture)
        .o("tracks", K::Track)
        .o("scale", K::Control)
        .o("angle", K::Control)
        .o("markers", K::Data)
        .o("corners", K::Track)
        .p("size", "Printed marker size (units)", 0.1, 0.0001, 1000.0)
        .p("min_side", "Smallest marker (px)", 12.0, 6.0, 512.0),
    );
}

/// The 16-bit grid of each marker, row by row, top left first (bit 15).
fn dictionary() -> &'static [u16] {
    static DICT: OnceLock<Vec<u16>> = OnceLock::new();
    DICT.get_or_init(|| {
        let mut rng = Rng::new(0x57_45_41_56_45);
        let mut out: Vec<u16> = Vec::with_capacity(MARKERS);
        let mut guard = 0;
        while out.len() < MARKERS && guard < 1_000_000 {
            guard += 1;
            let c = (rng.next_u64() >> 20) as u16;
            let rots = rotations(c);
            // not (nearly) symmetric under its own rotations
            let own_ok = (1..4).all(|k| hamming(c, rots[k]) >= 3);
            let others_ok = out.iter().all(|&o| rots.iter().all(|&r| hamming(r, o) >= 3));
            if own_ok && others_ok {
                out.push(c);
            }
        }
        out
    })
}

fn hamming(a: u16, b: u16) -> u32 {
    (a ^ b).count_ones()
}

/// The grid and its three quarter turns clockwise.
fn rotations(c: u16) -> [u16; 4] {
    let mut out = [c; 4];
    for k in 1..4 {
        let prev = out[k - 1];
        let mut next = 0u16;
        for r in 0..4 {
            for col in 0..4 {
                if prev >> (15 - (r * 4 + col)) & 1 == 1 {
                    // (r, col) lands at (col, 3 - r)
                    next |= 1 << (15 - (col * 4 + (3 - r)));
                }
            }
        }
        out[k] = next;
    }
    out
}

/// The marker `id` drawn `cell` pixels per cell, with a white margin of one cell, for printing.
pub fn marker_image(id: usize, cell: u32) -> Image {
    let cell = cell.clamp(1, 64);
    let code = dictionary().get(id % MARKERS).copied().unwrap_or(0);
    let side = 8 * cell;
    let mut img = Image::filled(side, side, [1.0, 1.0, 1.0, 1.0]);
    for y in 0..side {
        for x in 0..side {
            let (cx, cy) = ((x / cell) as i64 - 1, (y / cell) as i64 - 1);
            if !(0..6).contains(&cx) || !(0..6).contains(&cy) {
                continue;
            }
            let dark = if cx == 0 || cy == 0 || cx == 5 || cy == 5 { true } else { code >> (15 - ((cy - 1) * 4 + (cx - 1))) & 1 == 1 };
            if dark && let Some(p) = img.px.get_mut((y * side + x) as usize) {
                *p = [0.0, 0.0, 0.0, 1.0];
            }
        }
    }
    img
}

/// One marker found in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub id: u32,
    /// Centre in pixels.
    pub x: f32,
    pub y: f32,
    /// Direction of the marker's top edge, in degrees, 0 pointing right, counted clockwise on screen.
    pub angle: f32,
    /// Mean side length in pixels.
    pub side: f32,
    /// Bits misread, 0 or 1.
    pub flips: u32,
    /// The corners in pixels: the marker's top left, top right, bottom right, bottom left.
    pub corners: [(f32, f32); 4],
}

/// Track ids of marker corners start here: corner `k` of marker `m` is `CORNER_BASE + 4m + k`.
pub const CORNER_BASE: u32 = 900_000_000;

/// The projective map from the unit square to a quad `q` (corners in order top left, top right,
/// bottom right, bottom left).
fn square_to_quad(q: &[(f32, f32); 4]) -> Option<impl Fn(f32, f32) -> (f32, f32) + use<>> {
    let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = *q;
    let (sx, sy) = (x0 - x1 + x2 - x3, y0 - y1 + y2 - y3);
    let (g, h) = if sx == 0.0 && sy == 0.0 {
        (0.0, 0.0)
    } else {
        let (dx1, dx2, dy1, dy2) = (x1 - x2, x3 - x2, y1 - y2, y3 - y2);
        let den = dx1 * dy2 - dx2 * dy1;
        if den.abs() < 1e-9 {
            return None;
        }
        ((sx * dy2 - dx2 * sy) / den, (dx1 * sy - sx * dy1) / den)
    };
    let (a, b, c) = (x1 - x0 + g * x1, x3 - x0 + h * x3, x0);
    let (d, e, f) = (y1 - y0 + g * y1, y3 - y0 + h * y3, y0);
    Some(move |u: f32, v: f32| {
        let w = g * u + h * v + 1.0;
        let w = if w.abs() < 1e-6 { 1e-6 } else { w };
        ((a * u + b * v + c) / w, (d * u + e * v + f) / w)
    })
}

/// The four outermost corners of a blob, clockwise on screen starting anywhere.
fn corners(pixels: &[(i32, i32)]) -> Option<[(f32, f32); 4]> {
    let n = pixels.len() as f32;
    let (cx, cy) = (pixels.iter().map(|p| p.0 as f32).sum::<f32>() / n, pixels.iter().map(|p| p.1 as f32).sum::<f32>() / n);
    let dist = |p: &(i32, i32), q: (f32, f32)| (p.0 as f32 - q.0).powi(2) + (p.1 as f32 - q.1).powi(2);
    let c1 = pixels.iter().max_by(|a, b| dist(a, (cx, cy)).total_cmp(&dist(b, (cx, cy))))?;
    let p1 = (c1.0 as f32, c1.1 as f32);
    let c3 = pixels.iter().max_by(|a, b| dist(a, p1).total_cmp(&dist(b, p1)))?;
    let p3 = (c3.0 as f32, c3.1 as f32);
    let (dx, dy) = (p3.0 - p1.0, p3.1 - p1.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 4.0 {
        return None;
    }
    // signed distance from the diagonal: the farthest on each side are the other two corners
    let side = |p: &(i32, i32)| ((p.0 as f32 - p1.0) * dy - (p.1 as f32 - p1.1) * dx) / len;
    let c2 = pixels.iter().max_by(|a, b| side(a).total_cmp(&side(b)))?;
    let c4 = pixels.iter().min_by(|a, b| side(a).total_cmp(&side(b)))?;
    let mut q = [p1, (c2.0 as f32, c2.1 as f32), p3, (c4.0 as f32, c4.1 as f32)];
    // atan2 grows clockwise on screen (y points down), the order the unit square uses
    q.sort_by(|a, b| (a.1 - cy).atan2(a.0 - cx).total_cmp(&(b.1 - cy).atan2(b.0 - cx)));
    Some(q)
}

/// Reads the marker inside quad `q`: its id, the bits misread and which corner is its top left.
fn decode(img: &Image, q: &[(f32, f32); 4]) -> Option<(u32, u32, usize)> {
    let map = square_to_quad(q)?;
    let at = |cx: f32, cy: f32| {
        let (x, y) = map(cx / 6.0, cy / 6.0);
        img.luma(x.round() as i64, y.round() as i64)
    };
    // border cells are dark, the paper just outside the quad is light
    let mut dark = 0.0;
    for k in 0..6 {
        let c = k as f32 + 0.5;
        dark += at(c, 0.5) + at(c, 5.5) + at(0.5, c) + at(5.5, c);
    }
    dark /= 24.0;
    let light = (at(3.0, -0.4) + at(3.0, 6.4) + at(-0.4, 3.0) + at(6.4, 3.0)) / 4.0;
    if light - dark < 0.1 {
        return None;
    }
    let thr = (dark + light) / 2.0;
    for k in 0..6 {
        let c = k as f32 + 0.5;
        if at(c, 0.5) > thr || at(c, 5.5) > thr || at(0.5, c) > thr || at(5.5, c) > thr {
            return None;
        }
    }
    let mut bits = 0u16;
    for r in 0..4 {
        for c in 0..4 {
            if at(c as f32 + 1.5, r as f32 + 1.5) < thr {
                bits |= 1 << (15 - (r * 4 + c));
            }
        }
    }
    // the grid may be read from any corner: rotate the reading until it matches
    let mut best: Option<(u32, u32, usize)> = None;
    for (id, code) in dictionary().iter().enumerate() {
        for (rot, r) in rotations(*code).iter().enumerate() {
            let d = hamming(bits, *r);
            if d <= 1 && best.is_none_or(|b| d < b.1) {
                best = Some((id as u32, d, rot));
            }
        }
    }
    best
}

/// Every marker in `img`.
pub fn find_markers(img: &Image, min_side: f32) -> Vec<Found> {
    let (w, h) = (img.width as usize, img.height as usize);
    if w < 16 || h < 16 {
        return Vec::new();
    }
    let radius = (w.min(h) / 12).clamp(4, 40);
    let blur = box_blur(img, radius);
    let dark: Vec<bool> = img
        .px
        .iter()
        .zip(&blur)
        .map(|(p, b)| {
            let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
            let m = 0.2126 * b[0] + 0.7152 * b[1] + 0.0722 * b[2];
            l < m - 0.06
        })
        .collect();
    let mut seen = vec![false; w * h];
    let mut out: Vec<Found> = Vec::new();
    let mut blobs = 0;
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !dark.get(start).copied().unwrap_or(false) || seen.get(start).copied().unwrap_or(true) {
            continue;
        }
        blobs += 1;
        if blobs > MAX_BLOBS || out.len() >= MAX_FOUND {
            break;
        }
        let mut pixels: Vec<(i32, i32)> = Vec::new();
        stack.push(start);
        if let Some(s) = seen.get_mut(start) {
            *s = true;
        }
        while let Some(k) = stack.pop() {
            let (x, y) = (k % w, k / w);
            pixels.push((x as i32, y as i32));
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx < w && ny < h {
                    let n = ny * w + nx;
                    if dark.get(n).copied().unwrap_or(false) && !seen.get(n).copied().unwrap_or(true) {
                        if let Some(s) = seen.get_mut(n) {
                            *s = true;
                        }
                        stack.push(n);
                    }
                }
            }
        }
        if pixels.len() < (min_side * min_side * 0.3) as usize || pixels.len() > w * h * 6 / 10 {
            continue;
        }
        let Some(q) = corners(&pixels) else { continue };
        let side_of = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        let side = (side_of(q[0], q[1]) + side_of(q[1], q[2]) + side_of(q[2], q[3]) + side_of(q[3], q[0])) / 4.0;
        if side < min_side {
            continue;
        }
        let Some((id, flips, rot)) = decode(img, &q) else { continue };
        // the decoded rotation says which quad corner is the marker's top left
        let q = [q[rot % 4], q[(rot + 1) % 4], q[(rot + 2) % 4], q[(rot + 3) % 4]];
        let (cx, cy) = (q.iter().map(|p| p.0).sum::<f32>() / 4.0, q.iter().map(|p| p.1).sum::<f32>() / 4.0);
        let angle = (q[1].1 - q[0].1).atan2(q[1].0 - q[0].0).to_degrees();
        out.push(Found { id, x: cx, y: cy, angle, side, flips, corners: q });
    }
    out
}

struct Finder;

fn finder(_: &Setup) -> Box<dyn Processor> {
    Box::new(Finder)
}

impl Processor for Finder {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let found = find_markers(img, pv(p, 1) as f32);
        let (w, h) = (img.width as f32, img.height as f32);
        let points = found.iter().map(|f| TrackPoint { id: f.id, x: f.x / w, y: f.y / h, score: 1.0 - 0.25 * f.flips as f32 }).collect();
        set(o, 0, Value::Track(Arc::new(Tracks { points })));
        // the largest marker fixes the scale: the printed size over its side in pixels
        let big = found.iter().max_by(|a, b| a.side.total_cmp(&b.side));
        set(o, 1, Value::Control(big.map_or(0.0, |f| pv(p, 0) / f64::from(f.side))));
        set(o, 2, Value::Control(big.map_or(0.0, |f| f64::from(f.angle))));
        let mut text = String::from("[");
        for (k, f) in found.iter().enumerate() {
            if k > 0 {
                text.push(',');
            }
            text.push_str(&format!("{{\"id\":{},\"x\":{:.2},\"y\":{:.2},\"angle\":{:.2},\"side\":{:.2}}}", f.id, f.x, f.y, f.angle, f.side));
        }
        text.push(']');
        set(o, 3, Value::Data(Arc::from(text)));
        // each marker's corners as tracks, for the Camera Solve's markers input
        let corners = found
            .iter()
            .flat_map(|f| {
                f.corners.iter().enumerate().map(move |(k, c)| TrackPoint {
                    id: CORNER_BASE + f.id * 4 + k as u32,
                    x: c.0 / w,
                    y: c.1 / h,
                    score: 1.0 - 0.25 * f.flips as f32,
                })
            })
            .collect();
        set(o, 4, Value::Track(Arc::new(Tracks { points: corners })));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white frame with marker `id` pasted in, turned by `deg` degrees and moved to `(cx, cy)`.
    fn scene(id: usize, size: u32, deg: f32, cx: f32, cy: f32) -> Image {
        let m = marker_image(id, 8);
        let mut img = Image::filled(size, size, [1.0, 1.0, 1.0, 1.0]);
        let (s, c) = deg.to_radians().sin_cos();
        let half = m.width as f32 / 2.0;
        for y in 0..size {
            for x in 0..size {
                let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                let (u, v) = (c * dx + s * dy + half, -s * dx + c * dy + half);
                if (0.0..m.width as f32).contains(&u) && (0.0..m.height as f32).contains(&v) {
                    let p = m.get(u as i64, v as i64);
                    if let Some(d) = img.px.get_mut((y * size + x) as usize) {
                        *d = p;
                    }
                }
            }
        }
        img
    }

    #[test]
    fn the_dictionary_has_every_marker_and_they_differ() {
        let d = dictionary();
        assert_eq!(d.len(), MARKERS);
        for (a, x) in d.iter().enumerate() {
            for y in &d[a + 1..] {
                assert!(rotations(*x).iter().all(|r| hamming(*r, *y) >= 3));
            }
        }
    }

    #[test]
    fn an_upright_marker_is_read() {
        let f = find_markers(&scene(5, 200, 0.0, 100.0, 100.0), 12.0);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].id, 5);
        assert!((f[0].x - 100.0).abs() < 3.0 && (f[0].y - 100.0).abs() < 3.0);
        assert!(f[0].angle.abs() < 3.0, "{}", f[0].angle);
        // six cells of 8 px
        assert!((f[0].side - 48.0).abs() < 4.0, "{}", f[0].side);
    }

    #[test]
    fn a_turned_marker_gives_its_angle_and_the_same_id() {
        for deg in [30.0f32, 90.0, 150.0, -60.0] {
            let f = find_markers(&scene(17, 220, deg, 110.0, 110.0), 12.0);
            assert_eq!(f.len(), 1, "{deg}: {f:?}");
            assert_eq!(f[0].id, 17, "{deg}");
            let mut d = f[0].angle - deg;
            while d > 180.0 {
                d -= 360.0;
            }
            while d < -180.0 {
                d += 360.0;
            }
            assert!(d.abs() < 6.0, "{deg}: got {}", f[0].angle);
        }
    }

    #[test]
    fn a_blank_frame_and_hostile_sizes_find_nothing() {
        assert!(find_markers(&Image::filled(64, 64, [1.0; 4]), 12.0).is_empty());
        assert!(find_markers(&Image::filled(4, 4, [0.0; 4]), 12.0).is_empty());
        assert!(find_markers(&Image::filled(64, 64, [0.0, 0.0, 0.0, 1.0]), 12.0).is_empty());
    }

    #[test]
    fn the_node_reports_scale_from_the_printed_size() {
        let mut n = finder(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None, Value::None, Value::None, Value::None];
        let v = Value::Texture(Arc::new(scene(2, 200, 0.0, 100.0, 100.0)));
        n.process(&Cx::at(0.0, 0.016, 0), &[0.12, 12.0], &[&v], &mut o);
        let scale = o[1].control().unwrap_or(0.0);
        assert!((scale - 0.12 / 48.0).abs() < 0.0003, "{scale}");
        assert!(o[3].text().is_some_and(|t| t.contains("\"id\":2")));
    }
}
