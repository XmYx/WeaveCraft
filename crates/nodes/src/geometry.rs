//! Geometry nodes on the render clock: point generators, transforms, noise displacement and a
//! point renderer, plus the small 3D maths the splat nodes share.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_POINTS;
use crate::{Cx, Family, Image, NodeDef, Place, Points, Processor, Setup, Value, count, ctl, input, pv, set, side};

const fn place() -> Place {
    Place { family: Family::Geometry, workspace: Workspace::Live, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("geometry.grid", "Grid", place(), "A flat grid of points.", grid)
            .o("points", K::Geometry)
            .p("cols", "Columns", 32.0, 1.0, 1024.0)
            .p("rows", "Rows", 32.0, 1.0, 1024.0)
            .p("size", "Size", 2.0, 0.01, 100.0),
    );
    v.push(
        NodeDef::new("geometry.sphere", "Sphere", place(), "Points spread evenly over a sphere.", sphere)
            .o("points", K::Geometry)
            .p("count", "Points", 2000.0, 1.0, 200_000.0)
            .p("radius", "Radius", 1.0, 0.01, 100.0),
    );
    v.push(
        NodeDef::new(
            "geometry.transform",
            "Transform 3D",
            place(),
            "Rotates, scales and moves points, each sized by an attribute if named; the spin input turns them about Y.",
            transform,
        )
        .i("points", K::Geometry)
        .i("spin", K::Control)
        .o("points", K::Geometry)
        .p("rx", "Rotate X (°)", 0.0, -3600.0, 3600.0)
        .p("ry", "Rotate Y (°)", 0.0, -3600.0, 3600.0)
        .p("rz", "Rotate Z (°)", 0.0, -3600.0, 3600.0)
        .plog("scale", "Scale", 1.0, 0.001, 1000.0)
        .p("tx", "Move X", 0.0, -1000.0, 1000.0)
        .p("ty", "Move Y", 0.0, -1000.0, 1000.0)
        .p("tz", "Move Z", 0.0, -1000.0, 1000.0)
        .c("device", "Run on", 0, crate::ops_geometry::DEVICES)
        .t("scale_attr", "Scale by attribute", "", false),
    );
    v.push(
        NodeDef::new("geometry.noise", "Displace", place(), "Pushes points along their direction from the origin by animated noise.", displace)
            .i("points", K::Geometry)
            .i("amount", K::Control)
            .o("points", K::Geometry)
            .p("amount", "Amount", 0.2, 0.0, 10.0)
            .p("scale", "Scale", 2.0, 0.01, 100.0)
            .p("speed", "Speed", 0.5, 0.0, 20.0)
            .c("kind", "Kind", 0, crate::noise::KINDS)
            .c("layering", "Layering", 0, crate::noise::LAYERINGS)
            .p("octaves", "Octaves", 2.0, 1.0, 8.0)
            .p("seed", "Seed", 11.0, 0.0, 1.0e6),
    );
    v.push(
        NodeDef::new(
            "geometry.noise_field",
            "Noise Field",
            place(),
            "A 3D noise field: a lattice of points (or the input points) coloured by the noise, points below a threshold left out, and the field's value at a probe point.",
            noise_field,
        )
        .i("points", K::Geometry)
        .i("x", K::Control)
        .i("y", K::Control)
        .i("z", K::Control)
        .o("points", K::Geometry)
        .o("value", K::Control)
        .c("kind", "Kind", 2, crate::noise::KINDS)
        .c("layering", "Layering", 0, crate::noise::LAYERINGS)
        .p("scale", "Scale", 1.5, 0.01, 100.0)
        .p("speed", "Speed", 0.2, 0.0, 20.0)
        .p("octaves", "Octaves", 3.0, 1.0, 8.0)
        .p("roughness", "Roughness", 0.5, 0.0, 1.0)
        .p("seed", "Seed", 0.0, 0.0, 1.0e6)
        .p("resolution", "Points per side", 20.0, 2.0, 64.0)
        .p("size", "Size", 2.0, 0.01, 100.0)
        .p("threshold", "Threshold", 0.5, 0.0, 1.0)
        .p("r", "Red", 0.4, 0.0, 1.0)
        .p("g", "Green", 0.8, 0.0, 1.0)
        .p("b", "Blue", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("geometry.render", "Render Points", place(), "Draws points through a perspective camera.", render)
            .i("points", K::Geometry)
            .o("out", K::Texture)
            .p("distance", "Camera distance", 4.0, 0.1, 1000.0)
            .p("fov", "Field of view (°)", 50.0, 5.0, 150.0)
            .p("size", "Point size (px)", 2.0, 1.0, 16.0)
            .p("r", "Red", 1.0, 0.0, 1.0)
            .p("g", "Green", 1.0, 0.0, 1.0)
            .p("b", "Blue", 1.0, 0.0, 1.0)
            .size(),
    );
}

/// A rotation (Euler angles in radians, applied X then Y then Z), a uniform scale and a move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Xform {
    pub m: [[f32; 3]; 3],
    pub t: [f32; 3],
}

