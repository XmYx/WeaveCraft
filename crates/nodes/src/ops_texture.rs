//! Simple texture operators on the render clock: curves, blur, crop, tile, mirror, key,
//! threshold, displace and a four-layer composite. Like the other texture nodes they draw on the
//! processor, so each is testable headless; an unconnected input gives no output.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render }
}

/// The largest blur radius, in pixels.
const MAX_BLUR: f64 = 256.0;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.curves",
            "Curves",
            place(),
            "Remaps tones: input black and white points, a gamma, and a smooth curve through shadow, middle and highlight levels.",
            curves,
        )
        .i("in", K::Texture)
        .o("out", K::Texture)
        .c("channel", "Channel", 0, &["All", "Red", "Green", "Blue", "Alpha"])
        .p("in_black", "Input black", 0.0, 0.0, 1.0)
        .p("in_white", "Input white", 1.0, 0.0, 1.0)
        .p("gamma", "Gamma", 1.0, 0.1, 10.0)
        .p("shadows", "Shadows", 0.25, 0.0, 1.0)
        .p("middle", "Middle", 0.5, 0.0, 1.0)
        .p("highlights", "Highlights", 0.75, 0.0, 1.0)
        .p("out_black", "Output black", 0.0, 0.0, 1.0)
        .p("out_white", "Output white", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("texture.blur", "Blur", place(), "Softens a texture: a smooth blur of a set radius in pixels, both ways or along one axis.", blur)
            .i("in", K::Texture)
            .i("radius", K::Control)
            .o("out", K::Texture)
            .p("radius", "Radius (px)", 4.0, 0.0, MAX_BLUR)
            .c("direction", "Direction", 0, &["Both", "Horizontal", "Vertical"]),
    );
    v.push(
        NodeDef::new(
            "texture.crop",
            "Crop",
            place(),
            "Cuts the edges off a texture, giving the smaller picture or keeping the size with the edges cleared.",
            crop,
        )
        .i("in", K::Texture)
        .o("out", K::Texture)
        .p("left", "Left", 0.0, 0.0, 1.0)
        .p("right", "Right", 0.0, 0.0, 1.0)
        .p("top", "Top", 0.0, 0.0, 1.0)
        .p("bottom", "Bottom", 0.0, 0.0, 1.0)
        .c("mode", "Result", 0, &["Smaller picture", "Same size, edges cleared"]),
    );
    v.push(
        NodeDef::new("texture.tile", "Tile", place(), "Repeats a texture across and down, with an offset, every other copy mirrored if asked.", tile)
            .i("in", K::Texture)
            .o("out", K::Texture)
            .p("across", "Across", 2.0, 1.0, 64.0)
            .p("down", "Down", 2.0, 1.0, 64.0)
            .p("offset_x", "Offset X", 0.0, -1.0, 1.0)
            .p("offset_y", "Offset Y", 0.0, -1.0, 1.0)
            .c("mirror", "Mirror copies", 0, &["Off", "On"]),
    );
    v.push(
        NodeDef::new("texture.mirror", "Mirror", place(), "Reflects one half of a texture onto the other, or one quarter into all four, or flips it.", mirror)
            .i("in", K::Texture)
            .o("out", K::Texture)
            .c("side", "Keep", 0, &["Left half", "Right half", "Top half", "Bottom half", "Top-left quarter", "Flip across", "Flip down"])
            .p("centre", "Centre", 0.5, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "texture.key",
            "Key",
            place(),
            "Makes part of a picture transparent by its brightness or by closeness to a key colour, with a soft edge.",
            key,
        )
        .i("in", K::Texture)
        .o("out", K::Texture)
        .o("matte", K::Texture)
        .c("by", "Key by", 1, &["Brightness", "Colour"])
        .p("r", "Key red", 0.0, 0.0, 1.0)
        .p("g", "Key green", 1.0, 0.0, 1.0)
        .p("b", "Key blue", 0.0, 0.0, 1.0)
        .p("tolerance", "Tolerance", 0.3, 0.0, 2.0)
        .p("softness", "Softness", 0.1, 0.0, 2.0)
        .c("invert", "Invert", 0, &["Off", "On"]),
    );
    v.push(
        NodeDef::new(
            "texture.threshold",
            "Threshold",
            place(),
            "Splits a picture at a brightness: white above and black below, or the picture cut out where it is dark.",
            threshold,
        )
        .i("in", K::Texture)
        .i("level", K::Control)
        .o("out", K::Texture)
        .p("level", "Level", 0.5, 0.0, 1.0)
        .p("softness", "Softness", 0.0, 0.0, 1.0)
        .c("result", "Result", 0, &["Black and white", "Cut out by brightness"]),
    );
    v.push(
        NodeDef::new(
            "texture.displace",
            "Displace",
            place(),
            "Shifts each pixel by a map: its red and green move it across and down, or its brightness pushes along the slope.",
            displace,
        )
        .i("in", K::Texture)
        .i("map", K::Texture)
        .i("amount", K::Control)
        .o("out", K::Texture)
        .p("amount", "Amount", 0.05, -1.0, 1.0)
        .c("by", "Map by", 0, &["Red and green", "Brightness slope"])
        .c("edge", "Edges", 0, &["Hold", "Repeat"]),
    );
    v.push(
        NodeDef::new(
            "texture.composite",
            "Composite",
            place(),
            "Stacks up to four layers, each over the ones below by its own transparency and opacity.",
            composite,
        )
        .i("layer 1", K::Texture)
        .i("layer 2", K::Texture)
        .i("layer 3", K::Texture)
        .i("layer 4", K::Texture)
        .o("out", K::Texture)
        .p("o1", "Layer 1 opacity", 1.0, 0.0, 1.0)
        .p("o2", "Layer 2 opacity", 1.0, 0.0, 1.0)
        .p("o3", "Layer 3 opacity", 1.0, 0.0, 1.0)
        .p("o4", "Layer 4 opacity", 1.0, 0.0, 1.0),
    );
}

