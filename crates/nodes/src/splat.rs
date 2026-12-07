//! Gaussian-splat nodes on the render clock: generators, transforms, cropping, floater cleanup
//! and a renderer that projects each 3D Gaussian's covariance to the screen (EWA splatting) and
//! blends them back to front.
//!
//! The renderer is the CPU reference: the wgpu renderer with GPU sorting (roadmap phase 6) must
//! match it on the same scene.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use weavecraft_splat_gpu::{Gaussian, Mode as GpuMode, RenderOptions, View};

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::geometry::{Camera, Xform, xform_params};
use crate::value::MAX_SPLATS;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Rng, Setup, Splat, Splats, Value, count, ctl, input, pv, set, side};

const fn place() -> Place {
    Place { family: Family::Splat, workspace: Workspace::Splat, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("splat.blob", "Splat Cloud", place(), "A cloud of coloured Gaussians in a sphere, for testing and looks.", blob)
            .o("splats", K::Splat)
            .p("count", "Splats", 3000.0, 1.0, 200_000.0)
            .p("radius", "Radius", 1.0, 0.01, 100.0)
            .plog("size", "Splat size", 0.04, 0.001, 10.0)
            .p("opacity", "Opacity", 0.8, 0.0, 1.0)
            .p("seed", "Seed", 1.0, 0.0, 1.0e6),
    );
    v.push(
        NodeDef::new("splat.from_points", "Points to Splats", place(), "One round Gaussian per point, in the point's colour.", from_points)
            .i("points", K::Geometry)
            .o("splats", K::Splat)
            .plog("size", "Splat size", 0.03, 0.001, 10.0)
            .p("opacity", "Opacity", 0.9, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("splat.transform", "Splat Transform", place(), "Rotates, scales and moves splats, turning each Gaussian with them.", transform)
            .i("splats", K::Splat)
            .i("spin", K::Control)
            .o("splats", K::Splat)
            .p("rx", "Rotate X (°)", 0.0, -3600.0, 3600.0)
            .p("ry", "Rotate Y (°)", 0.0, -3600.0, 3600.0)
            .p("rz", "Rotate Z (°)", 0.0, -3600.0, 3600.0)
            .plog("scale", "Scale", 1.0, 0.001, 1000.0)
            .p("tx", "Move X", 0.0, -1000.0, 1000.0)
            .p("ty", "Move Y", 0.0, -1000.0, 1000.0)
            .p("tz", "Move Z", 0.0, -1000.0, 1000.0),
    );
    v.push(
        NodeDef::new("splat.crop", "Splat Crop", place(), "Keeps the splats inside (or outside) a box.", crop)
            .i("splats", K::Splat)
            .o("splats", K::Splat)
            .p("x", "Centre X", 0.0, -1000.0, 1000.0)
            .p("y", "Centre Y", 0.0, -1000.0, 1000.0)
            .p("z", "Centre Z", 0.0, -1000.0, 1000.0)
            .p("sx", "Size X", 1.0, 0.0, 2000.0)
            .p("sy", "Size Y", 1.0, 0.0, 2000.0)
            .p("sz", "Size Z", 1.0, 0.0, 2000.0)
            .c("keep", "Keep", 0, &["Inside", "Outside"]),
    );
    v.push(
        NodeDef::new("splat.clean", "Remove Floaters", place(), "Drops faint, oversized and far-away splats.", clean)
            .i("splats", K::Splat)
            .o("splats", K::Splat)
            .p("min_opacity", "Min opacity", 0.05, 0.0, 1.0)
            .plog("max_size", "Max size", 1.0, 0.001, 100.0)
            .p("max_distance", "Max distance from centre", 100.0, 0.0, 10_000.0),
    );
    v.push(
        NodeDef::new("splat.render", "Render Splats", place(), "Draws splats through a perspective camera that can orbit.", render)
            .i("splats", K::Splat)
            .i("orbit", K::Control)
            .o("out", K::Texture)
            .p("distance", "Camera distance", 3.5, 0.1, 1000.0)
            .p("fov", "Field of view (°)", 50.0, 5.0, 150.0)
            .p("orbit", "Orbit (°)", 0.0, -3600.0, 3600.0)
            .p("tilt", "Tilt (°)", 15.0, -89.0, 89.0)
            .p("bg", "Background", 0.0, 0.0, 1.0)
            .size()
            .c("engine", "Draw on", 0, &["GPU (CPU when there is none)", "CPU"])
            .c("transparency", "Transparency", 0, &["Sorted", "Stochastic (sort-free)", "Automatic"])
            .c("antialias", "Anti-aliased splats", 0, &["Off", "On"]),
    );
}

fn emit(o: &mut [Value], s: Splats) {
    set(o, 0, Value::Splat(Arc::new(s)));
}

// --- quaternions (w, x, y, z) ---

fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n.is_finite() && n > 1e-12 { q.map(|v| v / n) } else { [1.0, 0.0, 0.0, 0.0] }
}

fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn quat_to_mat(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [w, x, y, z] = quat_normalize(q);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// The quaternion of a pure rotation matrix.
fn mat_to_quat(m: [[f32; 3]; 3]) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).max(1e-12).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    };
    quat_normalize(q)
}

/// A colour around the hue wheel.
fn hue(t: f32) -> [f32; 3] {
    let t = t.rem_euclid(1.0) * 6.0;
    let f = |k: f32| {
        let x = (t + k).rem_euclid(6.0);
        (x - 3.0).abs().clamp(1.0, 2.0) - 1.0
    };
    [f(0.0), f(4.0), f(2.0)]
}

// --- generators ---

struct Blob;

fn blob(_: &Setup) -> Box<dyn Processor> {
    Box::new(Blob)
}

/// `n` splats in a ball of radius `r`.
pub(crate) fn cloud(n: usize, r: f32, size: f32, opacity: f32, seed: u64) -> Splats {
    let n = n.min(MAX_SPLATS);
    let mut rng = Rng::new(seed);
    let mut items = Vec::with_capacity(n);
    while items.len() < n {
        let p = [rng.signed() as f32, rng.signed() as f32, rng.signed() as f32];
        let d2 = p[0] * p[0] + p[1] * p[1] + p[2] * p[2];
        if d2 > 1.0 {
            continue;
        }
        let rot = quat_normalize([rng.signed() as f32, rng.signed() as f32, rng.signed() as f32, rng.signed() as f32]);
        let stretch = 1.0 + 2.0 * rng.unit() as f32;
        let c = hue(p[1] * 0.35 + d2.sqrt() * 0.4 + 0.55);
        items.push(Splat {
            pos: p.map(|v| v * r),
            scale: [size * stretch, size, size * (0.4 + 0.6 * rng.unit() as f32)],
            rot,
            color: [c[0] * 0.85 + 0.1, c[1] * 0.85 + 0.1, c[2] * 0.85 + 0.1],
            opacity,
        });
    }
    Splats { items }
}

impl Processor for Blob {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        emit(o, cloud(count(pv(p, 0), 200_000).max(1), pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) as u64));
    }
}

struct FromPoints;

fn from_points(_: &Setup) -> Box<dyn Processor> {
    Box::new(FromPoints)
}

impl Processor for FromPoints {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(g) = input(i, 0).geometry() else { return };
        let (size, opacity) = (pv(p, 0) as f32, pv(p, 1) as f32);
        let items = g
            .pos
            .iter()
            .take(MAX_SPLATS)
            .enumerate()
            .map(|(k, q)| {
                let c = g.color.get(k).copied().unwrap_or([1.0; 4]);
                Splat { pos: *q, scale: [size; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [c[0], c[1], c[2]], opacity: opacity * c[3] }
            })
            .collect();
        emit(o, Splats { items });
    }
}

// --- edits ---

struct Transform;

fn transform(_: &Setup) -> Box<dyn Processor> {
    Box::new(Transform)
}

/// The rotation part of `x` without its uniform scale, and the scale.
fn rotation_of(x: &Xform) -> ([[f32; 3]; 3], f32) {
    let s = (x.m[0][0] * x.m[0][0] + x.m[1][0] * x.m[1][0] + x.m[2][0] * x.m[2][0]).sqrt();
    let s = if s.is_finite() && s > 1e-12 { s } else { 1.0 };
    (x.m.map(|row| row.map(|v| v / s)), s)
}

