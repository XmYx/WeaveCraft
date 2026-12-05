//! Still renders beyond the viewer's one perspective picture, all on the CPU reference renderer:
//!
//! - [`render_equirect`]: a 360° equirectangular (latitude and longitude) picture from a point,
//!   made from six square views and resampled; the scene's y axis is up, longitude 0 looks
//!   along +z and +90° along +x.
//! - [`render_lens`]: a reference-quality picture with depth of field and motion blur, averaged
//!   over samples on a round lens (the eye moved across the aperture, the picture shifted so the
//!   focus distance stays sharp) and over the shutter (the orbit turning while it is open).

use weavecraft_nodes::{Image, OrbitView, render_orbit};

use crate::math::{self, V3};
use crate::scene::Scene;
use crate::view::{ViewSettings, build_splats};

/// The widest equirectangular picture.
pub const MAX_EQUIRECT_WIDTH: u32 = 4096;
/// The most lens and shutter samples.
pub const MAX_SAMPLES: u32 = 256;

const NO_HIGHLIGHT: [f32; 3] = [1.0, 0.7, 0.2];

/// The unit direction a face view looks along, for `orbit` and `tilt`.
fn forward(orbit: f32, tilt: f32) -> V3 {
    let probe = OrbitView { orbit, tilt, target: [0.0; 3], distance: 1.0, fov_deg: 90.0 };
    math::unit(probe.eye().map(|v| -v)).unwrap_or([0.0, 0.0, 1.0])
}

/// A `width`×`width/2` equirectangular picture of `scene` seen from `eye`.
pub fn render_equirect(scene: &Scene, settings: &ViewSettings, eye: V3, width: u32) -> Image {
    let mut s = settings.clone().sanitized();
    s.show_selection = false;
    let w = width.clamp(16, MAX_EQUIRECT_WIDTH);
    let h = (w / 2).max(8);
    let eye = eye.map(|v| if v.is_finite() { v } else { 0.0 });
    let splats = build_splats(scene, &s, eye, NO_HIGHLIGHT);
    let side = (w / 3).clamp(16, 2048);
    let half_pi = std::f32::consts::FRAC_PI_2;
    // four around, then up and down (just short of straight, which the orbit view does not take)
    let faces: Vec<(OrbitView, V3, Image)> = [(0.0, 0.0), (half_pi, 0.0), (2.0 * half_pi, 0.0), (3.0 * half_pi, 0.0), (0.0, -1.55), (0.0, 1.55)]
        .into_iter()
        .map(|(orbit, tilt)| {
            let f = forward(orbit, tilt);
            let view = OrbitView { orbit, tilt, target: math::add(eye, f), distance: 1.0, fov_deg: 110.0 };
            let img = render_orbit(&splats, &view, side, side, s.background);
            (view, f, img)
        })
        .collect();
    let mut out = Image::new(w, h);
    let ow = out.width as usize;
    for (k, px) in out.px.iter_mut().enumerate() {
        let (x, y) = ((k % ow) as f32, (k / ow) as f32);
        let lon = ((x + 0.5) / w as f32 - 0.5) * std::f32::consts::TAU;
        let lat = (0.5 - (y + 0.5) / h as f32) * std::f32::consts::PI;
        let d = [lat.cos() * lon.sin(), lat.sin(), lat.cos() * lon.cos()];
        let mut order: Vec<usize> = (0..faces.len()).collect();
        order.sort_by(|a, b| {
            let dot = |i: usize| faces.get(i).map_or(-2.0, |f| math::dot(f.1, d));
            dot(*b).total_cmp(&dot(*a))
        });
        let sample = order.iter().find_map(|i| {
            let (view, _, img) = faces.get(*i)?;
            let (p, depth) = view.project(side, side, math::add(eye, d))?;
            let inside = depth > 0.0 && (0.0..side as f32).contains(&p[0]) && (0.0..side as f32).contains(&p[1]);
            inside.then(|| img.sample(p[0] / side as f32, p[1] / side as f32))
        });
        *px = sample.unwrap_or([s.background, s.background, s.background, 1.0]);
    }
    out
}

