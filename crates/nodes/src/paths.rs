//! 2D paths beyond the shape generators: Path Curve reads a typed path of lines and quadratic
//! and cubic Bézier curves (the editor in the Inspector writes it too) and flattens it to points;
//! Path Boolean combines two closed paths (union, intersection, difference, exclusive or).
//!
//! A result of several closed rings (a shape with a hole, two separate pieces) travels as one
//! geometry value whose points carry a `ring` attribute; Draw Path fills and strokes each ring.
//! The polygon clipper is our own, after the published Greiner–Hormann method, with a tiny shift
//! of the second path when an intersection falls exactly on a corner.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::shapes::MAX_PATH;
use crate::value::Attr;
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, count, input, pv, set};

/// The name of the attribute that numbers each point's ring.
pub const RING: &str = "ring";
/// The longest path text read.
pub const MAX_TEXT: usize = 64 << 10;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Geometry, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "geometry.path_curve",
            "Path Curve",
            place(),
            "A path typed or drawn in the Inspector: moves, lines, quadratic and cubic Bézier curves and closes, flattened to points.",
            make_curve,
        )
        .o("path", K::Geometry)
        .o("closed", K::Control)
        .p("resolution", "Points per curve", 24.0, 2.0, 256.0)
        .p("scale", "Scale", 1.0, 0.0, 10.0)
        .t("path", "Path (M x y, L x y, Q cx cy x y, C c1x c1y c2x c2y x y, Z)", DEFAULT_PATH, true),
    );
    v.push(
        NodeDef::new(
            "geometry.path_boolean",
            "Path Boolean",
            place(),
            "Combines two closed paths: union, intersection, a minus b, or the parts in only one.",
            make_boolean,
        )
        .i("a", K::Geometry)
        .i("b", K::Geometry)
        .o("path", K::Geometry)
        .o("rings", K::Control)
        .c("op", "Operation", 0, OPS),
    );
}

/// The operations Path Boolean offers.
pub const OPS: &[&str] = &["Union", "Intersection", "Difference (a minus b)", "Exclusive or"];

/// A heart, as the example path.
pub const DEFAULT_PATH: &str = "M 0 -0.6 C -0.9 0 -0.6 0.7 0 0.3 C 0.6 0.7 0.9 0 0 -0.6 Z";

