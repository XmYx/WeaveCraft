//! Texture nodes on the render clock: generators, compositing, transforms, colour, feedback,
//! audio and spectrum viewers and the texture output.
//!
//! Phase 2 renders on the CPU so every node is testable headless; the wgpu path (craft-gpu)
//! replaces the per-pixel loops behind the same node types (docs/ROADMAP.md, M2 slice 5).

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set, side};

const fn place() -> Place {
    Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("texture.solid", "Solid Colour", place(), "A texture of one colour.", solid)
            .o("out", K::Texture)
            .p("r", "Red", 0.1, 0.0, 1.0)
            .p("g", "Green", 0.1, 0.0, 1.0)
            .p("b", "Blue", 0.12, 0.0, 1.0)
            .p("a", "Alpha", 1.0, 0.0, 1.0)
            .size(),
    );
    v.push(
        NodeDef::new(
            "texture.gradient",
            "Gradient",
            place(),
            "A two-colour ramp: horizontal, vertical, radial, angular or diamond, turned by an angle, repeated, mirrored or held at its ends.",
            gradient,
        )
        .i("offset", K::Control)
        .o("out", K::Texture)
        .c("shape", "Shape", 0, &["Horizontal", "Vertical", "Radial", "Angular", "Diamond"])
        .p("r0", "From red", 0.02, 0.0, 1.0)
        .p("g0", "From green", 0.02, 0.0, 1.0)
        .p("b0", "From blue", 0.1, 0.0, 1.0)
        .p("r1", "To red", 0.5, 0.0, 1.0)
        .p("g1", "To green", 0.1, 0.0, 1.0)
        .p("b1", "To blue", 0.4, 0.0, 1.0)
        .p("angle", "Angle (°)", 0.0, -3600.0, 3600.0)
        .c("ends", "Ends", 0, &["Repeat", "Mirror", "Hold"])
        .size(),
    );
    v.push(
        NodeDef::new(
            "texture.noise",
            "Noise",
            place(),
            "Animated noise: value, gradient, simplex or cellular, layered smooth, ridged or turbulent, in grey or between two colours.",
            noise,
        )
        .i("speed", K::Control)
        .i("x", K::Control)
        .i("y", K::Control)
        .o("out", K::Texture)
        .plog("scale", "Scale", 4.0, 0.1, 200.0)
        .p("speed", "Speed", 0.3, 0.0, 20.0)
        .p("octaves", "Octaves", 3.0, 1.0, 8.0)
        .p("seed", "Seed", 0.0, 0.0, 1.0e6)
        .c("kind", "Kind", 0, crate::noise::KINDS)
        .c("layering", "Layering", 0, crate::noise::LAYERINGS)
        .p("roughness", "Roughness", 0.5, 0.0, 1.0)
        .p("lacunarity", "Lacunarity", 2.0, 1.0, 4.0)
        .p("x", "Move X", 0.0, -1.0e4, 1.0e4)
        .p("y", "Move Y", 0.0, -1.0e4, 1.0e4)
        .p("r0", "Low red", 0.0, 0.0, 1.0)
        .p("g0", "Low green", 0.0, 0.0, 1.0)
        .p("b0", "Low blue", 0.0, 0.0, 1.0)
        .p("r1", "High red", 1.0, 0.0, 1.0)
        .p("g1", "High green", 1.0, 0.0, 1.0)
        .p("b1", "High blue", 1.0, 0.0, 1.0)
        .size(),
    );
    v.push(
        NodeDef::new(
            "texture.shape",
            "Shape",
            place(),
            "A soft-edged circle, rectangle, rounded rectangle, ring, polygon or star, turned and stretched; its radius and position can follow control inputs.",
            shape,
        )
            .i("radius", K::Control)
            .i("x", K::Control)
            .i("y", K::Control)
            .o("out", K::Texture)
            .p("x", "X", 0.5, -1.0, 2.0)
            .p("y", "Y", 0.5, -1.0, 2.0)
            .p("radius", "Radius", 0.2, 0.0, 2.0)
            .p("soft", "Softness", 0.02, 0.0, 1.0)
            .p("r", "Red", 1.0, 0.0, 1.0)
            .p("g", "Green", 0.55, 0.0, 1.0)
            .p("b", "Blue", 0.2, 0.0, 1.0)
            .c("kind", "Kind", 0, crate::patterns::SHAPE_KINDS)
            .p("sides", "Points", 5.0, 3.0, 64.0)
            .p("inner", "Inner radius", 0.5, 0.0, 1.0)
            .p("corner", "Corner radius", 0.25, 0.0, 1.0)
            .p("rotate", "Rotate (°)", 0.0, -3600.0, 3600.0)
            .plog("stretch", "Stretch", 1.0, 0.05, 20.0)
            .size(),
    );
    v.push(
        NodeDef::new("texture.blend", "Blend", place(), "Composites b over a with a blend mode and amount.", blend)
            .i("a", K::Texture)
            .i("b", K::Texture)
            .i("amount", K::Control)
            .o("out", K::Texture)
            .c(
                "mode",
                "Mode",
                0,
                &[
                    "Over",
                    "Add",
                    "Multiply",
                    "Screen",
                    "Difference",
                    "Overlay",
                    "Soft light",
                    "Hard light",
                    "Lighten",
                    "Darken",
                    "Subtract",
                    "Colour dodge",
                    "Colour burn",
                ],
            )
            .p("amount", "Amount", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("texture.transform", "Transform", place(), "Moves, scales and rotates a texture.", transform)
            .i("in", K::Texture)
            .i("rotate", K::Control)
            .o("out", K::Texture)
            .p("x", "Move X", 0.0, -2.0, 2.0)
            .p("y", "Move Y", 0.0, -2.0, 2.0)
            .plog("scale", "Scale", 1.0, 0.01, 100.0)
            .p("rotate", "Rotate (°)", 0.0, -3600.0, 3600.0)
            .c("edge", "Edges", 0, &["Transparent", "Repeat"]),
    );
    v.push(
        NodeDef::new("texture.levels", "Levels", place(), "Brightness, contrast, saturation and hue.", levels)
            .i("in", K::Texture)
            .i("brightness", K::Control)
            .o("out", K::Texture)
            .p("brightness", "Brightness", 0.0, -1.0, 1.0)
            .p("contrast", "Contrast", 1.0, 0.0, 4.0)
            .p("saturation", "Saturation", 1.0, 0.0, 4.0)
            .p("hue", "Hue shift (°)", 0.0, -180.0, 180.0)
            .c("invert", "Invert", 0, &["Off", "On"]),
    );
    v.push(
        NodeDef::new("texture.feedback", "Feedback", place(), "Mixes each frame with the last one, moved and faded: trails and tunnels.", feedback)
            .i("in", K::Texture)
            .o("out", K::Texture)
            .p("decay", "Decay", 0.9, 0.0, 0.999)
            .p("zoom", "Zoom", 1.01, 0.5, 2.0)
            .p("rotate", "Rotate (°)", 0.5, -45.0, 45.0),
    );
    v.push(
        NodeDef::new("texture.scope", "Scope", place(), "Draws the latest audio block as a waveform.", scope)
            .i("audio", K::Audio)
            .o("out", K::Texture)
            .p("gain", "Gain", 1.0, 0.0, 16.0)
            .p("r", "Red", 0.4, 0.0, 1.0)
            .p("g", "Green", 0.9, 0.0, 1.0)
            .p("b", "Blue", 1.0, 0.0, 1.0)
            .size(),
    );
    v.push(
        NodeDef::new("texture.spectrum", "Spectrum View", place(), "Draws a spectrum as bars on a log frequency axis.", spectrum_view)
            .i("spectrum", K::Spectrum)
            .o("out", K::Texture)
            .p("floor", "Floor (dB)", -90.0, -160.0, -10.0)
            .p("bars", "Bars", 64.0, 4.0, 512.0)
            .size(),
    );
    v.push(NodeDef::new("texture.out", "Texture Out", place(), "The document's video output.", out).i("in", K::Texture));
}