fn emit(o: &mut [Value], img: Image) {
    set(o, 0, Value::Texture(Arc::new(img)));
}

fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn luma(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

/// The centre of pixel `k` of a `w`×`h` image, in normalized coordinates.
fn uv(k: usize, w: u32, h: u32) -> (f32, f32) {
    let w = w.max(1) as usize;
    (((k % w) as f32 + 0.5) / w as f32, ((k / w) as f32 + 0.5) / h.max(1) as f32)
}

/// A texture of `src`'s size whose pixel `k` is `f(k, u, v)`.
fn map_pixels(src: &Image, mut f: impl FnMut(usize, f32, f32) -> [f32; 4]) -> Image {
    let (w, h) = (src.width, src.height);
    let mut img = Image::new(w, h);
    for (k, px) in img.px.iter_mut().enumerate() {
        let (u, v) = uv(k, w, h);
        *px = f(k, u, v);
    }
    img
}

// --- curves ---

struct Curves;

fn curves(_: &Setup) -> Box<dyn Processor> {
    Box::new(Curves)
}

/// The tone curve: `x` through the input range and gamma, then a smooth curve through
/// (0, black), (¼, shadows), (½, middle), (¾, highlights), (1, white).
pub(crate) fn tone(x: f32, p: &[f32; 8]) -> f32 {
    let [in_b, in_w, gamma, s, m, hi, out_b, out_w] = *p;
    let span = in_w - in_b;
    let t = if span.abs() > 1e-6 {
        ((x - in_b) / span).clamp(0.0, 1.0)
    } else if x >= in_b {
        1.0
    } else {
        0.0
    };
    let t = fin(t).powf(1.0 / gamma.max(0.01));
    let ys = [out_b, s, m, hi, out_w];
    let f = fin(t * 4.0).clamp(0.0, 4.0);
    let i = (f.floor() as usize).min(3);
    let u = f - i as f32;
    // a monotone cubic through the five levels (harmonic-mean tangents): it never overshoots or
    // turns back between two levels, and evenly spaced levels give a straight line
    let slope = |k: usize| (ys[k + 1] - ys[k]) * 4.0;
    let tangent = |k: usize| match k {
        0 => slope(0),
        4 => slope(3),
        k => {
            let (a, b) = (slope(k - 1), slope(k));
            if a * b <= 0.0 { 0.0 } else { 2.0 / (1.0 / a + 1.0 / b) }
        }
    };
    let (u2, u3) = (u * u, u * u * u);
    let (h00, h10, h01, h11) = (2.0 * u3 - 3.0 * u2 + 1.0, u3 - 2.0 * u2 + u, -2.0 * u3 + 3.0 * u2, u3 - u2);
    let c = h00 * ys[i] + h10 * 0.25 * tangent(i) + h01 * ys[i + 1] + h11 * 0.25 * tangent(i + 1);
    fin(c.clamp(ys[i].min(ys[i + 1]), ys[i].max(ys[i + 1])))
}

impl Processor for Curves {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let cp = [pv(p, 1), pv(p, 2), pv(p, 3), pv(p, 4), pv(p, 5), pv(p, 6), pv(p, 7), pv(p, 8)].map(|v| v as f32);
        // a 1024-entry table keeps big pictures fast
        let lut: Vec<f32> = (0..1024).map(|k| tone(k as f32 / 1023.0, &cp)).collect();
        let look = |x: f32| lut.get((fin(x).clamp(0.0, 1.0) * 1023.0).round() as usize).copied().unwrap_or(0.0);
        let channel = count(pv(p, 0), 4);
        let mut img = (**src).clone();
        for px in img.px.iter_mut() {
            match channel {
                0 => {
                    for c in px.iter_mut().take(3) {
                        *c = look(*c);
                    }
                }
                k => {
                    if let Some(c) = px.get_mut(k - 1) {
                        *c = look(*c);
                    }
                }
            }
        }
        emit(o, img);
    }
}