impl Xform {
    pub(crate) fn new(r: [f32; 3], scale: f32, t: [f32; 3]) -> Xform {
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (sx, cx) = fin(r[0]).sin_cos();
        let (sy, cy) = fin(r[1]).sin_cos();
        let (sz, cz) = fin(r[2]).sin_cos();
        let s = if scale.is_finite() { scale } else { 1.0 };
        // R = Rz * Ry * Rx
        let m = [
            [cz * cy * s, (cz * sy * sx - sz * cx) * s, (cz * sy * cx + sz * sx) * s],
            [sz * cy * s, (sz * sy * sx + cz * cx) * s, (sz * sy * cx - cz * sx) * s],
            [-sy * s, cy * sx * s, cy * cx * s],
        ];
        Xform { m, t: t.map(fin) }
    }

    /// The linear part applied to a direction (no move).
    pub(crate) fn rotate(&self, p: [f32; 3]) -> [f32; 3] {
        let r = |row: [f32; 3]| row[0] * p[0] + row[1] * p[1] + row[2] * p[2];
        [r(self.m[0]), r(self.m[1]), r(self.m[2])]
    }

    pub(crate) fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let q = self.rotate(p);
        [q[0] + self.t[0], q[1] + self.t[1], q[2] + self.t[2]]
    }
}

/// A pinhole camera on the -Z axis looking at the origin.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Camera {
    pub distance: f32,
    /// Focal length in pixels.
    pub focal: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Camera {
    pub(crate) fn new(w: u32, h: u32, distance: f64, fov_deg: f64) -> Camera {
        let fov = (fov_deg.clamp(1.0, 170.0) as f32).to_radians();
        Camera { distance: (distance as f32).max(1e-3), focal: h as f32 * 0.5 / (fov * 0.5).tan(), cx: w as f32 * 0.5, cy: h as f32 * 0.5 }
    }

    /// Pixel position and depth of `p`, or `None` behind the camera.
    pub(crate) fn project(&self, p: [f32; 3]) -> Option<(f32, f32, f32)> {
        let z = p[2] + self.distance;
        if !z.is_finite() || z <= 1e-3 {
            return None;
        }
        let x = self.cx + p[0] * self.focal / z;
        let y = self.cy - p[1] * self.focal / z;
        (x.is_finite() && y.is_finite()).then_some((x, y, z))
    }
}

fn emit(o: &mut [Value], pts: Points) {
    set(o, 0, Value::Geometry(Arc::new(pts)));
}

struct Grid;

fn grid(_: &Setup) -> Box<dyn Processor> {
    Box::new(Grid)
}

impl Processor for Grid {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let cols = count(pv(p, 0), 1024).max(1);
        let rows = count(pv(p, 1), 1024).max(1);
        let size = pv(p, 2) as f32;
        let mut pts = Points::default();
        for r in 0..rows {
            for c in 0..cols {
                if pts.pos.len() >= MAX_POINTS {
                    break;
                }
                let x = (c as f32 / (cols.max(2) - 1) as f32 - 0.5) * size;
                let z = (r as f32 / (rows.max(2) - 1) as f32 - 0.5) * size;
                pts.pos.push([x, 0.0, z]);
                pts.color.push([1.0, 1.0, 1.0, 1.0]);
            }
        }
        emit(o, pts);
    }
}