/// One command of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move([f32; 2]),
    Line([f32; 2]),
    Quad([f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// Reads path text: `M`, `L`, `Q`, `C` and `Z` with absolute coordinates, numbers separated by
/// spaces or commas. The error names the first thing that is wrong.
pub fn parse_path(text: &str) -> Result<Vec<Seg>, String> {
    if text.len() > MAX_TEXT {
        return Err(format!("the path is longer than {MAX_TEXT} characters"));
    }
    let mut toks = Vec::new();
    let mut num = String::new();
    let flush = |num: &mut String, toks: &mut Vec<Tok>| -> Result<(), String> {
        if !num.is_empty() {
            let v: f32 = num.parse().map_err(|_| format!("`{num}` is not a number"))?;
            if !v.is_finite() {
                return Err(format!("`{num}` is not a finite number"));
            }
            toks.push(Tok::Num(v));
            num.clear();
        }
        Ok(())
    };
    for c in text.chars() {
        match c {
            'M' | 'm' | 'L' | 'l' | 'Q' | 'q' | 'C' | 'c' | 'Z' | 'z' => {
                flush(&mut num, &mut toks)?;
                toks.push(Tok::Cmd(c.to_ascii_uppercase()));
            }
            ' ' | ',' | '\n' | '\t' | '\r' => flush(&mut num, &mut toks)?,
            '-' if !num.is_empty() && !num.ends_with(['e', 'E']) => {
                flush(&mut num, &mut toks)?;
                num.push(c);
            }
            '0'..='9' | '.' | '-' | '+' | 'e' | 'E' => num.push(c),
            other => return Err(format!("`{other}` is not part of a path")),
        }
    }
    flush(&mut num, &mut toks)?;
    let mut segs = Vec::new();
    let mut k = 0;
    let mut cmd = None;
    while k < toks.len() {
        if let Some(Tok::Cmd(c)) = toks.get(k) {
            cmd = Some(*c);
            k += 1;
            if *c == 'Z' {
                segs.push(Seg::Close);
                continue;
            }
        }
        let need = match cmd {
            Some('M' | 'L') => 2,
            Some('Q') => 4,
            Some('C') => 6,
            _ => return Err("a path starts with M".into()),
        };
        let mut n = [0.0f32; 6];
        for slot in n.iter_mut().take(need) {
            match toks.get(k) {
                Some(Tok::Num(v)) => *slot = *v,
                _ => return Err(format!("{} needs {need} numbers", cmd.unwrap_or('?'))),
            }
            k += 1;
        }
        segs.push(match cmd {
            Some('M') => {
                // numbers after a move are lines
                cmd = Some('L');
                Seg::Move([n[0], n[1]])
            }
            Some('L') => Seg::Line([n[0], n[1]]),
            Some('Q') => Seg::Quad([n[0], n[1]], [n[2], n[3]]),
            _ => Seg::Cubic([n[0], n[1]], [n[2], n[3]], [n[4], n[5]]),
        });
        if segs.len() > MAX_PATH {
            return Err(format!("the path has more than {MAX_PATH} parts"));
        }
    }
    if !matches!(segs.first(), None | Some(Seg::Move(_))) {
        return Err("a path starts with M".into());
    }
    Ok(segs)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Cmd(char),
    Num(f32),
}

/// Writes a path back as text (what the editor stores).
pub fn path_text(segs: &[Seg]) -> String {
    let f = |p: [f32; 2]| format!("{} {}", (p[0] * 1000.0).round() / 1000.0, (p[1] * 1000.0).round() / 1000.0);
    segs.iter()
        .map(|s| match s {
            Seg::Move(p) => format!("M {}", f(*p)),
            Seg::Line(p) => format!("L {}", f(*p)),
            Seg::Quad(c, p) => format!("Q {} {}", f(*c), f(*p)),
            Seg::Cubic(a, b, p) => format!("C {} {} {}", f(*a), f(*b), f(*p)),
            Seg::Close => "Z".into(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Flattens a path into rings of points, `per` points per curve; a ring is closed when it ends
/// with `Z`.
pub fn flatten(segs: &[Seg], per: usize) -> Vec<(Vec<[f32; 2]>, bool)> {
    let per = per.clamp(2, 256);
    let mut rings: Vec<(Vec<[f32; 2]>, bool)> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    let mut total = 0usize;
    let lerp = |a: [f32; 2], b: [f32; 2], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    for s in segs {
        if total >= MAX_PATH {
            break;
        }
        let from = cur.last().copied().unwrap_or([0.0, 0.0]);
        match *s {
            Seg::Move(p) => {
                if cur.len() > 1 {
                    rings.push((std::mem::take(&mut cur), false));
                }
                cur.clear();
                cur.push(p);
            }
            Seg::Line(p) => cur.push(p),
            Seg::Quad(c, p) => {
                for k in 1..=per {
                    let t = k as f32 / per as f32;
                    cur.push(lerp(lerp(from, c, t), lerp(c, p, t), t));
                }
            }
            Seg::Cubic(a, b, p) => {
                for k in 1..=per {
                    let t = k as f32 / per as f32;
                    let (ab, bc, cd) = (lerp(from, a, t), lerp(a, b, t), lerp(b, p, t));
                    cur.push(lerp(lerp(ab, bc, t), lerp(bc, cd, t), t));
                }
            }
            Seg::Close => {
                if cur.len() > 2 {
                    // the last point equal to the first is dropped: the ring closes by itself
                    if cur.len() > 3 && cur.first() == cur.last() {
                        cur.pop();
                    }
                    let start = cur.first().copied();
                    rings.push((std::mem::take(&mut cur), true));
                    if let Some(s) = start {
                        cur.push(s);
                    }
                }
            }
        }
        total = rings.iter().map(|r| r.0.len()).sum::<usize>() + cur.len();
    }
    if cur.len() > 1 {
        rings.push((cur, false));
    }
    rings
}

/// Rings as one geometry value, each point tagged with its ring number.
pub fn rings_out(rings: &[Vec<[f32; 2]>]) -> Value {
    let mut pos = Vec::new();
    let mut ring = Vec::new();
    for (k, r) in rings.iter().enumerate() {
        for p in r.iter().take(MAX_PATH.saturating_sub(pos.len())) {
            pos.push([p[0], p[1], 0.0]);
            ring.push(k as f32);
        }
    }
    let n = pos.len();
    let mut pts = Points::new(pos, vec![[1.0; 4]; n]);
    if rings.len() > 1 {
        pts.attrs.push(Attr { name: RING.into(), values: ring });
    }
    Value::Geometry(Arc::new(pts))
}

/// The rings a geometry value holds: split by its `ring` attribute, or one ring.
pub fn rings_in(v: &Value) -> Vec<Vec<[f32; 2]>> {
    let Some(g) = v.geometry() else { return Vec::new() };
    let ring = g.attrs.iter().find(|a| a.name == RING);
    let mut out: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut last = None;
    for (k, p) in g.pos.iter().take(MAX_PATH).enumerate() {
        if !(p[0].is_finite() && p[1].is_finite()) {
            continue;
        }
        let r = ring.and_then(|a| a.values.get(k)).copied().unwrap_or(0.0);
        if last != Some(r) || out.is_empty() {
            out.push(Vec::new());
            last = Some(r);
        }
        if let Some(cur) = out.last_mut() {
            cur.push([p[0], p[1]]);
        }
    }
    out
}

// --- the clipper ---

type P = [f64; 2];

#[derive(Clone, Copy, Debug)]
struct Node {
    p: P,
    next: usize,
    prev: usize,
    inter: bool,
    entry: bool,
    other: usize,
    visited: bool,
}

/// Whether `p` is inside the polygon `poly` (even-odd).
fn inside(p: P, poly: &[P]) -> bool {
    let mut c = false;
    let n = poly.len();
    for k in 0..n {
        let (a, b) = (poly[k], poly[(k + 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            c = !c;
        }
    }
    c
}

/// Where segments `a0 a1` and `b0 b1` cross: (along a, along b), both strictly inside; `Err` for
/// a crossing on an end or an overlap, which the caller shifts away.
fn cross(a0: P, a1: P, b0: P, b1: P) -> Result<Option<(f64, f64)>, ()> {
    const EPS: f64 = 1e-10;
    let (r, s) = ([a1[0] - a0[0], a1[1] - a0[1]], [b1[0] - b0[0], b1[1] - b0[1]]);
    let d = r[0] * s[1] - r[1] * s[0];
    let q = [b0[0] - a0[0], b0[1] - a0[1]];
    if d.abs() < EPS {
        // parallel: an overlap on one line is degenerate
        let col = q[0] * r[1] - q[1] * r[0];
        if col.abs() < EPS {
            let rr = (r[0] * r[0] + r[1] * r[1]).max(EPS);
            let (t0, t1) = ((q[0] * r[0] + q[1] * r[1]) / rr, ((q[0] + s[0]) * r[0] + (q[1] + s[1]) * r[1]) / rr);
            if t0.max(t1) >= -EPS && t0.min(t1) <= 1.0 + EPS {
                return Err(());
            }
        }
        return Ok(None);
    }
    let t = (q[0] * s[1] - q[1] * s[0]) / d;
    let u = (q[0] * r[1] - q[1] * r[0]) / d;
    let near = |x: f64| x.abs() < 1e-9 || (x - 1.0).abs() < 1e-9;
    if (-1e-9..=1.0 + 1e-9).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&u) {
        if near(t) || near(u) {
            return Err(());
        }
        return Ok(Some((t, u)));
    }
    Ok(None)
}

/// The rings of `a op b` for simple closed polygons, or `None` when every shift still left an
/// intersection on a corner.
fn clip(a: &[P], b: &[P], op: usize) -> Option<Vec<Vec<P>>> {
    let (na, nb) = (a.len(), b.len());
    // every crossing: (edge of a, along a, edge of b, along b)
    let mut hits: Vec<(usize, f64, usize, f64)> = Vec::new();
    for i in 0..na {
        for j in 0..nb {
            match cross(a[i], a[(i + 1) % na], b[j], b[(j + 1) % nb]) {
                Ok(Some((t, u))) => hits.push((i, t, j, u)),
                Ok(None) => {}
                Err(()) => return None,
            }
            if hits.len() > MAX_PATH {
                return Some(Vec::new());
            }
        }
    }
    let a_in_b = inside(a[0], b);
    let b_in_a = inside(b[0], a);
    if hits.is_empty() {
        return Some(match op {
            0 if a_in_b => vec![b.to_vec()],
            0 if b_in_a => vec![a.to_vec()],
            0 => vec![a.to_vec(), b.to_vec()],
            1 if a_in_b => vec![a.to_vec()],
            1 if b_in_a => vec![b.to_vec()],
            1 => Vec::new(),
            2 if a_in_b => Vec::new(),
            // b inside a is a hole: the even-odd fill of both rings
            2 if b_in_a => vec![a.to_vec(), b.to_vec()],
            2 => vec![a.to_vec()],
            _ => vec![a.to_vec(), b.to_vec()],
        });
    }
    // the two lists: corners and crossings in order along each polygon
    let build = |n: usize, poly: &[P], on: &dyn Fn(usize) -> Vec<(f64, usize)>| -> (Vec<Node>, Vec<usize>) {
        let mut nodes = Vec::new();
        let mut at_hit = vec![0usize; hits.len()];
        for e in 0..n {
            nodes.push(Node { p: poly[e], next: 0, prev: 0, inter: false, entry: false, other: 0, visited: false });
            let mut on_edge = on(e);
            on_edge.sort_by(|x, y| x.0.total_cmp(&y.0));
            for (t, h) in on_edge {
                let (p0, p1) = (poly[e], poly[(e + 1) % n]);
                at_hit[h] = nodes.len();
                nodes.push(Node {
                    p: [p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t],
                    next: 0,
                    prev: 0,
                    inter: true,
                    entry: false,
                    other: h,
                    visited: false,
                });
            }
        }
        let m = nodes.len();
        for (k, node) in nodes.iter_mut().enumerate() {
            node.next = (k + 1) % m;
            node.prev = (k + m - 1) % m;
        }
        (nodes, at_hit)
    };
    let on_a = |e: usize| -> Vec<(f64, usize)> { hits.iter().enumerate().filter(|(_, h)| h.0 == e).map(|(k, h)| (h.1, k)).collect() };
    let on_b = |e: usize| -> Vec<(f64, usize)> { hits.iter().enumerate().filter(|(_, h)| h.2 == e).map(|(k, h)| (h.3, k)).collect() };
    let (mut la, ha) = build(na, a, &on_a);
    let (mut lb, hb) = build(nb, b, &on_b);
    for (&ia, &ib) in ha.iter().zip(hb.iter()) {
        if let Some(n) = la.get_mut(ia) {
            n.other = ib;
        }
        if let Some(n) = lb.get_mut(ib) {
            n.other = ia;
        }
    }
    // entry flags: going forward, does the polygon enter the other one here?
    let (flip_a, flip_b) = match op {
        0 => (true, true),
        1 => (false, false),
        _ => (true, false),
    };
    for (list, start_in, flip) in [(&mut la, a_in_b, flip_a), (&mut lb, b_in_a, flip_b)] {
        let mut status = start_in;
        for n in list.iter_mut().filter(|n| n.inter) {
            // entering the other polygon going forward (from outside), turned round when flipped
            n.entry = status == flip;
            status = !status;
        }
    }
    // walk: from an unvisited crossing on a, follow each polygon to its next crossing and change
    // over there, until the ring is back where it started
    let limit = 4 * (la.len() + lb.len()) + 16;
    let mut rings = Vec::new();
    let mut steps = 0usize;
    while let Some(start) = la.iter().position(|n| n.inter && !n.visited) {
        let mut ring: Vec<P> = Vec::new();
        let (mut on_a, mut cur) = (true, start);
        loop {
            let list = if on_a { &mut la } else { &mut lb };
            let Some(here) = list.get_mut(cur) else { return Some(rings) };
            here.visited = true;
            ring.push(here.p);
            let forward = here.entry;
            let mut k = cur;
            loop {
                steps += 1;
                if steps > limit {
                    return Some(rings);
                }
                k = list.get(k).map_or(k, |n| if forward { n.next } else { n.prev });
                let Some(n) = list.get(k) else { return Some(rings) };
                if n.inter {
                    break;
                }
                ring.push(n.p);
            }
            let Some(n) = list.get_mut(k) else { return Some(rings) };
            n.visited = true;
            let other = n.other;
            if on_a && k == start {
                break;
            }
            on_a = !on_a;
            cur = other;
            if on_a && cur == start {
                break;
            }
        }
        if ring.len() > 2 {
            rings.push(ring);
        }
    }
    Some(rings)
}

/// `a op b` (0 union, 1 intersection, 2 a minus b, 3 exclusive or) for closed paths, as rings.
pub fn boolean(a: &[[f32; 2]], b: &[[f32; 2]], op: usize) -> Vec<Vec<[f32; 2]>> {
    let to = |r: &[[f32; 2]]| -> Vec<P> { r.iter().take(MAX_PATH / 2).map(|p| [f64::from(p[0]), f64::from(p[1])]).collect() };
    let (a, b) = (to(a), to(b));
    if a.len() < 3 || b.len() < 3 {
        return match op {
            0 | 3 => [a, b].into_iter().filter(|r| r.len() >= 3).map(|r| back(&r)).collect(),
            2 if a.len() >= 3 => vec![back(&a)],
            _ => Vec::new(),
        };
    }
    // the parts in only one: both rings, which an even-odd fill shows as exactly that
    if op == 3 {
        return vec![back(&a), back(&b)];
    }
    let span = a.iter().chain(b.iter()).fold(0.0f64, |m, p| m.max(p[0].abs()).max(p[1].abs())).max(1e-6);
    for k in 0..6 {
        let shift = if k == 0 { [0.0, 0.0] } else { [span * 1e-7 * f64::from(k), span * 1.7e-7 * f64::from(k)] };
        let bs: Vec<P> = b.iter().map(|p| [p[0] + shift[0], p[1] + shift[1]]).collect();
        if let Some(rings) = clip(&a, &bs, op) {
            return rings.iter().map(|r| back(r)).collect();
        }
    }
    Vec::new()
}

fn back(r: &[P]) -> Vec<[f32; 2]> {
    r.iter().map(|p| [p[0] as f32, p[1] as f32]).collect()
}

// --- nodes ---

struct Curve {
    segs: Vec<Seg>,
    problem: Option<String>,
}

fn make_curve(_: &Setup) -> Box<dyn Processor> {
    Box::new(Curve { segs: parse_path(DEFAULT_PATH).unwrap_or_default(), problem: None })
}

impl Processor for Curve {
    fn set_texts(&mut self, texts: &[String]) {
        match parse_path(texts.first().map_or(DEFAULT_PATH, String::as_str)) {
            Ok(s) => {
                self.segs = s;
                self.problem = None;
            }
            Err(e) => {
                self.segs.clear();
                self.problem = Some(format!("the path does not read: {e}"));
            }
        }
    }

    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let scale = pv(p, 1).clamp(0.0, 10.0) as f32;
        let rings = flatten(&self.segs, count(pv(p, 0).round(), 256));
        let closed = rings.iter().all(|r| r.1) && !rings.is_empty();
        let pts: Vec<Vec<[f32; 2]>> = rings.into_iter().map(|(r, _)| r.into_iter().map(|q| [q[0] * scale, q[1] * scale]).collect()).collect();
        set(o, 0, rings_out(&pts));
        set(o, 1, Value::Control(if closed { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

struct Boolean;

fn make_boolean(_: &Setup) -> Box<dyn Processor> {
    Box::new(Boolean)
}

impl Processor for Boolean {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let a = rings_in(input(i, 0)).into_iter().next().unwrap_or_default();
        let b = rings_in(input(i, 1)).into_iter().next().unwrap_or_default();
        let rings = boolean(&a, &b, count(pv(p, 0).round(), OPS.len() - 1));
        let n = rings.len();
        set(o, 0, rings_out(&rings));
        set(o, 1, Value::Control(n as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f32, y: f32, s: f32) -> Vec<[f32; 2]> {
        vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]]
    }

    fn area(r: &[[f32; 2]]) -> f32 {
        let n = r.len();
        (0..n).map(|k| r[k][0] * r[(k + 1) % n][1] - r[(k + 1) % n][0] * r[k][1]).sum::<f32>().abs() / 2.0
    }

    #[test]
    fn overlapping_squares_combine_with_the_right_area() {
        let (a, b) = (square(0.0, 0.0, 2.0), square(1.0, 1.0, 2.0));
        let union = boolean(&a, &b, 0);
        assert_eq!(union.len(), 1);
        assert!((area(&union[0]) - 7.0).abs() < 1e-3, "{}", area(&union[0]));
        let inter = boolean(&a, &b, 1);
        assert!((area(&inter[0]) - 1.0).abs() < 1e-3);
        let diff = boolean(&a, &b, 2);
        assert!((area(&diff[0]) - 3.0).abs() < 1e-3);
        // corners on edges are shifted away, not a failure
        let touching = boolean(&a, &square(1.0, 0.0, 2.0), 0);
        assert!(!touching.is_empty() && (area(&touching[0]) - 6.0).abs() < 1e-2, "{touching:?}");
    }

    #[test]
    fn a_hole_and_separate_pieces_are_rings() {
        let (outer, hole) = (square(0.0, 0.0, 4.0), square(1.0, 1.0, 1.0));
        assert_eq!(boolean(&outer, &hole, 2).len(), 2, "the hole is a second ring");
        assert_eq!(boolean(&outer, &square(9.0, 9.0, 1.0), 0).len(), 2, "two separate pieces");
        assert!(boolean(&hole, &outer, 2).is_empty(), "inside minus outside is nothing");
        let v = rings_out(&boolean(&outer, &hole, 2));
        assert_eq!(rings_in(&v).len(), 2, "rings survive the wire");
    }

    #[test]
    fn path_text_reads_curves_and_says_what_is_wrong() {
        let segs = parse_path("M 0 0 L 1 0 Q 1 1 0 1 C -1 1 -1 0 0 0 Z M 2,2 3,3").unwrap();
        assert_eq!(segs.len(), 7);
        assert_eq!(parse_path(&path_text(&segs)).unwrap(), segs, "text round-trips");
        let rings = flatten(&segs, 8);
        assert_eq!(rings.len(), 2);
        assert!(rings[0].1 && !rings[1].1, "the first is closed, the second open");
        assert!(rings[0].0.len() > 10, "curves are flattened");
        for bad in ["L 1 1", "M 1", "M 0 0 C 1 2 3", "M x y", "M 1e999 0"] {
            assert!(parse_path(bad).is_err(), "{bad}");
        }
        assert!(parse_path("M0-1L-2-3").is_ok(), "signs separate numbers");
    }
}
