//! 360° and stereo shots: a perspective view looked out of an equirectangular (latitude and
//! longitude) picture, and stereo frames split into their two eyes or joined from them
//! (side by side, over and under, or a red and cyan anaglyph for checking).
//!
//! The equirectangular picture spans 360° across and 180° down, with the centre looking forward;
//! yaw turns right, pitch looks up and roll tilts the view clockwise, in degrees.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, input, pv, set, side};

const LAYOUTS: &[&str] = &["Side by side", "Over and under"];

fn place() -> Place {
    Place { family: Family::Texture, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.panorama_view",
            "Panorama View",
            place(),
            "Looks out of a 360° equirectangular picture as a flat camera: turn, tilt, roll and zoom.",
            view,
        )
        .i("panorama", K::Texture)
        .i("yaw", K::Control)
        .i("pitch", K::Control)
        .o("out", K::Texture)
        .p("yaw", "Yaw (degrees)", 0.0, -180.0, 180.0)
        .p("pitch", "Pitch (degrees)", 0.0, -90.0, 90.0)
        .p("roll", "Roll (degrees)", 0.0, -180.0, 180.0)
        .p("fov", "Field of view (degrees)", 90.0, 10.0, 170.0)
        .size(),
    );
    v.push(
        NodeDef::new("texture.stereo_split", "Stereo Split", place(), "Splits a stereo frame into its left and right eye pictures.", split)
            .i("frame", K::Texture)
            .o("left", K::Texture)
            .o("right", K::Texture)
            .c("layout", "Layout", 0, LAYOUTS),
    );
    v.push(
        NodeDef::new(
            "texture.stereo_join",
            "Stereo Join",
            place(),
            "Joins left and right eye pictures into one stereo frame, or an anaglyph to check depth.",
            join,
        )
        .i("left", K::Texture)
        .i("right", K::Texture)
        .o("frame", K::Texture)
        .c("layout", "Layout", 0, &["Side by side", "Over and under", "Red and cyan anaglyph"]),
    );
    v.push(
        NodeDef::new(
            "texture.fulldome",
            "Fulldome Master",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Turns a 360° equirectangular picture into a square fisheye master for a dome projector or player, tilted and turned.",
            dome,
        )
        .i("panorama", K::Texture)
        .o("out", K::Texture)
        .p("fov", "Dome angle (degrees)", 180.0, 90.0, 230.0)
        .p("tilt", "Tilt toward the front (degrees)", 0.0, -90.0, 90.0)
        .p("yaw", "Turn (degrees)", 0.0, -180.0, 180.0)
        .p("size", "Size (pixels)", 1024.0, 64.0, 2048.0),
    );
}

/// Turns `d` by roll (about the view axis), then pitch (up), then yaw (right); radians.
fn turn(d: [f64; 3], yaw: f64, pitch: f64, roll: f64) -> [f64; 3] {
    let (sr, cr) = roll.sin_cos();
    let d = [d[0] * cr + d[1] * sr, -d[0] * sr + d[1] * cr, d[2]];
    let (sp, cp) = pitch.sin_cos();
    let d = [d[0], d[1] * cp + d[2] * sp, -d[1] * sp + d[2] * cp];
    let (sy, cy) = yaw.sin_cos();
    [d[0] * cy + d[2] * sy, d[1], -d[0] * sy + d[2] * cy]
}

/// The equirectangular picture's colour in direction `d`, wrapping across the seam.
fn look(pano: &Image, d: [f64; 3]) -> [f32; 4] {
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-12);
    let lon = d[0].atan2(d[2]);
    let lat = (d[1] / n).clamp(-1.0, 1.0).asin();
    let u = (0.5 + lon / std::f64::consts::TAU).rem_euclid(1.0);
    let v = (0.5 - lat / std::f64::consts::PI).clamp(0.0, 1.0);
    let (w, h) = (f64::from(pano.width), f64::from(pano.height));
    let (x, y) = (u * w - 0.5, v * h - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = ((x - x0) as f32, (y - y0) as f32);
    let wrap = |x: f64| (x as i64).rem_euclid(i64::from(pano.width));
    let (xa, xb) = (wrap(x0), wrap(x0 + 1.0));
    let (ya, yb) = (y0 as i64, y0 as i64 + 1);
    let (a, b, c, e) = (pano.get(xa, ya), pano.get(xb, ya), pano.get(xa, yb), pano.get(xb, yb));
    std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + e[k] * fx) * fy)
}