// --- blur ---

struct Blur {
    line: Vec<[f32; 4]>,
}

fn blur(_: &Setup) -> Box<dyn Processor> {
    Box::new(Blur { line: Vec::new() })
}

/// One box blur of radius `r` along `n` pixels starting at `start`, `stride` apart, in place;
/// `line` is scratch. Edges repeat the end pixels.
fn box_pass(px: &mut [[f32; 4]], start: usize, stride: usize, n: usize, r: usize, line: &mut Vec<[f32; 4]>) {
    if n == 0 || r == 0 {
        return;
    }
    line.clear();
    line.extend((0..n).map(|k| px.get(start + k * stride).copied().unwrap_or([0.0; 4])));
    let at = |k: isize| line.get(k.clamp(0, n as isize - 1) as usize).copied().unwrap_or([0.0; 4]);
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut sum = [0.0f32; 4];
    for k in -(r as isize)..=(r as isize) {
        let p = at(k);
        for c in 0..4 {
            sum[c] += p[c];
        }
    }
    for k in 0..n {
        if let Some(out) = px.get_mut(start + k * stride) {
            *out = sum.map(|s| s * norm);
        }
        let (add, sub) = (at(k as isize + r as isize + 1), at(k as isize - r as isize));
        for c in 0..4 {
            sum[c] += add[c] - sub[c];
        }
    }
}

impl Processor for Blur {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let radius = ctl(i, 1, pv(p, 0)).clamp(0.0, MAX_BLUR);
        let dir = count(pv(p, 1), 2);
        let mut img = (**src).clone();
        let (w, h) = (img.width as usize, img.height as usize);
        // three box passes come close to a Gaussian of the same spread
        let r = ((radius / 3.0f64.sqrt()).round() as usize).min(w.max(h));
        for _ in 0..3 {
            if dir != 2 {
                for y in 0..h {
                    box_pass(&mut img.px, y * w, 1, w, r, &mut self.line);
                }
            }
            if dir != 1 {
                for x in 0..w {
                    box_pass(&mut img.px, x, w, h, r, &mut self.line);
                }
            }
        }
        emit(o, img);
    }
}