impl Processor for Transform {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).splats() else { return };
        let x = xform_params(p, 0, ctl(i, 1, 0.0) as f32);
        let (r, s) = rotation_of(&x);
        let q = mat_to_quat(r);
        let items = src
            .items
            .iter()
            .map(|sp| Splat { pos: x.apply(sp.pos), scale: sp.scale.map(|v| v * s), rot: quat_normalize(quat_mul(q, sp.rot)), ..*sp })
            .collect();
        emit(o, Splats { items });
    }
}

struct Crop;

fn crop(_: &Setup) -> Box<dyn Processor> {
    Box::new(Crop)
}

impl Processor for Crop {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).splats() else { return };
        let c = [pv(p, 0) as f32, pv(p, 1) as f32, pv(p, 2) as f32];
        let half = [pv(p, 3) as f32 * 0.5, pv(p, 4) as f32 * 0.5, pv(p, 5) as f32 * 0.5];
        let outside = pv(p, 6) >= 0.5;
        let items = src
            .items
            .iter()
            .filter(|s| {
                let inside = s.pos.iter().zip(c).zip(half).all(|((v, c), h)| (v - c).abs() <= h);
                inside != outside
            })
            .copied()
            .collect();
        emit(o, Splats { items });
    }
}

struct Clean;

fn clean(_: &Setup) -> Box<dyn Processor> {
    Box::new(Clean)
}

impl Processor for Clean {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).splats() else { return };
        let (min_a, max_s, max_d) = (pv(p, 0) as f32, pv(p, 1) as f32, pv(p, 2) as f32);
        let items = src
            .items
            .iter()
            .filter(|s| {
                let size = s.scale.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let d = (s.pos[0] * s.pos[0] + s.pos[1] * s.pos[1] + s.pos[2] * s.pos[2]).sqrt();
                s.opacity >= min_a && size <= max_s && d <= max_d && s.pos.iter().all(|v| v.is_finite())
            })
            .copied()
            .collect();
        emit(o, Splats { items });
    }
}

// --- renderer ---

/// One splat ready to draw: screen centre, inverse 2D covariance, extent, colour, depth.
struct Projected {
    x: f32,
    y: f32,
    conic: [f32; 3],
    radius: f32,
    color: [f32; 3],
    opacity: f32,
    depth: f32,
}

type M3 = [[f32; 3]; 3];

/// `a` times the transpose of `b`.
fn mul_bt(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|r| std::array::from_fn(|c| a[r][0] * b[c][0] + a[r][1] * b[c][1] + a[r][2] * b[c][2]))
}

/// Projects one splat seen through `view` (a camera rotation) and `cam`. With `antialias`, the
/// low-pass that widens a splat lowers its opacity so its total weight stays the same.
fn project(s: &Splat, view: &Xform, cam: &Camera, antialias: bool) -> Option<Projected> {
    let pv_ = view.apply(s.pos);
    let (x, y, z) = cam.project(pv_)?;
    // 3D covariance Σ = M Mᵀ with M = V R S
    let r = quat_to_mat(s.rot);
    let cols: [[f32; 3]; 3] = std::array::from_fn(|b| view.rotate([r[0][b], r[1][b], r[2][b]]));
    let m: M3 = std::array::from_fn(|a| std::array::from_fn(|b| cols[b][a] * s.scale[b].abs().min(1.0e3)));
    let sig = mul_bt(&m, &m);
    // the projection's Jacobian at the splat (screen y points down)
    let (tx, ty, tz) = (pv_[0], pv_[1], z);
    let f = cam.focal;
    let j = [[f / tz, 0.0, -f * tx / (tz * tz)], [0.0, -f / tz, f * ty / (tz * tz)]];
    let js: [[f32; 3]; 2] = std::array::from_fn(|a| std::array::from_fn(|l| j[a][0] * sig[0][l] + j[a][1] * sig[1][l] + j[a][2] * sig[2][l]));
    let c2 = |a: usize, b: usize| js[a][0] * j[b][0] + js[a][1] * j[b][1] + js[a][2] * j[b][2];
    // a small low-pass keeps sub-pixel splats visible
    let (a, b, c) = (c2(0, 0) + 0.3, c2(0, 1), c2(1, 1) + 0.3);
    let det = a * c - b * b;
    if !det.is_finite() || det <= 1e-12 {
        return None;
    }
    let mid = 0.5 * (a + c);
    let lambda = mid + (mid * mid - det).max(0.0).sqrt();
    let radius = (3.0 * lambda.sqrt()).min(128.0);
    let mut opacity = s.opacity.clamp(0.0, 1.0);
    if antialias {
        let (a0, b0, c0) = (c2(0, 0), c2(0, 1), c2(1, 1));
        opacity *= ((a0 * c0 - b0 * b0).max(0.0) / det).sqrt();
    }
    radius.is_finite().then_some(Projected { x, y, conic: [c / det, -b / det, a / det], radius, color: s.color, opacity, depth: z })
}