/// A `w`×`h` perspective view of `pano` with a horizontal field of view of `fov` degrees.
pub fn panorama_view(pano: &Image, w: u32, h: u32, yaw: f64, pitch: f64, roll: f64, fov: f64) -> Image {
    let mut out = Image::new(w, h);
    let (w, h) = (out.width, out.height);
    let fin = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let half = (fin(fov, 90.0).clamp(1.0, 179.0).to_radians() * 0.5).tan();
    let (yaw, pitch, roll) = (fin(yaw, 0.0).to_radians(), fin(pitch, 0.0).clamp(-90.0, 90.0).to_radians(), fin(roll, 0.0).to_radians());
    let aspect = f64::from(h) / f64::from(w);
    for (k, px) in out.px.iter_mut().enumerate() {
        let (x, y) = ((k % w as usize) as f64, (k / w as usize) as f64);
        let cam = [(2.0 * (x + 0.5) / f64::from(w) - 1.0) * half, (1.0 - 2.0 * (y + 0.5) / f64::from(h)) * half * aspect, 1.0];
        *px = look(pano, turn(cam, yaw, pitch, roll));
    }
    out
}

struct View;

fn view(_: &Setup) -> Box<dyn Processor> {
    Box::new(View)
}

impl Processor for View {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(pano) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            return;
        };
        let img = panorama_view(pano, side(pv(p, 4)), side(pv(p, 5)), ctl(i, 1, pv(p, 0)), ctl(i, 2, pv(p, 1)), pv(p, 2), pv(p, 3));
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

/// A `size`×`size` fisheye dome master of `pano` (the azimuthal equidistant projection that
/// planetarium and dome players take): the zenith in the middle, the horizon on the circle when
/// the dome angle `fov` is 180°, the front at the bottom. `tilt` leans the dome toward the
/// front, `yaw` turns it, in degrees. Outside the circle is black.
pub fn fulldome(pano: &Image, size: u32, fov: f64, tilt: f64, yaw: f64) -> Image {
    let mut out = Image::new(size, size);
    let n = out.width as usize;
    let fin = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let half = fin(fov, 180.0).clamp(90.0, 230.0).to_radians() * 0.5;
    let (tilt, yaw) = (fin(tilt, 0.0).clamp(-90.0, 90.0).to_radians(), fin(yaw, 0.0).to_radians());
    for (k, px) in out.px.iter_mut().enumerate() {
        let x = 2.0 * ((k % n) as f64 + 0.5) / n as f64 - 1.0;
        let y = 1.0 - 2.0 * ((k / n) as f64 + 0.5) / n as f64;
        let r = (x * x + y * y).sqrt();
        if r > 1.0 {
            *px = [0.0, 0.0, 0.0, 1.0];
            continue;
        }
        let (theta, phi) = (r * half, y.atan2(x));
        let d = [theta.sin() * phi.cos(), theta.cos(), -theta.sin() * phi.sin()];
        *px = look(pano, turn(d, yaw, -tilt, 0.0));
    }
    out
}

struct Dome;

fn dome(_: &Setup) -> Box<dyn Processor> {
    Box::new(Dome)
}

impl Processor for Dome {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(pano) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            return;
        };
        let size = side(pv(p, 3));
        set(o, 0, Value::Texture(Arc::new(fulldome(pano, size, pv(p, 0), pv(p, 1), pv(p, 2)))));
    }
}

/// The part of `img` from (`x0`, `y0`), `w`×`h` in size.
fn crop(img: &Image, x0: u32, y0: u32, w: u32, h: u32) -> Image {
    let mut out = Image::new(w, h);
    let ow = out.width as usize;
    for (k, px) in out.px.iter_mut().enumerate() {
        *px = img.get(i64::from(x0) + (k % ow) as i64, i64::from(y0) + (k / ow) as i64);
    }
    out
}

