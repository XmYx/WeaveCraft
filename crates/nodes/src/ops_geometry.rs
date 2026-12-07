//! Point operators with named attributes, on the render clock: make an attribute, do maths on
//! attributes (or on the built-in position, colour, index and radius), move points by an
//! attribute, delete points by an attribute test, merge point sets and colour points by an
//! attribute. The maths and the move run on the graphics card through
//! `weavecraft_splat_gpu::points` when asked to, or automatically for big point sets, with the
//! same arithmetic on the processor as the fallback.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_splat_gpu::points::{self as gpu_points, Job, OPS, Op, Output};

use crate::value::MAX_POINTS;
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Geometry, workspace: Workspace::Live, clock: Clock::Render }
}

/// Where the point maths runs, in the nodes' choice order.
pub(crate) const DEVICES: &[&str] = &["Automatic", "Graphics card", "Processor"];

/// Automatic runs on the graphics card from this many points up.
const GPU_FROM: usize = 20_000;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "geometry.attr_create",
            "Attribute Create",
            place(),
            "Gives every point a named value: a constant, its number along the set, a random value, noise at the point, or its distance from the centre.",
            attr_create,
        )
        .i("points", K::Geometry)
        .o("points", K::Geometry)
        .c("source", "Value", 0, &["Constant", "Point number (0 to 1)", "Random", "Noise", "Distance from centre"])
        .p("min", "From", 0.0, -1.0e6, 1.0e6)
        .p("max", "To", 1.0, -1.0e6, 1.0e6)
        .plog("scale", "Noise scale", 2.0, 0.01, 100.0)
        .p("speed", "Noise speed", 0.0, 0.0, 20.0)
        .p("seed", "Seed", 0.0, 0.0, 1.0e6)
        .t("name", "Attribute", "value", false),
    );
    v.push(
        NodeDef::new("geometry.attr_math", "Attribute Math", place(), "Works out a named value for every point from two others (attributes, or x, y, z, r, g, b, a, index, radius) or a constant; writing x, y, z or a colour moves or tints the points.", attr_math)
            .i("points", K::Geometry)
            .i("b", K::Control)
            .o("points", K::Geometry)
            .c("op", "Operation", 2, OPS)
            .p("b", "B when no name", 1.0, -1.0e6, 1.0e6)
            .c("device", "Run on", 0, DEVICES)
            .t("result", "Result", "value", false)
            .t("a", "A", "value", false)
            .t("b", "B", "", false),
    );
    v.push(
        NodeDef::new(
            "geometry.attr_push",
            "Move by Attribute",
            place(),
            "Moves every point along X, Y, Z or away from the centre by its attribute times an amount.",
            attr_push,
        )
        .i("points", K::Geometry)
        .i("amount", K::Control)
        .o("points", K::Geometry)
        .c("direction", "Direction", 3, &["X", "Y", "Z", "Away from centre"])
        .p("amount", "Amount", 0.2, -100.0, 100.0)
        .c("device", "Run on", 0, DEVICES)
        .t("attr", "Attribute", "value", false),
    );
    v.push(
        NodeDef::new(
            "geometry.attr_delete",
            "Delete by Attribute",
            place(),
            "Removes the points whose attribute passes a test (or keeps only those), with their colours and attributes.",
            attr_delete,
        )
        .i("points", K::Geometry)
        .i("value", K::Control)
        .o("points", K::Geometry)
        .c("test", "Test", 4, &["Less than", "At most", "Equal to", "At least", "More than", "Between"])
        .p("value", "Value", 0.5, -1.0e6, 1.0e6)
        .p("to", "To (between)", 1.0, -1.0e6, 1.0e6)
        .c("mode", "Points that pass", 0, &["Delete", "Keep"])
        .t("attr", "Attribute", "value", false),
    );
    v.push(
        NodeDef::new("geometry.merge", "Merge", place(), "Joins up to four point sets into one; an attribute missing from a set reads 0 there.", merge)
            .i("points 1", K::Geometry)
            .i("points 2", K::Geometry)
            .i("points 3", K::Geometry)
            .i("points 4", K::Geometry)
            .o("points", K::Geometry),
    );
    v.push(
        NodeDef::new(
            "geometry.attr_colour",
            "Colour by Attribute",
            place(),
            "Colours points along a two-colour ramp by an attribute's value between a low and a high end.",
            attr_colour,
        )
        .i("points", K::Geometry)
        .o("points", K::Geometry)
        .p("low", "Low end", 0.0, -1.0e6, 1.0e6)
        .p("high", "High end", 1.0, -1.0e6, 1.0e6)
        .p("r0", "Low red", 0.1, 0.0, 1.0)
        .p("g0", "Low green", 0.2, 0.0, 1.0)
        .p("b0", "Low blue", 0.9, 0.0, 1.0)
        .p("r1", "High red", 1.0, 0.0, 1.0)
        .p("g1", "High green", 0.5, 0.0, 1.0)
        .p("b1", "High blue", 0.1, 0.0, 1.0)
        .t("attr", "Attribute", "value", false),
    );
}