// --- crop, tile, mirror ---

struct Crop;

fn crop(_: &Setup) -> Box<dyn Processor> {
    Box::new(Crop)
}

impl Processor for Crop {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let (w, h) = (f64::from(src.width), f64::from(src.height));
        let x0 = (pv(p, 0) * w).round().clamp(0.0, w - 1.0) as i64;
        let x1 = ((1.0 - pv(p, 1)) * w).round().clamp(x0 as f64 + 1.0, w) as i64;
        let y0 = (pv(p, 2) * h).round().clamp(0.0, h - 1.0) as i64;
        let y1 = ((1.0 - pv(p, 3)) * h).round().clamp(y0 as f64 + 1.0, h) as i64;
        let img = if pv(p, 4) < 0.5 {
            let mut img = Image::new((x1 - x0) as u32, (y1 - y0) as u32);
            let cw = img.width as usize;
            for (k, px) in img.px.iter_mut().enumerate() {
                *px = src.get(x0 + (k % cw) as i64, y0 + (k / cw) as i64);
            }
            img
        } else {
            let sw = src.width as usize;
            map_pixels(src, |k, _, _| {
                let (x, y) = ((k % sw) as i64, (k / sw) as i64);
                if x >= x0 && x < x1 && y >= y0 && y < y1 { src.get(x, y) } else { [0.0; 4] }
            })
        };
        emit(o, img);
    }
}

struct Tile;

fn tile(_: &Setup) -> Box<dyn Processor> {
    Box::new(Tile)
}

/// `t` counted in copies to 0..1 inside its copy, reflected on odd copies when `mirror`.
fn in_copy(t: f32, mirror: bool) -> f32 {
    let t = fin(t).clamp(-1.0e6, 1.0e6);
    let cell = t.floor();
    let f = t - cell;
    if mirror && (cell as i64).rem_euclid(2) == 1 { 1.0 - f } else { f }
}

impl Processor for Tile {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let (nx, ny) = (pv(p, 0).max(1.0) as f32, pv(p, 1).max(1.0) as f32);
        let (ox, oy) = (pv(p, 2) as f32, pv(p, 3) as f32);
        let mirror = pv(p, 4) >= 0.5;
        let img = map_pixels(src, |_, u, v| src.sample(in_copy(u * nx + ox, mirror), in_copy(v * ny + oy, mirror)));
        emit(o, img);
    }
}

struct Mirror;

fn mirror(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mirror)
}

/// Reflects `t` about `c` so it lands on the kept side (`keep_low`: at or below `c`).
fn fold(t: f32, c: f32, keep_low: bool) -> f32 {
    if keep_low == (t <= c) { t } else { 2.0 * c - t }
}

impl Processor for Mirror {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let c = pv(p, 1) as f32;
        let side = count(pv(p, 0), 6);
        let img = map_pixels(src, |_, u, v| {
            let (u2, v2) = match side {
                0 => (fold(u, c, true), v),
                1 => (fold(u, c, false), v),
                2 => (u, fold(v, c, true)),
                3 => (u, fold(v, c, false)),
                4 => (fold(u, c, true), fold(v, c, true)),
                5 => (1.0 - u, v),
                _ => (u, 1.0 - v),
            };
            src.sample(u2.clamp(0.0, 1.0), v2.clamp(0.0, 1.0))
        });
        emit(o, img);
    }
}

// --- key, threshold ---

struct Key;

fn key(_: &Setup) -> Box<dyn Processor> {
    Box::new(Key)
}

/// How much of a pixel `d` away from the key stays: 0 inside the tolerance, 1 past the soft
/// edge.
fn keep(d: f32, tol: f32, soft: f32) -> f32 {
    if soft <= 1e-6 { if d > tol { 1.0 } else { 0.0 } } else { ((d - tol) / soft).clamp(0.0, 1.0) }
}