/// The left and right eyes of a stereo frame in `layout` (0 side by side, 1 over and under).
pub fn stereo_split(frame: &Image, layout: usize) -> (Image, Image) {
    if layout == 1 {
        let h = (frame.height / 2).max(1);
        (crop(frame, 0, 0, frame.width, h), crop(frame, 0, h.min(frame.height - 1), frame.width, h))
    } else {
        let w = (frame.width / 2).max(1);
        (crop(frame, 0, 0, w, frame.height), crop(frame, w.min(frame.width - 1), 0, w, frame.height))
    }
}

/// Left and right joined in `layout` (0 side by side, 1 over and under, 2 red and cyan
/// anaglyph); the right eye is sampled to the left eye's size.
pub fn stereo_join(left: &Image, right: &Image, layout: usize) -> Image {
    let (w, h) = (left.width, left.height);
    let at = |img: &Image, x: usize, y: usize| img.sample((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
    match layout {
        2 => {
            let mut out = Image::new(w, h);
            for (k, px) in out.px.iter_mut().enumerate() {
                let (x, y) = (k % w as usize, k / w as usize);
                let (l, r) = (at(left, x, y), at(right, x, y));
                let grey = |c: [f32; 4]| 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
                *px = [grey(l), grey(r), grey(r), l[3].max(r[3])];
            }
            out
        }
        1 => {
            let mut out = Image::new(w, h.saturating_mul(2));
            let ow = out.width as usize;
            for (k, px) in out.px.iter_mut().enumerate() {
                let (x, y) = (k % ow, k / ow);
                *px = if y < h as usize { at(left, x, y) } else { at(right, x, y - h as usize) };
            }
            out
        }
        _ => {
            let mut out = Image::new(w.saturating_mul(2), h);
            let ow = out.width as usize;
            for (k, px) in out.px.iter_mut().enumerate() {
                let (x, y) = (k % ow, k / ow);
                *px = if x < w as usize { at(left, x, y) } else { at(right, x - w as usize, y) };
            }
            out
        }
    }
}

struct Split;

fn split(_: &Setup) -> Box<dyn Processor> {
    Box::new(Split)
}

impl Processor for Split {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(f) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            set(o, 1, Value::None);
            return;
        };
        let (l, r) = stereo_split(f, count(pv(p, 0).round(), 1));
        set(o, 0, Value::Texture(Arc::new(l)));
        set(o, 1, Value::Texture(Arc::new(r)));
    }
}

struct Join;

fn join(_: &Setup) -> Box<dyn Processor> {
    Box::new(Join)
}

impl Processor for Join {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (l, r) = (input(i, 0).texture(), input(i, 1).texture());
        let out = match (l, r) {
            (Some(l), Some(r)) => Value::Texture(Arc::new(stereo_join(l, r, count(pv(p, 0).round(), 2)))),
            (Some(one), None) | (None, Some(one)) => Value::Texture(Arc::clone(one)),
            (None, None) => Value::None,
        };
        set(o, 0, out);
    }
}

#[cfg(test)]
mod dome_tests {
    use super::*;

