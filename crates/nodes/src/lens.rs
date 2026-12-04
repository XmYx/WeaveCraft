//! `track.lens`: unbends (or bends) a frame with the lens model the camera solver uses
//! ([`weavecraft_core::lens`]), and hands the same warp out as an ST-map for other apps.
//!
//! ST-map convention: red is the source column and green the source row, both 0..1 across the
//! image, green counted from the bottom (the compositing-app convention); pixels whose source lies
//! outside the frame get alpha 0.

use std::sync::Arc;

use weavecraft_core::lens::{Lens, Model};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.lens",
            "Lens Distortion",
            place(),
            "Removes or adds lens distortion with the solver's lens model, and outputs the ST-map for other apps.",
            lens,
        )
        .i("in", K::Texture)
        .i("focal", K::Control)
        .o("out", K::Texture)
        .o("stmap", K::Texture)
        .c("mode", "Mode", 0, &["Undistort", "Distort"])
        .c("model", "Model", 0, &Model::NAMES)
        .p("k1", "Radial k1", 0.0, -2.0, 2.0)
        .p("k2", "Radial k2", 0.0, -2.0, 2.0)
        .p("k3", "Radial k3", 0.0, -2.0, 2.0)
        .p("p1", "Tangential p1", 0.0, -0.5, 0.5)
        .p("p2", "Tangential p2", 0.0, -0.5, 0.5)
        .p("focal", "Focal length (× width)", 1.0, 0.2, 8.0)
        .p("cx", "Centre X offset", 0.0, -0.5, 0.5)
        .p("cy", "Centre Y offset", 0.0, -0.5, 0.5),
    );
}

/// The warp one lens node applies, in a form a file writer can reuse.
pub struct Warp {
    pub lens: Lens,
    /// Focal length as a fraction of the image width.
    pub focal: f64,
    pub cx: f64,
    pub cy: f64,
    /// True to bend an ideal image into a distorted one.
    pub distort: bool,
}

impl Warp {
    /// Where output pixel centre `(u, v)` (0..1) reads its source from.
    pub fn source(&self, u: f64, v: f64, aspect: f64) -> (f64, f64) {
        let f = self.focal.max(1e-3);
        let (x, y) = ((u - 0.5 - self.cx) / f, (v - 0.5 - self.cy) / (f * aspect));
        let (sx, sy) = if self.distort { self.lens.undistort(x, y) } else { self.lens.distort(x, y) };
        (sx * f + 0.5 + self.cx, sy * f * aspect + 0.5 + self.cy)
    }

    /// The ST-map of this warp for a `w`×`h` frame.
    pub fn stmap(&self, w: u32, h: u32) -> Image {
        let mut img = Image::new(w, h);
        let aspect = f64::from(img.height) / f64::from(img.width);
        let w = img.width as usize;
        let hh = f64::from(img.height);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (u, v) = (((k % w) as f64 + 0.5) / w as f64, ((k / w) as f64 + 0.5) / hh);
            let (su, sv) = self.source(u, v, aspect);
            let inside = (0.0..=1.0).contains(&su) && (0.0..=1.0).contains(&sv);
            *px = [su as f32, (1.0 - sv) as f32, 0.0, if inside { 1.0 } else { 0.0 }];
        }
        img
    }
}

/// The warp a node with parameters `p` and focal length `focal` applies.
pub fn warp_of(p: &[f64], focal: f64) -> Warp {
    let model = Model::from_index(pv(p, 1) as usize);
    Warp {
        lens: Lens { model, k1: pv(p, 2), k2: pv(p, 3), k3: pv(p, 4), p1: pv(p, 5), p2: pv(p, 6) },
        focal,
        cx: pv(p, 8),
        cy: pv(p, 9),
        distort: pv(p, 0) >= 0.5,
    }
}

struct LensNode;

fn lens(_: &Setup) -> Box<dyn Processor> {
    Box::new(LensNode)
}

impl Processor for LensNode {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let warp = warp_of(p, ctl(i, 1, pv(p, 7)).clamp(0.2, 8.0));
        let map = warp.stmap(src.width, src.height);
        let mut out = Image::new(src.width, src.height);
        for (dst, m) in out.px.iter_mut().zip(&map.px) {
            if m[3] > 0.0 {
                *dst = src.sample(m[0], 1.0 - m[1]);
            }
        }
        set(o, 0, Value::Texture(Arc::new(out)));
        set(o, 1, Value::Texture(Arc::new(map)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &[f64], img: Image) -> Vec<Value> {
        let mut n = lens(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None, Value::None];
        n.process(&Cx::at(0.0, 0.016, 0), p, &[&Value::Texture(Arc::new(img)), &Value::None], &mut o);
        o
    }

    #[test]
    fn a_zero_lens_is_a_clean_pass_through() {
        let mut img = Image::filled(16, 16, [0.2, 0.4, 0.6, 1.0]);
        img.px[40] = [1.0, 0.0, 0.0, 1.0];
        let p = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let o = run(&p, img.clone());
        let out = o[0].texture().map(|t| t.mean()).unwrap_or_default();
        assert!((out[0] - img.mean()[0]).abs() < 1e-3);
    }

    #[test]
    fn the_stmap_is_the_identity_without_distortion_and_moves_with_it() {
        let flat = warp_of(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 1.0).stmap(8, 8);
        // pixel (0,0): centre at (1/16, 1/16) -> red 1/16, green 15/16 (rows count from the bottom)
        assert!((flat.px[0][0] - 1.0 / 16.0).abs() < 1e-5 && (flat.px[0][1] - 15.0 / 16.0).abs() < 1e-5);
        let barrel = warp_of(&[0.0, 0.0, -0.3, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 1.0).stmap(8, 8);
        assert_ne!(flat.px[7], barrel.px[7]);
    }

    #[test]
    fn distort_then_undistort_restores_the_frame() {
        let mut img = Image::new(64, 64);
        for (k, px) in img.px.iter_mut().enumerate() {
            let (x, y) = (k % 64, k / 64);
            *px = [x as f32 / 63.0, y as f32 / 63.0, 0.0, 1.0];
        }
        let bend = run(&[1.0, 0.0, -0.1, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0], img.clone());
        let bent = bend[0].texture().map(|t| (**t).clone()).unwrap_or_else(|| Image::new(1, 1));
        let back = run(&[0.0, 0.0, -0.1, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0], bent);
        let b = back[0].texture().map(|t| (**t).clone()).unwrap_or_else(|| Image::new(1, 1));
        let c = b.get(32, 32);
        assert!((c[0] - 32.0 / 63.0).abs() < 0.03 && (c[1] - 32.0 / 63.0).abs() < 0.03, "{c:?}");
    }
}