/// Draws `splats` into a `w`×`h` image, back to front.
pub(crate) fn rasterize(splats: &Splats, w: u32, h: u32, view: &Xform, cam: &Camera, bg: f32, antialias: bool) -> Image {
    let mut img = Image::filled(w, h, [bg, bg, bg, 1.0]);
    let mut list: Vec<Projected> = splats.items.iter().take(MAX_SPLATS).filter_map(|s| project(s, view, cam, antialias)).collect();
    list.sort_by(|a, b| b.depth.total_cmp(&a.depth));
    let (wi, hi) = (i64::from(w), i64::from(h));
    for s in &list {
        let (x0, x1) = (((s.x - s.radius).floor() as i64).max(0), ((s.x + s.radius).ceil() as i64).min(wi - 1));
        let (y0, y1) = (((s.y - s.radius).floor() as i64).max(0), ((s.y + s.radius).ceil() as i64).min(hi - 1));
        for py in y0..=y1 {
            for px in x0..=x1 {
                let (dx, dy) = (px as f32 + 0.5 - s.x, py as f32 + 0.5 - s.y);
                let power = -0.5 * (s.conic[0] * dx * dx + s.conic[2] * dy * dy) - s.conic[1] * dx * dy;
                if power > 0.0 {
                    continue;
                }
                let alpha = (s.opacity * power.exp()).min(0.99);
                if alpha < 1.0 / 255.0 {
                    continue;
                }
                if let Some(d) = img.px.get_mut(py as usize * w as usize + px as usize) {
                    for (dst, c) in d.iter_mut().zip(s.color) {
                        *dst = c * alpha + *dst * (1.0 - alpha);
                    }
                }
            }
        }
    }
    img
}

// --- orbit view (the viewer's camera) ---

/// A camera orbiting a target point: what the Splat workspace's viewer looks through. Angles are
/// in radians: `orbit` turns about the vertical axis, `tilt` looks down (positive) or up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitView {
    pub orbit: f32,
    pub tilt: f32,
    pub target: [f32; 3],
    pub distance: f32,
    pub fov_deg: f32,
}

impl Default for OrbitView {
    fn default() -> Self {
        OrbitView { orbit: 0.5, tilt: 0.3, target: [0.0; 3], distance: 4.0, fov_deg: 50.0 }
    }
}

impl OrbitView {
    /// The view with every number made usable: finite, tilt short of straight up or down.
    pub fn sanitized(mut self) -> OrbitView {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.orbit = fin(self.orbit, 0.0);
        self.tilt = fin(self.tilt, 0.0).clamp(-1.55, 1.55);
        self.target = self.target.map(|v| fin(v, 0.0));
        self.distance = fin(self.distance, 4.0).clamp(1e-3, 1.0e6);
        self.fov_deg = fin(self.fov_deg, 50.0).clamp(5.0, 150.0);
        self
    }

    fn xform(&self) -> Xform {
        let v = self.sanitized();
        let r = Xform::new([v.tilt, v.orbit, 0.0], 1.0, [0.0; 3]);
        let t = r.rotate(v.target).map(|c| -c);
        Xform { m: r.m, t }
    }

    fn camera(&self, w: u32, h: u32) -> Camera {
        let v = self.sanitized();
        Camera::new(w, h, f64::from(v.distance), f64::from(v.fov_deg))
    }

    /// The graphics-card renderer's view for a `w`×`h` picture.
    pub fn gpu_view(&self, w: u32, h: u32) -> View {
        gpu_view(&self.xform(), &self.camera(w, h))
    }