fn emit(o: &mut [Value], img: Image) {
    set(o, 0, Value::Texture(Arc::new(img)));
}

/// The width and height parameters at `w` and `w + 1`.
fn size(p: &[f64], w: usize) -> (u32, u32) {
    (side(pv(p, w)), side(pv(p, w + 1)))
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The centre of pixel `k` of a `w`-wide image, in normalized coordinates.
fn uv(k: usize, w: u32, h: u32) -> (f32, f32) {
    let w = w.max(1) as usize;
    (((k % w) as f32 + 0.5) / w as f32, ((k / w) as f32 + 0.5) / h.max(1) as f32)
}

// --- generators ---

struct Solid;

fn solid(_: &Setup) -> Box<dyn Processor> {
    Box::new(Solid)
}

impl Processor for Solid {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 4);
        emit(o, Image::filled(w, h, [pv(p, 0) as f32, pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32]));
    }
}

struct Gradient;

fn gradient(_: &Setup) -> Box<dyn Processor> {
    Box::new(Gradient)
}

impl Processor for Gradient {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 9);
        let a = [pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32];
        let b = [pv(p, 4) as f32, pv(p, 5) as f32, pv(p, 6) as f32];
        let shift = ctl(i, 0, 0.0) as f32;
        let shift = if shift.is_finite() { shift } else { 0.0 };
        let mode = count(pv(p, 0), 4);
        let angle = pv(p, 7) as f32;
        let turn = if angle.is_finite() { angle.clamp(-3600.0, 3600.0).to_radians() } else { 0.0 };
        let (sin, cos) = turn.sin_cos();
        let ends = count(pv(p, 8), 2);
        let aspect = w as f32 / h as f32;
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = uv(k, w, h);
            // about the centre, turned by the angle (the radial shape ignores it)
            let (cx_, cy) = (x - 0.5, y - 0.5);
            let (rx, ry) = (cx_ * cos + cy * sin, -cx_ * sin + cy * cos);
            let t = match mode {
                0 => rx + 0.5,
                1 => ry + 0.5,
                2 => ((cx_ * aspect).powi(2) + cy.powi(2)).sqrt() * 2.0,
                3 => (ry.atan2(rx * aspect) / std::f32::consts::TAU).rem_euclid(1.0),
                _ => ((rx * aspect).abs() + ry.abs()) * 2.0,
            };
            let t = (t + shift).clamp(-1.0e6, 1.0e6);
            let t = match ends {
                0 => t.rem_euclid(1.0),
                1 => 1.0 - ((t.rem_euclid(2.0)) - 1.0).abs(),
                _ => t.clamp(0.0, 1.0),
            };
            *px = [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t), 1.0];
        }
        emit(o, img);
    }
}