struct Sphere;

fn sphere(_: &Setup) -> Box<dyn Processor> {
    Box::new(Sphere)
}

/// `n` points spread evenly over a sphere of radius `r` (a Fibonacci lattice), coloured by
/// direction.
pub(crate) fn fibonacci(n: usize, r: f32) -> Points {
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    let mut pts = Points::new(Vec::with_capacity(n), Vec::with_capacity(n));
    for k in 0..n {
        let y = 1.0 - 2.0 * (k as f32 + 0.5) / n as f32;
        let rad = (1.0 - y * y).max(0.0).sqrt();
        let (s, c) = (golden * k as f32).sin_cos();
        pts.pos.push([c * rad * r, y * r, s * rad * r]);
        pts.color.push([0.5 + 0.5 * c, 0.5 + 0.5 * y, 0.5 + 0.5 * s, 1.0]);
    }
    pts
}

impl Processor for Sphere {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        emit(o, fibonacci(count(pv(p, 0), 200_000).max(1), pv(p, 1) as f32));
    }
}

struct Transform {
    scale_attr: String,
    problem: Option<String>,
}

fn transform(_: &Setup) -> Box<dyn Processor> {
    Box::new(Transform { scale_attr: String::new(), problem: None })
}

/// The transform parameters at `at..at + 7`: rotation X, Y, Z in degrees, scale, move X, Y, Z;
/// `spin` adds to the Y rotation.
pub(crate) fn xform_params(p: &[f64], at: usize, spin: f32) -> Xform {
    let deg = |k: usize| (pv(p, at + k) as f32).to_radians();
    Xform::new([deg(0), deg(1) + spin.to_radians(), deg(2)], pv(p, at + 3) as f32, [pv(p, at + 4) as f32, pv(p, at + 5) as f32, pv(p, at + 6) as f32])
}

impl Processor for Transform {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let x = xform_params(p, 0, ctl(i, 1, 0.0) as f32);
        let sizes = if self.scale_attr.is_empty() { None } else { src.read(&self.scale_attr) };
        let a = sizes.as_deref().unwrap_or(&[]);
        let job = weavecraft_splat_gpu::points::Job {
            op: weavecraft_splat_gpu::points::Op::Affine { m: x.m, t: x.t, scale_by_a: sizes.is_some() },
            pos: &src.pos,
            a,
            b: &[],
        };
        let mut problem = None;
        let pos = match crate::ops_geometry::run(&job, count(pv(p, 7), 2), &mut problem) {
            weavecraft_splat_gpu::points::Output::Positions(v) => v,
            weavecraft_splat_gpu::points::Output::Values(_) => src.pos.clone(),
        };
        self.problem = problem.or_else(|| {
            (!self.scale_attr.is_empty() && sizes.is_none()).then(|| format!("the points have no attribute called {}; they keep their size", self.scale_attr))
        });
        emit(o, src.moved(pos));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.scale_attr = texts.first().map(|s| s.trim().to_string()).unwrap_or_default();
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

struct Displace;

fn displace(_: &Setup) -> Box<dyn Processor> {
    Box::new(Displace)
}

impl Processor for Displace {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).geometry() else { return };
        let amount = ctl(i, 1, pv(p, 0)).clamp(-100.0, 100.0) as f32;
        let scale = pv(p, 1) as f32;
        let z = ((cx.time * pv(p, 2)) % 65_536.0) as f32;
        let z = if z.is_finite() { z } else { 0.0 };
        let spec = crate::noise::Spec::new(pv(p, 3), pv(p, 4), pv(p, 5), 0.5, 2.0, pv(p, 6));
        // value noise, smooth, two octaves and seed 11 is the first displace: it keeps its look
        let legacy = spec.kind == crate::noise::Kind::Value && spec.layering == crate::noise::Layering::Fbm && spec.octaves == 2 && spec.seed == 11;
        let pos = src
            .pos
            .iter()
            .map(|q| {
                let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
                let dir = if len > 1e-6 { [q[0] / len, q[1] / len, q[2] / len] } else { [0.0, 1.0, 0.0] };
                let n = if legacy {
                    crate::noise::fractal(q[0] * scale + q[2] * 0.37 * scale, q[1] * scale, z, 2, 11)
                } else {
                    crate::noise::sample(&spec, q[0] * scale, q[1] * scale, q[2] * scale + z)
                } - 0.5;
                let d = n * 2.0 * amount;
                [q[0] + dir[0] * d, q[1] + dir[1] * d, q[2] + dir[2] * d]
            })
            .collect();
        emit(o, src.moved(pos));
    }
}