impl Processor for Key {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let by_colour = pv(p, 0) >= 0.5;
        let kc = [pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32];
        let (tol, soft, invert) = (pv(p, 4) as f32, pv(p, 5) as f32, pv(p, 6) >= 0.5);
        let kl = luma([kc[0], kc[1], kc[2], 1.0]);
        let kn = kc.map(|c| c / kl.max(1e-4));
        let mut matte = Image::new(src.width, src.height);
        let mut out = (**src).clone();
        for (px, m) in out.px.iter_mut().zip(matte.px.iter_mut()) {
            let d = if by_colour {
                // distance between colours with their brightness divided out, so a shadowed key
                // colour still keys
                let l = luma(*px).max(1e-4);
                let d2: f32 = (0..3).map(|c| (px[c] / l - kn[c]).powi(2)).sum();
                (d2.sqrt() / 3.0).min(4.0)
            } else {
                (luma(*px) - kl).abs()
            };
            let mut a = keep(fin(d), tol, soft);
            if invert {
                a = 1.0 - a;
            }
            px[3] *= a;
            *m = [a, a, a, 1.0];
        }
        emit(o, out);
        set(o, 1, Value::Texture(Arc::new(matte)));
    }
}

struct Threshold;

fn threshold(_: &Setup) -> Box<dyn Processor> {
    Box::new(Threshold)
}

impl Processor for Threshold {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let level = ctl(i, 1, pv(p, 0)) as f32;
        let soft = (pv(p, 1) as f32).max(0.0);
        let cut = pv(p, 2) >= 0.5;
        let mut img = (**src).clone();
        for px in img.px.iter_mut() {
            let l = luma(*px);
            let t = if soft > 1e-6 {
                ((l - level) / soft + 0.5).clamp(0.0, 1.0)
            } else if l >= level {
                1.0
            } else {
                0.0
            };
            let t = fin(t);
            if cut {
                px[3] *= t;
            } else {
                *px = [t, t, t, px[3]];
            }
        }
        emit(o, img);
    }
}

// --- displace ---

struct Displace;

fn displace(_: &Setup) -> Box<dyn Processor> {
    Box::new(Displace)
}

impl Processor for Displace {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let Some(map) = input(i, 1).texture() else {
            set(o, 0, Value::Texture(src.clone()));
            return;
        };
        let amount = fin(ctl(i, 2, pv(p, 0)).clamp(-4.0, 4.0) as f32);
        let slope = pv(p, 1) >= 0.5;
        let repeat = pv(p, 2) >= 0.5;
        let (du, dv) = (1.0 / map.width.max(1) as f32, 1.0 / map.height.max(1) as f32);
        let img = map_pixels(src, |_, u, v| {
            let (dx, dy) = if slope {
                // the brightness slope, per pixel of the map: a soft edge pushes about one unit
                let l = |a: f32, b: f32| luma(map.sample(a, b));
                ((l(u + du, v) - l(u - du, v)) * 4.0, (l(u, v + dv) - l(u, v - dv)) * 4.0)
            } else {
                let m = map.sample(u, v);
                (m[0] - 0.5, m[1] - 0.5)
            };
            let (su, sv) = (fin(u + dx * amount), fin(v + dy * amount));
            if repeat { src.sample(su.rem_euclid(1.0), sv.rem_euclid(1.0)) } else { src.sample(su.clamp(0.0, 1.0), sv.clamp(0.0, 1.0)) }
        });
        emit(o, img);
    }
}

// --- composite ---

struct Composite;

fn composite(_: &Setup) -> Box<dyn Processor> {
    Box::new(Composite)
}

