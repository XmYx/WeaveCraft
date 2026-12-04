//! Conversions between the graph's values and `weavecraft-vision`'s buffers, shared by the
//! Track node modules.

use std::sync::Arc;

use weavecraft_vision::image::{Gray, Rgba};

use crate::{Image, TrackPoint, Tracks, Value};

/// The luminance of a frame, in pixels.
pub(crate) fn gray(img: &Image) -> Gray {
    let (w, h) = (img.width as usize, img.height as usize);
    let data: Vec<f32> = img.px.iter().map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).collect();
    Gray::from_vec(w, h, &data)
}

/// A frame as an RGBA buffer.
pub(crate) fn rgba(img: &Image) -> Rgba {
    Rgba { width: img.width as usize, height: img.height as usize, px: img.px.clone() }
}

/// An RGBA buffer as a frame.
pub(crate) fn image(r: &Rgba) -> Image {
    let mut img = Image::new(r.width as u32, r.height as u32);
    for (o, p) in img.px.iter_mut().zip(&r.px) {
        *o = *p;
    }
    img
}

/// A mask as a frame (white inside, alpha 1).
pub(crate) fn mask_image(m: &Gray) -> Image {
    let mut img = Image::new(m.width as u32, m.height as u32);
    for (o, v) in img.px.iter_mut().zip(&m.data) {
        let v = v.clamp(0.0, 1.0);
        *o = [v, v, v, 1.0];
    }
    img
}

/// A matte from a frame: its alpha when the frame has transparency, else its luminance.
pub(crate) fn matte(img: &Image) -> Gray {
    let has_alpha = img.px.iter().any(|p| p[3] < 0.999);
    let data: Vec<f32> = img.px.iter().map(|p| if has_alpha { p[3] } else { 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2] }).collect();
    Gray::from_vec(img.width as usize, img.height as usize, &data)
}

/// Pixel points of a frame `w × h` as normalised track points.
pub(crate) fn tracks(points: impl IntoIterator<Item = (u32, f64, f64, f32)>, w: usize, h: usize) -> Value {
    let (wf, hf) = (w.max(1) as f64, h.max(1) as f64);
    let points = points
        .into_iter()
        .take(100_000)
        .filter(|p| p.1.is_finite() && p.2.is_finite())
        .map(|(id, x, y, score)| TrackPoint {
            id,
            x: ((x + 0.5) / wf) as f32,
            y: ((y + 0.5) / hf) as f32,
            score: if score.is_finite() { score.clamp(0.0, 1.0) } else { 0.0 },
        })
        .collect();
    Value::Track(Arc::new(Tracks { points }))
}

/// Normalised track points as pixel positions in a frame `w × h`.
pub(crate) fn pixels(t: &Tracks, w: usize, h: usize) -> Vec<(u32, f64, f64, f32)> {
    t.points
        .iter()
        .take(100_000)
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .map(|p| (p.id, f64::from(p.x) * w as f64 - 0.5, f64::from(p.y) * h as f64 - 0.5, p.score))
        .collect()
}

/// The luminance of a frame at most `max_width` pixels wide (halved until it fits), for
/// trackers that must keep up with live input; positions they report are normalised, so the
/// working size does not show outside.
pub(crate) fn work_gray(img: &Image, max_width: f64) -> Gray {
    let mut g = gray(img);
    let max = if max_width.is_finite() { max_width.clamp(32.0, 16_384.0) as usize } else { 640 };
    while g.width > max && g.width > 32 {
        g = g.half();
    }
    g
}

/// The moment a tracker's frame budget (milliseconds) runs out; `None` for no limit.
pub(crate) fn deadline(ms: f64) -> Option<std::time::Instant> {
    (ms.is_finite() && ms > 0.0).then(|| std::time::Instant::now() + std::time::Duration::from_secs_f64(ms.min(10_000.0) / 1000.0))
}

/// Remembers the last frame a tracker saw, so a frame a live source holds (the same image again,
/// because no new one arrived) is not tracked twice: tracking an unchanged frame would read as
/// no motion and slow every point down.
#[derive(Default)]
pub(crate) struct Fresh(Option<std::sync::Arc<Image>>);

impl Fresh {
    /// True when `img` is a new frame (and remembers it).
    pub(crate) fn fresh(&mut self, img: &std::sync::Arc<Image>) -> bool {
        if self.0.as_ref().is_some_and(|last| std::sync::Arc::ptr_eq(last, img)) {
            return false;
        }
        self.0 = Some(img.clone());
        true
    }
}