struct NoiseField;

fn noise_field(_: &Setup) -> Box<dyn Processor> {
    Box::new(NoiseField)
}

impl Processor for NoiseField {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let spec = crate::noise::Spec::new(pv(p, 0), pv(p, 1), pv(p, 4), pv(p, 5), 2.0, pv(p, 6));
        let scale = pv(p, 2) as f32;
        let drift = ((cx.time * pv(p, 3)) % 65_536.0) as f32;
        let drift = if drift.is_finite() { drift } else { 0.0 };
        let field = |q: [f32; 3]| crate::noise::sample(&spec, q[0] * scale, q[1] * scale, q[2] * scale + drift);
        let threshold = pv(p, 9) as f32;
        let tint = [pv(p, 10) as f32, pv(p, 11) as f32, pv(p, 12) as f32];
        let held = |v: f64| if v.is_finite() { v.clamp(-1.0e4, 1.0e4) as f32 } else { 0.0 };
        let probe = [held(ctl(i, 1, 0.0)), held(ctl(i, 2, 0.0)), held(ctl(i, 3, 0.0))];
        set(o, 1, Value::Control(f64::from(field(probe))));
        let mut out = Points::default();
        let mut keep = |q: [f32; 3], base: [f32; 4]| {
            let n = field(q);
            if n >= threshold && out.pos.len() < MAX_POINTS {
                out.pos.push(q);
                out.color.push([base[0] * tint[0] * n, base[1] * tint[1] * n, base[2] * tint[2] * n, base[3] * n]);
            }
        };
        if let Some(src) = input(i, 0).geometry() {
            for (k, q) in src.pos.iter().enumerate() {
                keep(*q, src.color.get(k).copied().unwrap_or([1.0; 4]));
            }
        } else {
            let res = count(pv(p, 7), 64).max(2);
            let half = pv(p, 8) as f32 * 0.5;
            let at = |k: usize| -half + 2.0 * half * k as f32 / (res - 1) as f32;
            for zi in 0..res {
                for yi in 0..res {
                    for xi in 0..res {
                        keep([at(xi), at(yi), at(zi)], [1.0; 4]);
                    }
                }
            }
        }
        emit(o, out);
    }
}

struct Render;

fn render(_: &Setup) -> Box<dyn Processor> {
    Box::new(Render)
}