/// `top` over `under`, both with straight alpha, `top`'s alpha scaled by `opacity`.
pub(crate) fn over(under: [f32; 4], top: [f32; 4], opacity: f32) -> [f32; 4] {
    let ta = fin(top[3] * opacity).clamp(0.0, 1.0);
    let ua = fin(under[3]).clamp(0.0, 1.0);
    let a = ta + ua * (1.0 - ta);
    if a <= 1e-6 {
        return [0.0; 4];
    }
    let mut out = [0.0; 4];
    for c in 0..3 {
        out[c] = fin((top[c] * ta + under[c] * ua * (1.0 - ta)) / a);
    }
    out[3] = a;
    out
}

impl Processor for Composite {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let layers: Vec<(&Arc<Image>, f32)> = (0..4).filter_map(|k| input(i, k).texture().map(|t| (t, pv(p, k) as f32))).collect();
        let Some((base, _)) = layers.first() else { return };
        let img = map_pixels(base, |_, u, v| layers.iter().fold([0.0; 4], |acc, (t, op)| over(acc, t.sample(u, v), *op)));
        emit(o, img);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn defaults(kind: &str) -> Vec<f64> {
        crate::def(kind).unwrap().resolve(&Default::default())
    }

    fn run(kind: &str, params: &[f64], inputs: &[&Value]) -> Vec<Value> {
        let d = crate::def(kind).unwrap();
        let mut p = d.make(&setup());
        let mut o = vec![Value::None; d.outputs.len()];
        p.process(&Cx::at(0.0, 1.0 / 60.0, 0), params, inputs, &mut o);
        o
    }

    fn tex(img: Image) -> Value {
        Value::Texture(Arc::new(img))
    }

    /// A left-to-right ramp of grey, opaque.
    fn ramp(w: u32, h: u32) -> Image {
        let mut img = Image::new(w, h);
        let ww = img.width as usize;
        for (k, px) in img.px.iter_mut().enumerate() {
            let x = (k % ww) as f32 / (ww - 1).max(1) as f32;
            *px = [x, x, x, 1.0];
        }
        img
    }

    fn dot() -> Image {
        let mut img = Image::new(33, 33);
        img.px[16 * 33 + 16] = [1.0; 4];
        img
    }

    #[test]
    fn the_default_curve_leaves_tones_alone_and_a_raised_middle_brightens() {
        let d: Vec<f32> = defaults("texture.curves").iter().skip(1).map(|v| *v as f32).collect();
        let mut cp = [0.0f32; 8];
        cp.copy_from_slice(&d[..8]);
        for k in 0..=20 {
            let x = k as f32 / 20.0;
            assert!((tone(x, &cp) - x).abs() < 0.01, "identity at {x}: {}", tone(x, &cp));
        }
        cp[4] = 0.7;
        assert!(tone(0.5, &cp) > 0.6);
        let mut last = -1.0;
        for k in 0..=100 {
            let y = tone(k as f32 / 100.0, &cp);
            assert!(y >= last - 1e-6, "a rising curve stays rising");
            last = y;
        }
    }

    #[test]
    fn blur_spreads_a_dot_and_keeps_its_light() {
        let before = dot().mean();
        let mut p = defaults("texture.blur");
        p[0] = 6.0;
        let o = run("texture.blur", &p, &[&tex(dot())]);
        let out = o[0].texture().unwrap();
        assert!(out.get(16, 16)[0] < 0.5, "the peak spread out");
        assert!(out.get(19, 16)[0] > 0.0, "its neighbours caught some");
        assert!((out.mean()[0] - before[0]).abs() < 1e-4, "the total light stays");
        p[1] = 1.0;
        let o = run("texture.blur", &p, &[&tex(dot())]);
        assert_eq!(o[0].texture().unwrap().get(16, 18)[0], 0.0, "a horizontal blur leaves other rows alone");
    }