struct Noise;

fn noise(_: &Setup) -> Box<dyn Processor> {
    Box::new(Noise)
}

impl Processor for Noise {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 16);
        let scale = pv(p, 0) as f32;
        let z = (cx.time * ctl(i, 0, pv(p, 1))) as f32;
        let z = if z.is_finite() { z % 65_536.0 } else { 0.0 };
        let octaves = count(pv(p, 2), crate::noise::MAX_OCTAVES).max(1);
        let seed = pv(p, 3) as u64;
        let spec = crate::noise::Spec::new(pv(p, 4), pv(p, 5), pv(p, 2), pv(p, 6), pv(p, 7), pv(p, 3));
        // the first noise (value, smooth, default roughness and lacunarity) keeps its old look
        let legacy = spec.kind == crate::noise::Kind::Value
            && spec.layering == crate::noise::Layering::Fbm
            && (spec.roughness - 0.5).abs() < 1e-6
            && (spec.lacunarity - 2.0).abs() < 1e-6;
        let held = |v: f64| if v.is_finite() { v.clamp(-1.0e4, 1.0e4) as f32 } else { 0.0 };
        let (mx, my) = (held(ctl(i, 1, pv(p, 8))), held(ctl(i, 2, pv(p, 9))));
        let lo = [pv(p, 10) as f32, pv(p, 11) as f32, pv(p, 12) as f32];
        let hi = [pv(p, 13) as f32, pv(p, 14) as f32, pv(p, 15) as f32];
        let aspect = w as f32 / h as f32;
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = uv(k, w, h);
            let (x, y) = (x * scale * aspect + mx, y * scale + my);
            let n = if legacy { crate::noise::fractal(x, y, z, octaves, seed) } else { crate::noise::sample(&spec, x, y, z) };
            *px = [lerp(lo[0], hi[0], n), lerp(lo[1], hi[1], n), lerp(lo[2], hi[2], n), 1.0];
        }
        emit(o, img);
    }
}