    /// Where the eye is, in world space.
    pub fn eye(&self) -> [f32; 3] {
        let v = self.sanitized();
        let m = Xform::new([v.tilt, v.orbit, 0.0], 1.0, [0.0; 3]).m;
        [v.target[0] - v.distance * m[2][0], v.target[1] - v.distance * m[2][1], v.target[2] - v.distance * m[2][2]]
    }

    /// The pixel a world point lands on in a `w`×`h` picture, and its depth, or `None` behind the eye.
    pub fn project(&self, w: u32, h: u32, p: [f32; 3]) -> Option<([f32; 2], f32)> {
        let (x, y, z) = self.camera(w, h).project(self.xform().apply(p))?;
        Some(([x, y], z))
    }

    /// The eye and the unit direction of the ray through pixel `px` of a `w`×`h` picture.
    pub fn ray(&self, w: u32, h: u32, px: [f32; 2]) -> ([f32; 3], [f32; 3]) {
        let cam = self.camera(w, h);
        let m = self.xform().m;
        let c = [(px[0] - cam.cx) / cam.focal, -(px[1] - cam.cy) / cam.focal, 1.0];
        let n = (c[0] * c[0] + c[1] * c[1] + 1.0).sqrt();
        let c = c.map(|v| v / n);
        // world direction = Rᵀ c
        (self.eye(), std::array::from_fn(|i| m[0][i] * c[0] + m[1][i] * c[1] + m[2][i] * c[2]))
    }

    /// Pans the target by `dx`, `dy` picture pixels (as if dragging the scene) in a `h`-pixel-high picture.
    pub fn pan(&mut self, dx: f32, dy: f32, h: u32) {
        let v = self.sanitized();
        let cam = Camera::new(1, h.max(1), f64::from(v.distance), f64::from(v.fov_deg));
        let per_px = v.distance / cam.focal.max(1e-3);
        let m = Xform::new([v.tilt, v.orbit, 0.0], 1.0, [0.0; 3]).m;
        // the screen's right and up axes in world space are the first two rows of the rotation
        self.target = std::array::from_fn(|i| v.target[i] - (m[0][i] * dx - m[1][i] * dy) * per_px);
    }
}

/// Draws `splats` as seen from `view` into a `w`×`h` picture on a grey background (the CPU
/// reference renderer).
pub fn render_orbit(splats: &Splats, view: &OrbitView, w: u32, h: u32, bg: f32) -> Image {
    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
    rasterize(splats, w, h, &view.xform(), &view.camera(w, h), bg, false)
}

/// The GPU form of a splat.
pub(crate) fn gaussian(s: &Splat) -> Gaussian {
    Gaussian { pos: s.pos, scale: s.scale, rot: s.rot, color: s.color, opacity: s.opacity }
}

/// The GPU view for the CPU reference's `view` and `cam`.
fn gpu_view(view: &Xform, cam: &Camera) -> View {
    View { m: view.m, t: view.t, focal: cam.focal, cx: cam.cx, cy: cam.cy, distance: cam.distance }
}

/// Draws `splats` on the GPU; `None` when there is no GPU (or it failed), so the caller draws
/// on the CPU. `key` identifies the splats (the upload is skipped when it has not changed).
pub(crate) fn rasterize_gpu(key: u64, splats: &Splats, (w, h): (u32, u32), view: &Xform, cam: &Camera, bg: f32, opts: GpuDraw) -> Option<Image> {
    let o = RenderOptions { width: w, height: h, background: bg, antialias: opts.antialias, mode: opts.mode, samples: 16, moving: opts.moving, seed: 1 };
    let frame = weavecraft_splat_gpu::with_shared(|r| {
        if r.uploaded_key() != Some(key) {
            let items: Vec<Gaussian> = splats.items.iter().take(MAX_SPLATS).map(gaussian).collect();
            r.upload_keyed(key, &items)?;
        }
        r.render(&gpu_view(view, cam), &o)
    });
    match frame {
        Ok(f) if f.px.len() == w as usize * h as usize => Some(Image { width: w, height: h, px: f.px }),
        Ok(_) => None,
        Err(e) => {
            log::debug!("splat render on the CPU: {e}");
            None
        }
    }
}

/// How the GPU draws: transparency mode, anti-aliasing, and whether the view is moving.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GpuDraw {
    pub mode: GpuMode,
    pub antialias: bool,
    pub moving: bool,
}