/// A lens and shutter for [`render_lens`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    /// The aperture's radius in scene units; 0 is a pinhole (everything sharp).
    pub aperture: f32,
    /// How far from the eye the picture is sharp, in scene units; 0 or less focuses on the view's
    /// target.
    pub focus: f32,
    /// Radians the orbit turns while the shutter is open (motion blur); 0 freezes it.
    pub shutter_orbit: f32,
    /// Samples averaged.
    pub samples: u32,
}

impl Default for Lens {
    fn default() -> Self {
        Lens { aperture: 0.0, focus: 0.0, shutter_orbit: 0.0, samples: 32 }
    }
}

/// `img` moved by `shift` pixels (edges held).
fn shifted(img: &Image, shift: [f32; 2]) -> Image {
    if shift == [0.0, 0.0] {
        return img.clone();
    }
    let mut out = Image::new(img.width, img.height);
    let (w, h) = (img.width as f32, img.height as f32);
    let ow = out.width as usize;
    for (k, px) in out.px.iter_mut().enumerate() {
        let (x, y) = ((k % ow) as f32 + 0.5 - shift[0], (k / ow) as f32 + 0.5 - shift[1]);
        *px = img.sample(x / w, y / h);
    }
    out
}

/// A `w`×`h` picture of `scene` from `view` through `lens`: depth of field and motion blur by
/// averaging samples.
pub fn render_lens(scene: &Scene, settings: &ViewSettings, view: &OrbitView, w: u32, h: u32, lens: &Lens) -> Image {
    let s = settings.clone().sanitized();
    let mut v = view.sanitized();
    v.fov_deg = s.fov_deg;
    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
    let fin = |x: f32| if x.is_finite() { x } else { 0.0 };
    let (aperture, shutter) = (fin(lens.aperture).max(0.0), fin(lens.shutter_orbit).clamp(-std::f32::consts::TAU, std::f32::consts::TAU));
    let splats = build_splats(scene, &s, v.eye(), NO_HIGHLIGHT);
    if aperture == 0.0 && shutter == 0.0 {
        return render_orbit(&splats, &v, w, h, s.background);
    }
    let n = lens.samples.clamp(1, MAX_SAMPLES);
    let focus = if fin(lens.focus) > 0.0 { lens.focus } else { v.distance };
    // scene units the eye moves for one pixel of pan
    let mut probe = v;
    probe.pan(1.0, 0.0, h);
    let per_px = math::len(math::sub(probe.target, v.target)).max(1.0e-9);
    let mut sum = vec![[0.0f32; 4]; w as usize * h as usize];
    for k in 0..n {
        let t = (k as f32 + 0.5) / n as f32;
        let mut sv = v;
        sv.orbit += shutter * (t - 0.5);
        let fwd = math::unit(math::sub(sv.target, sv.eye())).unwrap_or([0.0, 0.0, 1.0]);
        let focus_point = math::add(sv.eye(), math::scale(fwd, focus));
        // an even spread over the lens disc (golden-angle spiral)
        let (r, a) = (t.sqrt() * aperture / per_px, k as f32 * 2.399_963);
        let mut lv = sv;
        lv.pan(r * a.cos(), r * a.sin(), h);
        let img = render_orbit(&splats, &lv, w, h, s.background);
        // shift the picture back so what lies at the focus distance stays put
        let shift = match (sv.project(w, h, focus_point), lv.project(w, h, focus_point)) {
            (Some((p0, _)), Some((p1, _))) => [p0[0] - p1[0], p0[1] - p1[1]],
            _ => [0.0, 0.0],
        };
        for (acc, px) in sum.iter_mut().zip(&shifted(&img, shift).px) {
            for (a, c) in acc.iter_mut().zip(px) {
                *a += c;
            }
        }
    }
    let mut out = Image::new(w, h);
    for (o, a) in out.px.iter_mut().zip(&sum) {
        *o = a.map(|c| c / n as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Object;
    use weavecraft_splat_format::Cloud;

    fn blob(c: &mut Cloud, at: V3, colour: [f32; 3]) {
        let dc = colour.map(|v| (v - 0.5) / weavecraft_splat_format::SH_C0);
        for i in 0..300 {
            let f = i as f32;
            let p = [at[0] + 0.3 * (f * 0.37).sin(), at[1] + 0.3 * (f * 0.61).cos(), at[2] + 0.3 * (f * 0.83).sin()];
            c.push(p, [0.12; 3], [1.0, 0.0, 0.0, 0.0], 0.95, dc, &[]);
        }
    }

    fn scene(c: Cloud) -> Scene {
        let mut s = Scene::default();
        s.objects.push(std::sync::Arc::new(Object::new("t", c)));
        s
    }

    /// The mean colour of a box of pixels.
    fn mean(img: &Image, x0: u32, y0: u32, x1: u32, y1: u32) -> [f32; 3] {
        let mut m = [0.0f32; 3];
        let mut n = 0.0;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.get(i64::from(x), i64::from(y));
                for (a, b) in m.iter_mut().zip(p) {
                    *a += b;
                }
                n += 1.0;
            }
        }
        m.map(|v| v / n)
    }

    #[test]
    fn a_360_picture_puts_each_side_where_it_belongs() {
        let mut c = Cloud::new(0);
        blob(&mut c, [3.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        blob(&mut c, [-3.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        blob(&mut c, [0.0, 3.0, 0.0], [0.0, 1.0, 0.0]);
        let img = render_equirect(&scene(c), &ViewSettings::default(), [0.0; 3], 128);
        assert_eq!((img.width, img.height), (128, 64));
        let right = mean(&img, 92, 28, 100, 36); // longitude +90°
        let left = mean(&img, 28, 28, 36, 36); // longitude -90°
        let up = mean(&img, 0, 0, 128, 4);
        assert!(right[0] > 0.3 && right[0] > 2.0 * right[2], "+x is red: {right:?}");
        assert!(left[2] > 0.3 && left[2] > 2.0 * left[0], "-x is blue: {left:?}");
        assert!(up[1] > 0.2, "up is green: {up:?}");
        let front = mean(&img, 60, 28, 68, 36);
        assert!(front.iter().all(|v| *v < 0.2), "nothing ahead: {front:?}");
    }

    /// The energy of the change from pixel to pixel (squared, so spreading an edge lowers it):
    /// blur lowers it.
    fn detail(img: &Image) -> f32 {
        let mut e = 0.0;
        for y in 1..img.height as i64 {
            for x in 1..img.width as i64 {
                let l = img.luma(x, y);
                e += (l - img.luma(x - 1, y)).powi(2) + (l - img.luma(x, y - 1)).powi(2);
            }
        }
        e
    }

    #[test]
    fn a_wide_lens_blurs_what_is_out_of_focus_and_the_shutter_blurs_motion() {
        let mut c = Cloud::new(0);
        blob(&mut c, [0.0, 0.0, 0.0], [1.0, 0.8, 0.2]);
        blob(&mut c, [3.0, 0.0, -6.0], [0.2, 0.6, 1.0]);
        let sc = scene(c);
        let view = OrbitView { orbit: 0.0, tilt: 0.0, target: [0.0; 3], distance: 3.0, fov_deg: 50.0 };
        let s = ViewSettings::default();
        let (w, h) = (96, 64);
        let pin = render_lens(&sc, &s, &view, w, h, &Lens::default());
        assert_eq!(pin.px, crate::view::render(&sc, &s, &view, w, h, NO_HIGHLIGHT).px, "a pinhole is the plain render");
        let near = render_lens(&sc, &s, &view, w, h, &Lens { aperture: 0.3, focus: 3.0, samples: 24, ..Lens::default() });
        let far = render_lens(&sc, &s, &view, w, h, &Lens { aperture: 0.3, focus: 40.0, samples: 24, ..Lens::default() });
        // the blob at the focus distance stays sharp when focused on, and blurs when the focus is far
        let (dn, df, dp) = (detail(&near), detail(&far), detail(&pin));
        assert!(dn > 1.3 * df, "{dn} vs {df} (pinhole {dp})");
        assert!(dn > 0.7 * dp, "in focus is nearly as sharp as a pinhole: {dn} vs {dp}");
        assert!(detail(&pin) > detail(&far));
        let moving = render_lens(&sc, &s, &view, w, h, &Lens { shutter_orbit: 0.4, samples: 16, ..Lens::default() });
        assert!(detail(&moving) < detail(&pin), "motion blur smooths the picture");
        assert!(moving.px.iter().all(|p| p.iter().all(|v| v.is_finite())));
    }
}