struct Shape;

fn shape(_: &Setup) -> Box<dyn Processor> {
    Box::new(Shape)
}

impl Processor for Shape {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 13);
        let held = |v: f64, limit: f64| if v.is_finite() { v.clamp(-limit, limit) as f32 } else { 0.0 };
        let px_ = held(ctl(i, 1, pv(p, 0)), 100.0);
        let py = held(ctl(i, 2, pv(p, 1)), 100.0);
        let r = held(ctl(i, 0, pv(p, 2)), 4.0).max(0.0);
        let soft = (pv(p, 3) as f32).max(1e-4);
        let col = [pv(p, 4) as f32, pv(p, 5) as f32, pv(p, 6) as f32];
        let kind = count(pv(p, 7), crate::patterns::SHAPE_KINDS.len() - 1);
        let sides = count(pv(p, 8), 64).max(3);
        let (inner, corner) = (pv(p, 9) as f32, pv(p, 10) as f32);
        let (sin, cos) = held(pv(p, 11), 3600.0).to_radians().sin_cos();
        let stretch = held(pv(p, 12), 20.0).max(0.05);
        let aspect = w as f32 / h as f32;
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = uv(k, w, h);
            let (dx, dy) = ((x - px_) * aspect, y - py);
            // into the shape's own frame: turned back, then unstretched
            let (lx, ly) = ((dx * cos + dy * sin) / stretch, -dx * sin + dy * cos);
            let d = crate::patterns::shape_distance(kind, lx, ly, r, inner, corner, sides);
            let a = (-d / soft + 0.5).clamp(0.0, 1.0);
            *px = [col[0], col[1], col[2], if a.is_finite() { a } else { 0.0 }];
        }
        emit(o, img);
    }
}

// --- compositing and filters ---

struct Blend;

fn blend(_: &Setup) -> Box<dyn Processor> {
    Box::new(Blend)
}

impl Processor for Blend {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (a, b) = (input(i, 0).texture(), input(i, 1).texture());
        let amount = ctl(i, 2, pv(p, 1)).clamp(0.0, 1.0) as f32;
        let mode = count(pv(p, 0), 12);
        let Some(base) = a.or(b) else { return };
        let (w, h) = (base.width, base.height);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (u, v) = uv(k, w, h);
            let pa = a.map_or([0.0; 4], |t| t.sample(u, v));
            let pb = b.map_or([0.0; 4], |t| t.sample(u, v));
            let t = pb[3] * amount;
            let mut out = [0.0; 4];
            for ((o, x), y) in out.iter_mut().zip(pa).zip(pb).take(3) {
                let mixed = blend_mode(mode, x, y);
                *o = lerp(x, mixed, t);
            }
            out[3] = (pa[3] + t * (1.0 - pa[3])).clamp(0.0, 1.0);
            *px = out;
        }
        emit(o, img);
    }
}

/// Blend mode `mode` (the Blend node's choice order) of a base channel `x` under `y`.
pub(crate) fn blend_mode(mode: usize, x: f32, y: f32) -> f32 {
    let hard = |x: f32, y: f32| if y <= 0.5 { 2.0 * x * y } else { 1.0 - 2.0 * (1.0 - x) * (1.0 - y) };
    let r = match mode {
        0 => y,
        1 => x + y,
        2 => x * y,
        3 => 1.0 - (1.0 - x) * (1.0 - y),
        4 => (x - y).abs(),
        5 => hard(y, x),
        6 => (1.0 - 2.0 * y) * x * x + 2.0 * y * x,
        7 => hard(x, y),
        8 => x.max(y),
        9 => x.min(y),
        10 => (x - y).max(0.0),
        11 => {
            if y >= 1.0 {
                if x > 0.0 { 1.0 } else { 0.0 }
            } else {
                (x / (1.0 - y)).min(1.0)
            }
        }
        _ => {
            if y <= 0.0 {
                if x < 1.0 { 0.0 } else { 1.0 }
            } else {
                1.0 - ((1.0 - x) / y).min(1.0)
            }
        }
    };
    if r.is_finite() { r } else { 0.0 }
}