fn emit(o: &mut [Value], pts: Points) {
    set(o, 0, Value::Geometry(Arc::new(pts)));
}

fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn text(texts: &[String], i: usize) -> String {
    texts.get(i).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Runs `job` where `device` (an index into [`DEVICES`]) says; a graphics-card failure falls
/// back to the processor and, when the card was asked for by name, is reported in `problem`.
pub(crate) fn run(job: &Job, device: usize, problem: &mut Option<String>) -> Output {
    let want_gpu = match device {
        0 => job.len() >= GPU_FROM,
        1 => true,
        _ => false,
    };
    *problem = None;
    if want_gpu {
        match gpu_points::gpu(job) {
            Ok(out) => return out,
            Err(e) if device == 1 => *problem = Some(format!("the graphics card could not run this, so the processor did: {e}")),
            Err(_) => {}
        }
    }
    gpu_points::cpu(job)
}

/// Why `name` cannot be written to, if it cannot.
fn bad_write_name(name: &str) -> Option<String> {
    match crate::clean_attr_name(name) {
        None => Some("give the attribute a name (letters, digits and _)".into()),
        Some(n) if n == "index" || n == "radius" => Some(format!("{n} is worked out from each point and cannot be set")),
        Some(_) => None,
    }
}

// --- attribute create ---

struct AttrCreate {
    name: String,
    seed: u64,
}

fn attr_create(s: &Setup) -> Box<dyn Processor> {
    Box::new(AttrCreate { name: "value".into(), seed: s.seed })
}

impl Processor for AttrCreate {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let (lo, hi) = (pv(p, 1) as f32, pv(p, 2) as f32);
        let n = src.pos.len();
        let span = |t: f32| fin(lo + (hi - lo) * t);
        let values: Vec<f32> = match count(pv(p, 0), 4) {
            0 => vec![fin(lo); n],
            1 => (0..n).map(|k| span(if n > 1 { k as f32 / (n - 1) as f32 } else { 0.0 })).collect(),
            2 => {
                let mut rng = crate::Rng::new(self.seed ^ (pv(p, 5) as u64));
                (0..n).map(|_| span(rng.unit() as f32)).collect()
            }
            3 => {
                let scale = pv(p, 3) as f32;
                let z = ((cx.time * pv(p, 4)) % 65_536.0) as f32;
                let z = fin(z);
                let seed = pv(p, 5) as u64;
                src.pos.iter().map(|q| span(crate::texture::fractal(q[0] * scale + q[2] * 0.37 * scale, q[1] * scale, z, 3, seed))).collect()
            }
            _ => src.pos.iter().map(|q| fin((q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt())).collect(),
        };
        let mut out = (**src).clone();
        out.write(&self.name, values);
        emit(o, out);
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.name = text(texts, 0);
    }

    fn problem(&self) -> Option<String> {
        bad_write_name(&self.name)
    }
}

// --- attribute maths ---

struct AttrMath {
    result: String,
    a: String,
    b: String,
    problem: Option<String>,
}

fn attr_math(_: &Setup) -> Box<dyn Processor> {
    Box::new(AttrMath { result: "value".into(), a: "value".into(), b: String::new(), problem: None })
}

impl Processor for AttrMath {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let n = src.pos.len();
        let a = src.read(&self.a).unwrap_or_else(|| vec![0.0; n]);
        let b_named = if self.b.is_empty() { None } else { src.read(&self.b) };
        let b_const = if b_named.is_some() { None } else { Some(ctl(i, 1, pv(p, 1)) as f32) };
        let b = b_named.unwrap_or_default();
        let op = count(pv(p, 0), OPS.len() - 1) as u32;
        let job = Job { op: Op::Math { op, b_const }, pos: &src.pos, a: &a, b: &b };
        let mut problem = None;
        let values = match run(&job, count(pv(p, 2), 2), &mut problem) {
            Output::Values(v) => v,
            Output::Positions(_) => Vec::new(),
        };
        let missing = [&self.a, &self.b].into_iter().find(|name| !name.is_empty() && src.read(name).is_none());
        self.problem =
            problem.or_else(|| bad_write_name(&self.result)).or_else(|| missing.map(|m| format!("the points have no attribute called {m}; it reads 0")));
        let mut out = (**src).clone();
        out.write(&self.result, values);
        emit(o, out);
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.result = text(texts, 0);
        self.a = text(texts, 1);
        self.b = text(texts, 2);
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- move by attribute ---

struct AttrPush {
    attr: String,
    problem: Option<String>,
}

fn attr_push(_: &Setup) -> Box<dyn Processor> {
    Box::new(AttrPush { attr: "value".into(), problem: None })
}

impl Processor for AttrPush {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let amount = ctl(i, 1, pv(p, 1)).clamp(-1.0e4, 1.0e4) as f32;
        // no attribute named: every point moves by the amount alone
        let a = if self.attr.is_empty() { vec![1.0; src.pos.len()] } else { src.read(&self.attr).unwrap_or_default() };
        let job = Job { op: Op::Push { axis: count(pv(p, 0), 3) as u32, amount }, pos: &src.pos, a: &a, b: &[] };
        let mut problem = None;
        let pos = match run(&job, count(pv(p, 2), 2), &mut problem) {
            Output::Positions(v) => v,
            Output::Values(_) => src.pos.clone(),
        };
        self.problem = problem.or_else(|| {
            (!self.attr.is_empty() && src.read(&self.attr).is_none()).then(|| format!("the points have no attribute called {}; nothing moves", self.attr))
        });
        emit(o, src.moved(pos));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.attr = text(texts, 0);
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- delete by attribute ---

struct AttrDelete {
    attr: String,
}

fn attr_delete(_: &Setup) -> Box<dyn Processor> {
    Box::new(AttrDelete { attr: "value".into() })
}

impl Processor for AttrDelete {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let Some(vals) = src.read(&self.attr) else {
            set(o, 0, Value::Geometry(src.clone()));
            return;
        };
        let v = ctl(i, 1, pv(p, 1)) as f32;
        let to = pv(p, 2) as f32;
        let (lo, hi) = if v <= to { (v, to) } else { (to, v) };
        let test = count(pv(p, 0), 5);
        let delete = pv(p, 3) < 0.5;
        let keep: Vec<bool> = vals
            .iter()
            .map(|x| {
                let pass = match test {
                    0 => *x < v,
                    1 => *x <= v,
                    2 => (*x - v).abs() <= 1e-6 * v.abs().max(1.0),
                    3 => *x >= v,
                    4 => *x > v,
                    _ => *x >= lo && *x <= hi,
                };
                pass != delete
            })
            .collect();
        emit(o, src.keep(&keep));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.attr = text(texts, 0);
    }
}

// --- merge ---

struct Merge;

fn merge(_: &Setup) -> Box<dyn Processor> {
    Box::new(Merge)
}

impl Processor for Merge {
    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let sets: Vec<&Arc<Points>> = (0..4).filter_map(|k| input(i, k).geometry()).collect();
        if sets.is_empty() {
            return;
        }
        let mut out = Points::default();
        let mut names: Vec<String> = Vec::new();
        for s in &sets {
            for a in &s.attrs {
                if !names.contains(&a.name) {
                    names.push(a.name.clone());
                }
            }
        }
        let mut columns: Vec<Vec<f32>> = vec![Vec::new(); names.len()];
        for s in &sets {
            let room = MAX_POINTS.saturating_sub(out.pos.len());
            let n = s.pos.len().min(room);
            out.pos.extend(s.pos.iter().take(n));
            out.color.extend((0..n).map(|k| s.color.get(k).copied().unwrap_or([1.0; 4])));
            for (name, col) in names.iter().zip(columns.iter_mut()) {
                let vals = s.attr(name);
                col.extend((0..n).map(|k| vals.and_then(|v| v.get(k)).copied().unwrap_or(0.0)));
            }
        }
        for (name, col) in names.iter().zip(columns) {
            out.write(name, col);
        }
        emit(o, out);
    }
}

// --- colour by attribute ---

struct AttrColour {
    attr: String,
}

fn attr_colour(_: &Setup) -> Box<dyn Processor> {
    Box::new(AttrColour { attr: "value".into() })
}

impl Processor for AttrColour {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let Some(vals) = src.read(&self.attr) else {
            set(o, 0, Value::Geometry(src.clone()));
            return;
        };
        let (lo, hi) = (pv(p, 0) as f32, pv(p, 1) as f32);
        let c0 = [pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) as f32];
        let c1 = [pv(p, 5) as f32, pv(p, 6) as f32, pv(p, 7) as f32];
        let span = hi - lo;
        let mut out = (**src).clone();
        out.color = vals
            .iter()
            .enumerate()
            .map(|(k, x)| {
                let t = if span.abs() > 1e-12 { fin((x - lo) / span).clamp(0.0, 1.0) } else { 0.0 };
                let a = src.color.get(k).map_or(1.0, |c| c[3]);
                [c0[0] + (c1[0] - c0[0]) * t, c0[1] + (c1[1] - c0[1]) * t, c0[2] + (c1[2] - c0[2]) * t, a]
            })
            .collect();
        emit(o, out);
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.attr = text(texts, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 4 }
    }

    /// Makes `kind` with `params` (its defaults when `None`) and `texts`, runs it once on
    /// `inputs`, and gives its first output and its problem.
    fn run_node(kind: &str, params: Option<Vec<f64>>, texts: &[&str], inputs: &[&Value]) -> (Value, Option<String>) {
        let d = crate::def(kind).unwrap();
        let mut p = d.make(&setup());
        let t: std::collections::BTreeMap<String, String> = d.texts.iter().zip(texts).map(|(td, v)| (td.key.clone(), v.to_string())).collect();
        p.set_texts(&d.resolve_texts(&t));
        let params = params.unwrap_or_else(|| d.resolve(&Default::default()));
        let mut o = vec![Value::None; d.outputs.len()];
        p.process(&Cx::at(0.0, 1.0 / 60.0, 0), &params, inputs, &mut o);
        (o.swap_remove(0), p.problem())
    }

    fn line(n: usize) -> Value {
        Value::Geometry(Arc::new(Points::new((0..n).map(|k| [k as f32, 0.0, 0.0]).collect(), vec![[1.0; 4]; n])))
    }

    fn defaults(kind: &str) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&Default::default())
    }

    #[test]
    fn an_attribute_made_from_point_numbers_drives_maths_moves_and_deletes() {
        let mut p = defaults("geometry.attr_create");
        p[0] = 1.0; // point number
        let (made, problem) = run_node("geometry.attr_create", Some(p), &["w"], &[&line(11)]);
        assert!(problem.is_none());
        let w = made.geometry().unwrap().attr("w").unwrap().to_vec();
        assert!(w.first() == Some(&0.0) && w.last() == Some(&1.0) && w.windows(2).all(|x| x[1] > x[0]));
        // w × 10 into y moves the points up by their number
        let mut m = defaults("geometry.attr_math");
        m[1] = 10.0;
        let (lifted, problem) = run_node("geometry.attr_math", Some(m), &["y", "w", ""], &[&made]);
        assert!(problem.is_none(), "{problem:?}");
        let g = lifted.geometry().unwrap();
        assert!((g.pos[10][1] - 10.0).abs() < 1e-5 && g.pos[0][1] == 0.0);
        assert!(g.attr("w").is_some(), "attributes travel on");
        // delete the points whose w is more than a half
        let (kept, _) = run_node("geometry.attr_delete", None, &["w"], &[&lifted]);
        let k = kept.geometry().unwrap();
        assert_eq!(k.pos.len(), 6);
        assert!(k.attr("w").unwrap().iter().all(|v| *v <= 0.5), "the attribute was filtered with its points");
        // move up by w
        let mut push = defaults("geometry.attr_push");
        push[0] = 1.0;
        push[1] = 2.0;
        let (pushed, _) = run_node("geometry.attr_push", Some(push), &["w"], &[&made]);
        assert!((pushed.geometry().unwrap().pos[10][1] - 2.0).abs() < 1e-5);
    }

    #[test]
    fn merge_joins_sets_and_fills_missing_attributes_with_zero() {
        let (a, _) = run_node("geometry.attr_create", None, &["heat"], &[&line(3)]);
        let (m, _) = run_node("geometry.merge", None, &[], &[&a, &line(2), &crate::NONE, &crate::NONE]);
        let g = m.geometry().unwrap();
        assert_eq!(g.pos.len(), 5);
        assert_eq!(g.attr("heat").unwrap().len(), 5);
        assert_eq!(g.attr("heat").unwrap()[4], 0.0);
    }

    #[test]
    fn bad_names_are_marked_not_crashed_on() {
        let (_, problem) = run_node("geometry.attr_create", None, &["  "], &[&line(3)]);
        assert!(problem.is_some());
        let (_, problem) = run_node("geometry.attr_math", None, &["index", "x", ""], &[&line(3)]);
        assert!(problem.is_some(), "index cannot be written");
        let (out, problem) = run_node("geometry.attr_math", None, &["v", "missing", ""], &[&line(3)]);
        assert!(problem.is_some_and(|p| p.contains("missing")));
        assert!(out.geometry().is_some(), "it still gives points");
        let mut pts = Points::new(vec![[0.0; 3]; 2], Vec::new());
        for k in 0..40 {
            pts.write(&format!("a{k}"), vec![1.0; 2]);
        }
        assert_eq!(pts.attrs.len(), crate::value::MAX_ATTRS, "attributes are capped");
    }

    #[test]
    fn colour_by_attribute_ramps_between_the_ends() {
        let mut p = defaults("geometry.attr_create");
        p[0] = 1.0;
        let (made, _) = run_node("geometry.attr_create", Some(p), &["t"], &[&line(5)]);
        let (c, _) = run_node("geometry.attr_colour", None, &["t"], &[&made]);
        let g = c.geometry().unwrap();
        assert!(g.color[0][2] > g.color[4][2] && g.color[4][0] > g.color[0][0], "low end blue, high end orange");
    }

    #[test]
    fn instances_follow_the_scale_and_turn_attributes() {
        let shape = Value::Geometry(Arc::new(Points::new(vec![[1.0, 0.0, 0.0]], vec![[1.0; 4]])));
        let mut targets = Points::new(vec![[0.0; 3], [10.0, 0.0, 0.0]], vec![[1.0; 4]; 2]);
        targets.write("scale", vec![1.0, 3.0]);
        targets.write("turn", vec![0.25, 0.0]);
        let targets = Value::Geometry(Arc::new(targets));
        let (out, _) = run_node("geometry.instance", None, &[], &[&shape, &targets]);
        let g = out.geometry().unwrap();
        assert!(g.pos[0][0].abs() < 1e-5 && (g.pos[0][2].abs() - 1.0).abs() < 1e-5, "a quarter turn swings x onto z: {:?}", g.pos[0]);
        assert!((g.pos[1][0] - 13.0).abs() < 1e-5, "three times the size");
        assert_eq!(g.attr("copy"), Some(&[0.0, 1.0][..]), "each copy knows its point");
        assert_eq!(g.attr("scale"), Some(&[1.0, 3.0][..]), "and carries its point's attributes");
    }

    #[test]
    fn big_sets_go_to_the_graphics_card_and_agree_with_the_processor() {
        // 30 000 points pass the automatic threshold; without a card both runs are the processor's
        let n = 30_000;
        let pts = line(n);
        let mut gpu_params = defaults("geometry.attr_math");
        gpu_params[2] = 0.0; // automatic
        let mut cpu_params = gpu_params.clone();
        cpu_params[2] = 2.0; // processor
        let (on_gpu, _) = run_node("geometry.attr_math", Some(gpu_params), &["v", "x", ""], &[&pts]);
        let (on_cpu, _) = run_node("geometry.attr_math", Some(cpu_params), &["v", "x", ""], &[&pts]);
        let (a, b) = (on_gpu.geometry().unwrap().attr("v").unwrap().to_vec(), on_cpu.geometry().unwrap().attr("v").unwrap().to_vec());
        assert_eq!(a.len(), n);
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= 1e-3 * x.abs().max(1.0)));
    }
}