/// Tells renderers apart, so two nodes' uploads never share a key.
static NEXT_RENDER: AtomicU64 = AtomicU64::new(1);

struct Render {
    id: u64,
    /// The splats last drawn, held so their address (part of the upload key) is not reused.
    last: Option<Arc<Splats>>,
    /// The last frame's view, to tell when the view moves.
    last_view: Option<(Xform, [f32; 2])>,
}

fn render(_: &Setup) -> Box<dyn Processor> {
    Box::new(Render { id: NEXT_RENDER.fetch_add(1, Ordering::Relaxed), last: None, last_view: None })
}

impl Processor for Render {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 5)), side(pv(p, 6)));
        let cam = Camera::new(w, h, pv(p, 0), pv(p, 1));
        let orbit = (ctl(i, 1, 0.0) + pv(p, 2)) as f32;
        let view = Xform::new([(pv(p, 3) as f32).to_radians(), orbit.to_radians(), 0.0], 1.0, [0.0; 3]);
        let bg = pv(p, 4) as f32;
        let on_gpu = pv(p, 7) < 0.5;
        let mode = match pv(p, 8).round() as i64 {
            1 => GpuMode::Stochastic,
            2 => GpuMode::Auto,
            _ => GpuMode::Sorted,
        };
        let antialias = pv(p, 9) >= 0.5;
        let now = (view, [cam.focal, cam.distance]);
        let moving = self.last_view.is_some_and(|l| l != now);
        self.last_view = Some(now);
        let img = match input(i, 0) {
            Value::Splat(s) => {
                if !self.last.as_ref().is_some_and(|l| Arc::ptr_eq(l, s)) {
                    self.last = Some(Arc::clone(s));
                }
                let key = (Arc::as_ptr(s) as usize as u64) ^ (self.id << 48) ^ (s.items.len() as u64).rotate_left(24);
                let gpu = if on_gpu { rasterize_gpu(key, s, (w, h), &view, &cam, bg, GpuDraw { mode, antialias, moving }) } else { None };
                gpu.unwrap_or_else(|| rasterize(s, w, h, &view, &cam, bg, antialias))
            }
            _ => Image::filled(w, h, [bg, bg, bg, 1.0]),
        };
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quaternions_round_trip_through_matrices() {
        let q = quat_normalize([0.9, 0.1, -0.3, 0.2]);
        let back = mat_to_quat(quat_to_mat(q));
        let same = (0..4).all(|k| (q[k] - back[k]).abs() < 1e-4) || (0..4).all(|k| (q[k] + back[k]).abs() < 1e-4);
        assert!(same, "{q:?} {back:?}");
    }

    #[test]
    fn a_single_splat_draws_a_round_blob_at_the_centre() {
        let s = Splats { items: vec![Splat { pos: [0.0; 3], scale: [0.2; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [1.0, 0.0, 0.0], opacity: 1.0 }] };
        let cam = Camera::new(64, 64, 3.0, 50.0);
        let img = rasterize(&s, 64, 64, &Xform::new([0.0; 3], 1.0, [0.0; 3]), &cam, 0.0, false);
        assert!(img.get(32, 32)[0] > 0.9);
        assert!(img.get(2, 2)[0] < 0.01);
        // pixels 26 and 37 have their centres 5.5 px either side of the splat at x = 32
        let (l, r) = (img.get(26, 32)[0], img.get(37, 32)[0]);
        assert!((l - r).abs() < 0.02, "{l} {r}");
    }

    #[test]
    fn the_orbit_view_projects_and_picks_consistently() {
        let v = OrbitView { orbit: 0.7, tilt: -0.4, target: [0.5, -0.2, 1.0], distance: 5.0, fov_deg: 60.0 };
        // the target is at the middle of the picture, at the orbit distance
        let ([x, y], z) = v.project(200, 100, v.target).unwrap();
        assert!((x - 100.0).abs() < 1e-3 && (y - 50.0).abs() < 1e-3 && (z - 5.0).abs() < 1e-3);
        // a ray through the pixel of a point passes through that point
        let p = [1.0, 0.3, -0.5];
        let ([px, py], _) = v.project(200, 100, p).unwrap();
        let (o, d) = v.ray(200, 100, [px, py]);
        let t = (0..3).map(|i| (p[i] - o[i]) * d[i]).sum::<f32>();
        let miss: f32 = (0..3).map(|i| (o[i] + d[i] * t - p[i]).powi(2)).sum::<f32>().sqrt();
        assert!(miss < 1e-3, "{miss}");
        // dragging the scene by (30, -10) pixels moves what was at the target there
        let mut moved = v;
        moved.pan(30.0, -10.0, 100);
        let ([qx, qy], _) = moved.project(200, 100, v.target).unwrap();
        assert!((qx - 130.0).abs() < 0.5 && (qy - 40.0).abs() < 0.5, "{qx} {qy}");
    }

    #[test]
    fn crop_and_clean_drop_what_they_should() {
        let c = cloud(500, 1.0, 0.05, 0.8, 4);
        assert_eq!(c.items.len(), 500);
        let mut o = vec![Value::None];
        let v = Value::Splat(Arc::new(c));
        Crop.process(&Cx::at(0.0, 0.0, 0), &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0], &[&v], &mut o);
        let inside = o[0].splats().map_or(0, |s| s.items.len());
        assert!(inside > 10 && inside < 500, "{inside}");
        Clean.process(&Cx::at(0.0, 0.0, 0), &[0.9, 1.0, 100.0], &[&v], &mut o);
        assert_eq!(o[0].splats().map(|s| s.items.len()), Some(0));
    }

    /// The GPU renderer draws what the CPU reference draws. The CPU draws the splats as the GPU
    /// stores them (half-float scales, 8-bit colour), so the comparison is like for like; what
    /// remains is float rounding and the 16-bit target some GPUs blend in.
    #[test]
    fn the_gpu_renderer_matches_the_cpu_reference() {
        let src = cloud(4000, 1.0, 0.05, 0.8, 11);
        let stored = Splats {
            items: src
                .items
                .iter()
                .map(|s| {
                    let q = weavecraft_splat_gpu::pack::quantized(&gaussian(s));
                    Splat { pos: q.pos, scale: q.scale, rot: q.rot, color: q.color, opacity: q.opacity }
                })
                .collect(),
        };
        let (w, h) = (160, 120);
        let cam = Camera::new(w, h, 3.5, 50.0);
        for (orbit, antialias) in [(0.0f32, false), (40.0, false), (130.0, true)] {
            let view = Xform::new([15f32.to_radians(), orbit.to_radians(), 0.0], 1.0, [0.0; 3]);
            let cpu = rasterize(&stored, w, h, &view, &cam, 0.1, antialias);
            let Some(gpu) = rasterize_gpu(1000 + orbit as u64, &src, (w, h), &view, &cam, 0.1, GpuDraw { mode: GpuMode::Sorted, antialias, moving: false })
            else {
                eprintln!("no GPU on this machine: only the CPU renderer was checked");
                return;
            };
            let (mut sum, mut worst) = (0.0f32, 0.0f32);
            for (a, b) in cpu.px.iter().zip(&gpu.px) {
                for k in 0..3 {
                    let d = (a[k] - b[k]).abs();
                    sum += d;
                    worst = worst.max(d);
                }
            }
            let mean = sum / (cpu.px.len() * 3) as f32;
            assert!(mean < 0.004 && worst < 0.08, "orbit {orbit}, antialias {antialias}: mean {mean}, worst {worst}");
            assert!(gpu.px.iter().any(|p| p[0] > 0.3), "the GPU image is not empty");
        }
    }

    #[test]
    fn the_render_node_falls_back_to_the_cpu_when_asked() {
        let v = Value::Splat(Arc::new(cloud(300, 1.0, 0.05, 0.8, 2)));
        let mut o = vec![Value::None];
        let mut r = render(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        // distance, fov, orbit, tilt, bg, width, height, engine (CPU), transparency, antialias
        r.process(&Cx::at(0.0, 0.0, 0), &[3.5, 50.0, 0.0, 15.0, 0.0, 32.0, 24.0, 1.0, 0.0, 1.0], &[&v], &mut o);
        let Value::Texture(img) = &o[0] else { panic!("no image") };
        assert_eq!((img.width, img.height), (32, 24));
        assert!(img.px.iter().any(|p| p[0] > 0.05));
    }
}