/// A move, a scale and a rotation (radians) about the centre.
#[derive(Clone, Copy)]
struct Affine {
    mx: f32,
    my: f32,
    scale: f32,
    rot: f32,
}

/// Samples `src` where the inverse of `t` takes `(u, v)`.
fn warp(src: &Image, u: f32, v: f32, t: Affine, repeat: bool) -> [f32; 4] {
    let aspect = src.width as f32 / src.height as f32;
    let (x, y) = ((u - 0.5 - t.mx) * aspect, v - 0.5 - t.my);
    let (s, c) = (-t.rot).sin_cos();
    let (x, y) = ((x * c - y * s) / t.scale, (x * s + y * c) / t.scale);
    let (u2, v2) = (x / aspect + 0.5, y + 0.5);
    if repeat {
        src.sample(u2.rem_euclid(1.0), v2.rem_euclid(1.0))
    } else if (0.0..=1.0).contains(&u2) && (0.0..=1.0).contains(&v2) {
        src.sample(u2, v2)
    } else {
        [0.0; 4]
    }
}

fn finite_or(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

struct Transform;

fn transform(_: &Setup) -> Box<dyn Processor> {
    Box::new(Transform)
}

impl Processor for Transform {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let rot = finite_or((ctl(i, 1, pv(p, 3)) as f32).to_radians(), 0.0);
        let t = Affine { mx: pv(p, 0) as f32, my: pv(p, 1) as f32, scale: (pv(p, 2) as f32).max(1e-3), rot };
        let repeat = pv(p, 4) >= 0.5;
        let (w, h) = (src.width, src.height);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (u, v) = uv(k, w, h);
            *px = warp(src, u, v, t, repeat);
        }
        emit(o, img);
    }
}

struct Levels;

fn levels(_: &Setup) -> Box<dyn Processor> {
    Box::new(Levels)
}

/// Rotates an RGB colour's hue by `deg` degrees about the grey axis.
fn hue_rotate(c: [f32; 3], deg: f32) -> [f32; 3] {
    let (s, co) = deg.to_radians().sin_cos();
    let k: f32 = 1.0 / 3.0;
    let sq = k.sqrt();
    let m = |a: f32, b: f32, cc: f32| -> f32 { a * (co + (1.0 - co) * k) + b * (k * (1.0 - co) - sq * s) + cc * (k * (1.0 - co) + sq * s) };
    [m(c[0], c[1], c[2]), m(c[1], c[2], c[0]), m(c[2], c[0], c[1])]
}

impl Processor for Levels {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let bright = finite_or(ctl(i, 1, pv(p, 0)) as f32, 0.0);
        let (contrast, sat, hue, invert) = (pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) >= 0.5);
        let mut img = (**src).clone();
        for px in img.px.iter_mut() {
            let mut c = [px[0], px[1], px[2]];
            if hue.abs() > 1e-3 {
                c = hue_rotate(c, hue);
            }
            let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            for v in c.iter_mut() {
                let mut x = lerp(l, *v, sat);
                x = (x - 0.5) * contrast + 0.5 + bright;
                if invert {
                    x = 1.0 - x;
                }
                *v = if x.is_finite() { x.clamp(0.0, 64.0) } else { 0.0 };
            }
            *px = [c[0], c[1], c[2], px[3]];
        }
        emit(o, img);
    }
}

struct Feedback {
    last: Option<Arc<Image>>,
}

fn feedback(_: &Setup) -> Box<dyn Processor> {
    Box::new(Feedback { last: None })
}