    /// Sky blue above the horizon, red ground below, and a green mark straight ahead on the
    /// ground just under the horizon.
    fn world() -> Image {
        let (w, h) = (360u32, 180u32);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = ((k % 360) as i64, (k / 360) as i64);
            *px = if y < 90 {
                [0.0, 0.0, 1.0, 1.0]
            } else if (y - 100).abs() < 8 && (x - 180).abs() < 20 {
                [0.0, 1.0, 0.0, 1.0]
            } else {
                [1.0, 0.0, 0.0, 1.0]
            };
        }
        img
    }

    fn at(img: &Image, x: f32, y: f32) -> [f32; 4] {
        img.sample(x, y)
    }

    #[test]
    fn a_half_dome_shows_the_sky_inside_its_circle_and_black_outside() {
        let d = fulldome(&world(), 128, 180.0, 0.0, 0.0);
        assert_eq!((d.width, d.height), (128, 128));
        assert!(at(&d, 0.5, 0.5)[2] > 0.9, "the zenith is sky");
        assert!(at(&d, 0.5, 0.2)[2] > 0.9 && at(&d, 0.3, 0.5)[2] > 0.9, "inside is sky");
        assert!(d.get(0, 0)[..3].iter().all(|c| *c == 0.0), "a corner is outside the dome");
    }

    #[test]
    fn a_wider_dome_reaches_below_the_horizon_and_a_tilt_brings_the_front_into_view() {
        let wide = fulldome(&world(), 128, 230.0, 0.0, 0.0);
        assert!(at(&wide, 0.5, 0.995)[0] > 0.5, "past 180 degrees the ground shows at the rim");
        // the front is at the bottom of the master: tilting forward lifts the mark ahead into it
        let flat = fulldome(&world(), 256, 180.0, 0.0, 0.0);
        let tilted = fulldome(&world(), 256, 180.0, 30.0, 0.0);
        let green = |img: &Image| img.px.iter().filter(|p| p[1] > 0.5).count();
        assert_eq!(green(&flat), 0);
        assert!(green(&tilted) > 0, "the mark below the horizon ahead comes into view");
        let green_rows: Vec<usize> = tilted.px.iter().enumerate().filter(|(_, p)| p[1] > 0.5).map(|(k, _)| k / 256).collect();
        assert!(green_rows.iter().all(|r| *r > 128), "and it is in the front half, at the bottom");
        // hostile numbers still give a picture
        let h = fulldome(&world(), 16, f64::NAN, f64::INFINITY, -1.0e300);
        assert!(h.px.iter().all(|p| p.iter().all(|c| c.is_finite())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An equirectangular test picture: the left half (looking left) red, the right half blue,
    /// the top quarter (looking up) green.
    fn pano() -> Image {
        let (w, h) = (64u32, 32u32);
        let mut img = Image::new(w, h);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = (k as u32 % w, k as u32 / w);
            *px = if y < h / 4 {
                [0.0, 1.0, 0.0, 1.0]
            } else if x < w / 2 {
                [1.0, 0.0, 0.0, 1.0]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
        }
        img
    }

    #[test]
    fn turning_the_view_looks_at_the_right_part_of_the_panorama() {
        let p = pano();
        let at = |yaw: f64, pitch: f64| panorama_view(&p, 16, 16, yaw, pitch, 0.0, 30.0).mean();
        assert!(at(-90.0, 0.0)[0] > 0.9, "left is red");
        assert!(at(90.0, 0.0)[2] > 0.9, "right is blue");
        assert!(at(0.0, 80.0)[1] > 0.9, "up is green");
        // straight behind sits on the seam: both colours, no gap
        let back = at(180.0, 0.0);
        assert!(back[0] > 0.2 && back[2] > 0.2, "{back:?}");
        let wide = panorama_view(&p, 8, 4, f64::NAN, f64::INFINITY, 1e300, -5.0);
        assert!(wide.px.iter().all(|c| c.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn a_stereo_frame_splits_into_its_eyes_and_joins_back() {
        let (mut left, right) = (Image::filled(8, 4, [1.0, 0.0, 0.0, 1.0]), Image::filled(8, 4, [0.0, 0.0, 1.0, 1.0]));
        left.px[0] = [0.0, 1.0, 0.0, 1.0];
        for layout in [0, 1] {
            let frame = stereo_join(&left, &right, layout);
            assert_eq!(frame.px.len(), 2 * left.px.len());
            let (l, r) = stereo_split(&frame, layout);
            assert_eq!((l.width, l.height), (8, 4));
            assert_eq!(l.px, left.px, "layout {layout}");
            assert_eq!(r.px, right.px, "layout {layout}");
        }
        let ana = stereo_join(&left, &right, 2);
        assert!(ana.px[1][0] > 0.2 && ana.px[1][1] < 0.2, "red from the left eye, cyan from the right");
    }
}