    #[test]
    fn crop_gives_a_smaller_picture_of_the_kept_part() {
        let mut p = defaults("texture.crop");
        p[0] = 0.5;
        let src = ramp(64, 32);
        let o = run("texture.crop", &p, &[&tex(src.clone())]);
        let out = o[0].texture().unwrap();
        assert!(out.width < 64 && out.height == 32);
        assert!(out.mean()[0] > src.mean()[0], "the right, brighter half is kept");
        p[4] = 1.0;
        let same = run("texture.crop", &p, &[&tex(src)]);
        assert_eq!(same[0].texture().unwrap().width, 64);
        assert_eq!(same[0].texture().unwrap().get(2, 2)[3], 0.0, "the cut edge is cleared");
    }

    #[test]
    fn tile_repeats_and_mirror_reflects() {
        let src = ramp(64, 16);
        let o = run("texture.tile", &defaults("texture.tile"), &[&tex(src.clone())]);
        let t = o[0].texture().unwrap();
        assert!((t.get(5, 8)[0] - t.get(37, 8)[0]).abs() < 0.05, "the second copy starts like the first");
        let o = run("texture.mirror", &defaults("texture.mirror"), &[&tex(src)]);
        let m = o[0].texture().unwrap();
        assert!((m.get(10, 8)[0] - m.get(53, 8)[0]).abs() < 0.05, "the right half reflects the left");
        assert!(m.mean()[0] < 0.3, "only the darker left half is left");
    }

    #[test]
    fn a_colour_key_clears_the_key_colour_and_keeps_the_rest() {
        let mut img = Image::filled(8, 8, [0.0, 0.8, 0.0, 1.0]);
        for px in img.px.iter_mut().take(8) {
            *px = [0.8, 0.1, 0.1, 1.0];
        }
        let o = run("texture.key", &defaults("texture.key"), &[&tex(img)]);
        let out = o[0].texture().unwrap();
        assert!(out.get(0, 0)[3] > 0.9, "the red row stays");
        assert!(out.get(4, 4)[3] < 0.1, "green is keyed out");
        assert!(o[1].texture().unwrap().get(4, 4)[0] < 0.1, "the matte is black where keyed");
    }

    #[test]
    fn threshold_gives_two_tones() {
        let o = run("texture.threshold", &defaults("texture.threshold"), &[&tex(ramp(32, 4))]);
        let out = o[0].texture().unwrap();
        assert!(out.px.iter().all(|p| p[0] == 0.0 || p[0] == 1.0));
        assert_eq!(out.get(0, 0)[0], 0.0);
        assert_eq!(out.get(31, 0)[0], 1.0);
    }

    #[test]
    fn displace_moves_pixels_by_the_map_and_a_flat_map_moves_nothing() {
        let src = ramp(32, 8);
        let flat = Image::filled(32, 8, [0.5, 0.5, 0.5, 1.0]);
        let o = run("texture.displace", &defaults("texture.displace"), &[&tex(src.clone()), &tex(flat)]);
        assert_eq!(o[0].texture().unwrap().px, src.px);
        let right = Image::filled(32, 8, [1.0, 0.5, 0.0, 1.0]);
        let o = run("texture.displace", &defaults("texture.displace"), &[&tex(src.clone()), &tex(right)]);
        assert!(o[0].texture().unwrap().get(10, 4)[0] > src.get(10, 4)[0], "it now shows what was to its right");
    }

    #[test]
    fn composite_stacks_layers_in_order() {
        let red = Image::filled(4, 4, [1.0, 0.0, 0.0, 1.0]);
        let half_blue = Image::filled(4, 4, [0.0, 0.0, 1.0, 0.5]);
        let o = run("texture.composite", &defaults("texture.composite"), &[&tex(red), &tex(half_blue), &crate::NONE, &crate::NONE]);
        let p = o[0].texture().unwrap().get(1, 1);
        assert!(p[0] > 0.3 && p[2] > 0.3 && p[3] > 0.99, "half blue over red: {p:?}");
        assert_eq!(over([0.0; 4], [0.2, 0.4, 0.6, 1.0], 0.0), [0.0; 4], "an invisible layer over nothing is nothing");
    }
}