impl Processor for Feedback {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let src = input(i, 0).texture();
        let t = Affine { mx: 0.0, my: 0.0, scale: (pv(p, 1) as f32).max(0.01), rot: (pv(p, 2) as f32).to_radians() };
        let decay = pv(p, 0) as f32;
        let Some((w, h)) = src.or(self.last.as_ref()).map(|b| (b.width, b.height)) else { return };
        let last = self.last.as_ref().filter(|l| l.width == w && l.height == h);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (u, v) = uv(k, w, h);
            let prev = last.map_or([0.0; 4], |l| warp(l, u, v, t, false));
            let cur = src.map_or([0.0; 4], |s| s.sample(u, v));
            let a = cur[3].clamp(0.0, 1.0);
            for ((d, c), pr) in px.iter_mut().zip(cur).zip(prev).take(3) {
                *d = finite_or(c * a + pr * decay * (1.0 - a), 0.0);
            }
            px[3] = finite_or(a + prev[3] * decay * (1.0 - a), 0.0).clamp(0.0, 1.0);
        }
        let img = Arc::new(img);
        self.last = Some(img.clone());
        set(o, 0, Value::Texture(img));
    }
}

// --- viewers ---

/// Draws a line between two points given in pixels.
pub(crate) fn line(img: &mut Image, a: (f32, f32), b: (f32, f32), c: [f32; 4]) {
    if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
        return;
    }
    let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil() as usize).clamp(1, 8192);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let (x, y) = (lerp(a.0, b.0, t), lerp(a.1, b.1, t));
        if x >= 0.0 && y >= 0.0 && (x as u32) < img.width && (y as u32) < img.height {
            let k = y as usize * img.width as usize + x as usize;
            if let Some(px) = img.px.get_mut(k) {
                *px = c;
            }
        }
    }
}

struct Scope;

fn scope(_: &Setup) -> Box<dyn Processor> {
    Box::new(Scope)
}

impl Processor for Scope {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 4);
        let mut img = Image::filled(w, h, [0.0, 0.0, 0.0, 1.0]);
        let gain = pv(p, 0) as f32;
        let c = [pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, 1.0];
        let mid = h as f32 / 2.0;
        line(&mut img, (0.0, mid), (w as f32, mid), [0.15, 0.15, 0.15, 1.0]);
        if let Some(a) = input(i, 0).audio().filter(|a| a.len() > 1) {
            let n = a.len();
            let mut prev = None;
            for x in 0..w {
                let k = (x as usize * (n - 1)) / (w as usize).max(1);
                let s = crate::finite(a.get(k).copied().unwrap_or(0.0)) * gain;
                let y = mid - s.clamp(-1.0, 1.0) * (mid - 1.0);
                if let Some(pr) = prev {
                    line(&mut img, pr, (x as f32, y), c);
                }
                prev = Some((x as f32, y));
            }
        }
        emit(o, img);
    }
}

struct SpectrumView;

fn spectrum_view(_: &Setup) -> Box<dyn Processor> {
    Box::new(SpectrumView)
}

impl Processor for SpectrumView {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = size(p, 2);
        let mut img = Image::filled(w, h, [0.0, 0.0, 0.0, 1.0]);
        let floor = (pv(p, 0) as f32).min(-1.0);
        let bars = count(pv(p, 1), 512).max(1);
        if let Some(s) = input(i, 0).spectrum().filter(|s| s.mags.len() > 2) {
            let n = s.mags.len();
            let bw = w as f32 / bars as f32;
            for b in 0..bars {
                // log-spaced bins from bin 1 to Nyquist
                let lo = ((n as f32).powf(b as f32 / bars as f32) as usize).max(1);
                let hi = ((n as f32).powf((b + 1) as f32 / bars as f32) as usize).max(lo + 1).min(n);
                let m = s.mags.get(lo..hi).map_or(0.0, |r| r.iter().fold(0.0f32, |a, v| a.max(finite_or(*v, 0.0))));
                let db = 20.0 * m.max(1e-9).log10();
                let t = ((db - floor) / -floor).clamp(0.0, 1.0);
                let top = h as f32 * (1.0 - t);
                let col = [0.2 + 0.8 * t, 0.5, 1.0 - 0.6 * t, 1.0];
                let x0 = b as f32 * bw;
                let mut x = x0;
                while x < x0 + bw.max(1.0) - 0.5 {
                    line(&mut img, (x, h as f32), (x, top), col);
                    x += 1.0;
                }
            }
        }
        emit(o, img);
    }
}