impl Processor for Render {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 6)), side(pv(p, 7)));
        let mut img = Image::filled(w, h, [0.0, 0.0, 0.0, 1.0]);
        let cam = Camera::new(w, h, pv(p, 0), pv(p, 1));
        let r = (pv(p, 2) as f32 * 0.5).clamp(0.5, 8.0);
        let tint = [pv(p, 3) as f32, pv(p, 4) as f32, pv(p, 5) as f32];
        if let Some(src) = input(i, 0).geometry() {
            for (k, q) in src.pos.iter().enumerate() {
                let Some((x, y, z)) = cam.project(*q) else { continue };
                let c = src.color.get(k).copied().unwrap_or([1.0; 4]);
                // nearer points are brighter
                let fade = (cam.distance / z).clamp(0.2, 1.5);
                let col = [c[0] * tint[0] * fade, c[1] * tint[1] * fade, c[2] * tint[2] * fade];
                let (x0, x1) = ((x - r).floor() as i64, (x + r).ceil() as i64);
                let (y0, y1) = ((y - r).floor() as i64, (y + r).ceil() as i64);
                for py in y0.max(0)..y1.min(i64::from(h)) {
                    for px in x0.max(0)..x1.min(i64::from(w)) {
                        if let Some(d) = img.px.get_mut(py as usize * w as usize + px as usize) {
                            for (a, b) in d.iter_mut().zip(col) {
                                *a = a.max(b);
                            }
                        }
                    }
                }
            }
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(kind: &str, set: &[(&str, f64)]) -> Vec<f64> {
        let d = crate::def(kind).unwrap();
        d.resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect())
    }

    fn field(set: &[(&str, f64)], ins: &[&Value]) -> (Points, f64) {
        let mut f = noise_field(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None, Value::None];
        f.process(&Cx::at(0.0, 0.016, 0), &params("geometry.noise_field", set), ins, &mut o);
        (Points::clone(o[0].geometry().unwrap()), o[1].control().unwrap())
    }

    #[test]
    fn a_noise_field_keeps_the_points_above_its_threshold() {
        let (all, _) = field(&[("threshold", 0.0), ("resolution", 8.0)], &[]);
        assert_eq!(all.pos.len(), 8 * 8 * 8);
        let (some, _) = field(&[("threshold", 0.5), ("resolution", 8.0)], &[]);
        assert!(!some.pos.is_empty() && some.pos.len() < all.pos.len(), "{}", some.pos.len());
        // every kept point is at least as bright as the threshold allows
        assert!(some.color.iter().all(|c| c[3] >= 0.5));
    }

    #[test]
    fn a_noise_field_colours_input_points_and_answers_a_probe() {
        let pts = Value::Geometry(Arc::new(Points::new(vec![[0.1, 0.2, 0.3], [2.0, -1.0, 0.5]], vec![[1.0; 4]; 2])));
        let (out, _) = field(&[("threshold", 0.0)], &[&pts]);
        assert_eq!(out.pos, vec![[0.1, 0.2, 0.3], [2.0, -1.0, 0.5]]);
        let probes: Vec<f64> = (0..20).map(|k| field(&[("resolution", 2.0)], &[&Value::None, &Value::Control(k as f64 * 0.3)]).1).collect();
        assert!(probes.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(probes.iter().any(|v| (v - probes[0]).abs() > 0.05), "the probe does not move through the field");
    }

    #[test]
    fn displace_kinds_move_points_differently() {
        let pts = Value::Geometry(Arc::new(Points::new((0..64).map(|k| [k as f32 * 0.1, 1.0, 0.5]).collect(), vec![[1.0; 4]; 64])));
        let run = |kind: f64| {
            let mut d = displace(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            let mut o = vec![Value::None];
            d.process(&Cx::at(0.0, 0.016, 0), &params("geometry.noise", &[("kind", kind)]), &[&pts], &mut o);
            o[0].geometry().unwrap().pos.clone()
        };
        assert_ne!(run(0.0), run(3.0));
    }

    #[test]
    fn transforms_compose_as_expected() {
        let x = Xform::new([0.0, std::f32::consts::FRAC_PI_2, 0.0], 2.0, [0.0, 1.0, 0.0]);
        let q = x.apply([1.0, 0.0, 0.0]);
        assert!(q[0].abs() < 1e-5 && (q[1] - 1.0).abs() < 1e-5 && (q[2] + 2.0).abs() < 1e-5, "{q:?}");
    }

    #[test]
    fn a_sphere_renders_in_the_middle_only() {
        let s = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 };
        let mut sp = sphere(&s);
        let mut o = vec![Value::None];
        sp.process(&Cx::at(0.0, 0.016, 0), &[500.0, 1.0], &[], &mut o);
        assert_eq!(o[0].geometry().map(|g| g.pos.len()), Some(500));
        let mut r = render(&s);
        let mut t = vec![Value::None];
        r.process(&Cx::at(0.0, 0.016, 0), &[4.0, 50.0, 2.0, 1.0, 1.0, 1.0, 64.0, 64.0], &[&o[0]], &mut t);
        let img = t[0].texture().unwrap();
        assert!(img.mean()[0] > 0.01);
        assert_eq!(img.luma(0, 0), 0.0);
    }
}