struct Out {
    frame: Value,
}

fn out(_: &Setup) -> Box<dyn Processor> {
    Box::new(Out { frame: Value::None })
}

impl Processor for Out {
    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], _: &mut [Value]) {
        self.frame = match input(i, 0).texture() {
            Some(t) => Value::Texture(t.clone()),
            None => Value::None,
        };
    }

    fn tap(&self) -> Option<&Value> {
        Some(&self.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NONE;

    #[test]
    fn blend_modes_stay_in_range_and_lighten_and_darken_bracket_the_inputs() {
        for mode in 0..13 {
            for (x, y) in [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 1.0), (0.3, 0.7), (0.9, 0.2)] {
                let r = blend_mode(mode, x, y);
                assert!(r.is_finite() && (-1.0..=2.0).contains(&r), "mode {mode}: {x} {y} → {r}");
            }
        }
        assert!(blend_mode(8, 0.3, 0.7) >= 0.7 && blend_mode(9, 0.3, 0.7) <= 0.3);
        // overlay keeps the base's darks dark and lights light against a mid grey
        assert!(blend_mode(5, 0.2, 0.5) < 0.5 && blend_mode(5, 0.8, 0.5) > 0.5);
        assert!(blend_mode(11, 0.4, 0.5) > 0.4, "dodge brightens");
        assert!(blend_mode(12, 0.4, 0.5) < 0.4, "burn darkens");
    }

    fn run(f: fn(&Setup) -> Box<dyn Processor>, p: &[f64], ins: &[&Value]) -> Value {
        let mut proc = f(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None];
        proc.process(&Cx::at(0.5, 1.0 / 60.0, 0), p, ins, &mut o);
        o.remove(0)
    }

    #[test]
    fn a_circle_over_a_solid_composites() {
        let bg = run(solid, &[0.0, 0.0, 1.0, 1.0, 32.0, 32.0], &[]);
        let dot = run(
            shape,
            &params("texture.shape", &[("radius", 0.25), ("soft", 0.01), ("r", 1.0), ("g", 0.0), ("b", 0.0), ("width", 32.0), ("height", 32.0)]),
            &[],
        );
        let out = run(blend, &[0.0, 1.0], &[&bg, &dot]);
        let img = out.texture().unwrap();
        assert_eq!(img.get(16, 16), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(img.get(0, 0), [0.0, 0.0, 1.0, 1.0]);
    }

    /// The parameters of `kind` with its defaults, `set` overriding some by key.
    fn params(kind: &str, set: &[(&str, f64)]) -> Vec<f64> {
        let d = crate::def(kind).unwrap();
        d.resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect())
    }

    #[test]
    fn noise_moves_with_time_and_stays_in_range() {
        let n = run(noise, &params("texture.noise", &[("speed", 1.0), ("width", 32.0), ("height", 32.0)]), &[]);
        let img = n.texture().unwrap();
        assert!(img.px.iter().all(|p| (0.0..=1.0).contains(&p[0])));
        let m = img.mean()[0];
        assert!(m > 0.2 && m < 0.8, "{m}");
    }

    #[test]
    fn every_noise_kind_draws_its_own_picture_between_the_colours() {
        let mut seen: Vec<Vec<[f32; 4]>> = Vec::new();
        for kind in 0..crate::noise::KINDS.len() {
            for layering in 0..crate::noise::LAYERINGS.len() {
                let p = params(
                    "texture.noise",
                    &[("kind", kind as f64), ("layering", layering as f64), ("width", 24.0), ("height", 24.0), ("r1", 0.5), ("g0", 0.2)],
                );
                let out = run(noise, &p, &[]);
                let img = out.texture().unwrap();
                assert!(img.px.iter().all(|q| (0.0..=0.5).contains(&q[0]) && (0.2..=1.0).contains(&q[1])), "{kind} {layering} left its colours");
                let (lo, hi) = img.px.iter().fold((f32::MAX, f32::MIN), |(l, h), q| (l.min(q[1]), h.max(q[1])));
                assert!(hi - lo > 0.1, "{kind} {layering} is flat");
                assert!(!seen.contains(&img.px), "{kind} {layering} looks like another kind");
                seen.push(img.px.clone());
            }
        }
    }

    /// The alpha a Shape of `set` draws, summed over the picture.
    fn coverage(set: &[(&str, f64)]) -> f32 {
        let mut all = vec![("width", 64.0), ("height", 64.0), ("soft", 0.001)];
        all.extend_from_slice(set);
        let out = run(shape, &params("texture.shape", &all), &[]);
        out.texture().unwrap().px.iter().map(|q| q[3]).sum()
    }

    #[test]
    fn the_shape_kinds_turn_and_stretch() {
        let circle = coverage(&[]);
        let square = coverage(&[("kind", 1.0)]);
        let star = coverage(&[("kind", 5.0), ("inner", 0.4)]);
        assert!(square > circle && star < circle, "{square} {circle} {star}");
        // a square turned by 45° shows the same area and other pixels
        let turned = coverage(&[("kind", 1.0), ("rotate", 45.0)]);
        assert!((turned - square).abs() < square * 0.05, "{turned} {square}");
        let a = run(shape, &params("texture.shape", &[("kind", 1.0), ("width", 32.0), ("height", 32.0)]), &[]);
        let b = run(shape, &params("texture.shape", &[("kind", 1.0), ("rotate", 30.0), ("width", 32.0), ("height", 32.0)]), &[]);
        assert_ne!(a.texture().unwrap().px, b.texture().unwrap().px);
        assert!(coverage(&[("stretch", 1.6), ("radius", 0.15)]) > coverage(&[("radius", 0.15)]) * 1.4, "stretching widens");
    }

    #[test]
    fn gradient_shapes_and_ends() {
        let pic = |set: &[(&str, f64)]| {
            let mut all = vec![("width", 32.0), ("height", 32.0)];
            all.extend_from_slice(set);
            run(gradient, &params("texture.gradient", &all), &[]).texture().unwrap().px.clone()
        };
        let shapes: Vec<_> = (0..5).map(|k| pic(&[("shape", k as f64)])).collect();
        for (k, a) in shapes.iter().enumerate() {
            for b in &shapes[k + 1..] {
                assert_ne!(a, b, "shape {k} draws like another");
            }
        }
        // a horizontal ramp turned a quarter is a vertical one
        let turned = pic(&[("angle", 90.0)]);
        let diff: f32 = turned.iter().zip(&shapes[1]).map(|(a, b)| (a[0] - b[0]).abs()).sum::<f32>() / turned.len() as f32;
        assert!(diff < 0.02, "{diff}");
        // held ends never wrap: the right edge is the To colour; repeat wraps there
        let held = run(gradient, &params("texture.gradient", &[("ends", 2.0), ("width", 32.0), ("height", 8.0)]), &[&Value::Control(0.5)]);
        let img = held.texture().unwrap();
        assert!((img.get(31, 4)[0] - 0.5).abs() < 1e-3, "held at the To colour");
    }

    #[test]
    fn moving_the_noise_shifts_the_picture() {
        let base = params("texture.noise", &[("kind", 2.0), ("speed", 0.0), ("width", 16.0), ("height", 16.0)]);
        let a = run(noise, &base, &[]);
        let b = run(noise, &base, &[&NONE, &Value::Control(3.0)]);
        assert_ne!(a.texture().unwrap().px, b.texture().unwrap().px);
    }

    #[test]
    fn a_scope_draws_audio() {
        let a = Value::Audio((0..256).map(|k| (k as f32 / 20.0).sin()).collect());
        let s = run(scope, &[1.0, 1.0, 1.0, 1.0, 64.0, 32.0], &[&a]);
        let lit = s.texture().unwrap().px.iter().filter(|p| p[0] > 0.9).count();
        assert!(lit > 64);
    }
}
