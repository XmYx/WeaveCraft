//! What goes into a model job and what comes out, independent of any node or engine.
//!
//! Pictures are RGBA in 0..1, row by row from the top left, the same layout as a texture on a wire
//! (`weavecraft_nodes::Image`), so a node hands one over with one copy. Every constructor checks
//! sizes, because a job's input may come from a hostile file.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::error::AiError;

/// The largest picture side a job accepts.
pub const MAX_SIDE: u32 = 4096;
/// The longest sound a job accepts: ten minutes at 48 kHz.
pub const MAX_SAMPLES: usize = 48_000 * 600;
/// The most prompts (clicks) one request carries.
pub const MAX_PROMPTS: usize = 64;
/// The longest text one request carries, in bytes.
pub const MAX_TEXT: usize = 4096;

/// A picture: RGBA in 0..1.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[f32; 4]>,
}

impl Picture {
    /// Checks the sides and the pixel count; non-finite channels become 0.
    pub fn new(width: u32, height: u32, mut rgba: Vec<[f32; 4]>) -> Result<Picture, AiError> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(AiError::input(format!("a picture of {width}×{height} is outside 1–{MAX_SIDE} pixels a side")));
        }
        if rgba.len() != width as usize * height as usize {
            return Err(AiError::input("the picture's pixels do not match its size"));
        }
        for p in &mut rgba {
            for c in p.iter_mut() {
                if !c.is_finite() {
                    *c = 0.0;
                }
            }
        }
        Ok(Picture { width, height, rgba })
    }

    /// The pixel at `x`, `y`, clamped to the edges.
    pub fn get(&self, x: i64, y: i64) -> [f32; 4] {
        let x = x.clamp(0, i64::from(self.width) - 1) as usize;
        let y = y.clamp(0, i64::from(self.height) - 1) as usize;
        self.rgba.get(y * self.width as usize + x).copied().unwrap_or([0.0; 4])
    }

    /// A cheap fingerprint: the size and a strided sample of the pixels. Engines use it to keep
    /// work for a picture they have already seen (an image embedding).
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        mix(u64::from(self.width));
        mix(u64::from(self.height));
        let step = (self.rgba.len() / 4096).max(1);
        for p in self.rgba.iter().step_by(step) {
            for c in p {
                mix(u64::from(c.to_bits()));
            }
        }
        h
    }

    /// Bilinear sample at continuous pixel coordinates (pixel centres at `.5`).
    pub fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let a = self.get(x0, y0);
        let b = self.get(x0 + 1, y0);
        let c = self.get(x0, y0 + 1);
        let d = self.get(x0 + 1, y0 + 1);
        let mut out = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            out[i] = top + (bottom - top) * ty;
        }
        out
    }

    /// The picture resized to `width` × `height` (bilinear; area-averaged when shrinking by more
    /// than two, so detail does not alias).
    pub fn resized(&self, width: u32, height: u32) -> Picture {
        let (w, h) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        let sx = self.width as f32 / w as f32;
        let sy = self.height as f32 / h as f32;
        let taps_x = (sx.ceil() as usize).clamp(1, 8);
        let taps_y = (sy.ceil() as usize).clamp(1, 8);
        let mut rgba = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                for j in 0..taps_y {
                    for i in 0..taps_x {
                        let px = (x as f32 + (i as f32 + 0.5) / taps_x as f32) * sx;
                        let py = (y as f32 + (j as f32 + 0.5) / taps_y as f32) * sy;
                        let s = self.sample(px, py);
                        for k in 0..4 {
                            acc[k] += s[k];
                        }
                    }
                }
                let n = (taps_x * taps_y) as f32;
                rgba.push(acc.map(|v| v / n));
            }
        }
        Picture { width: w, height: h, rgba }
    }
}

/// One channel over a grid: depth, a mask, an alpha matte.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

impl Field {
    /// Checks the sides and the value count; non-finite values become 0.
    pub fn new(width: u32, height: u32, mut values: Vec<f32>) -> Result<Field, AiError> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || values.len() != width as usize * height as usize {
            return Err(AiError::input("a model returned a field whose values do not match its size"));
        }
        for v in &mut values {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        Ok(Field { width, height, values })
    }

    /// The smallest and largest value (0, 0 when empty).
    pub fn range(&self) -> (f32, f32) {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &v in &self.values {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 0.0) }
    }

    /// The values stretched to 0..1 (all zero when flat).
    pub fn normalised(&self) -> Field {
        let (lo, hi) = self.range();
        let span = hi - lo;
        let values = if span > f32::EPSILON { self.values.iter().map(|v| (v - lo) / span).collect() } else { vec![0.0; self.values.len()] };
        Field { width: self.width, height: self.height, values }
    }

    /// The value at `x`, `y`, clamped to the edges.
    pub fn get(&self, x: i64, y: i64) -> f32 {
        let x = x.clamp(0, i64::from(self.width) - 1) as usize;
        let y = y.clamp(0, i64::from(self.height) - 1) as usize;
        self.values.get(y * self.width as usize + x).copied().unwrap_or(0.0)
    }

    /// The field resized to `width` × `height` (bilinear).
    pub fn resized(&self, width: u32, height: u32) -> Field {
        let (w, h) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        let sx = self.width as f32 / w as f32;
        let sy = self.height as f32 / h as f32;
        let mut values = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            for x in 0..w {
                let fx = (x as f32 + 0.5) * sx - 0.5;
                let fy = (y as f32 + 0.5) * sy - 0.5;
                let (x0, y0) = (fx.floor(), fy.floor());
                let (tx, ty) = (fx - x0, fy - y0);
                let (x0, y0) = (x0 as i64, y0 as i64);
                let top = self.get(x0, y0) * (1.0 - tx) + self.get(x0 + 1, y0) * tx;
                let bottom = self.get(x0, y0 + 1) * (1.0 - tx) + self.get(x0 + 1, y0 + 1) * tx;
                values.push(top * (1.0 - ty) + bottom * ty);
            }
        }
        Field { width: w, height: h, values }
    }
}

/// Mono audio.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub rate: f64,
    pub samples: Vec<f32>,
}

impl Sound {
    /// Checks the rate and length; non-finite samples become silence.
    pub fn new(rate: f64, mut samples: Vec<f32>) -> Result<Sound, AiError> {
        if !rate.is_finite() || !(1000.0..=768_000.0).contains(&rate) {
            return Err(AiError::input("the sound's sample rate is outside 1–768 kHz"));
        }
        if samples.len() > MAX_SAMPLES {
            return Err(AiError::input("the sound is longer than a job accepts (ten minutes)"));
        }
        for s in &mut samples {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        Ok(Sound { rate, samples })
    }
}

/// A click on a picture, in 0..1 of its width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prompt {
    pub x: f32,
    pub y: f32,
    /// `true` adds the region under the click, `false` removes it.
    pub include: bool,
}

/// One input of a job.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Picture(Arc<Picture>),
    Sound(Arc<Sound>),
    Text(Arc<str>),
    Prompts(Vec<Prompt>),
    Numbers(Arc<[f32]>),
}

/// A job's inputs and settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub inputs: Vec<Input>,
    /// Named numeric settings (steps, guidance, size); engines read them with defaults.
    pub params: BTreeMap<String, f64>,
    pub seed: u64,
}

impl Request {
    pub fn new() -> Request {
        Request::default()
    }

    /// Adds an input, refusing text or prompt lists over the limits.
    pub fn with(mut self, input: Input) -> Result<Request, AiError> {
        match &input {
            Input::Text(t) if t.len() > MAX_TEXT => return Err(AiError::input("the text is longer than a job accepts")),
            Input::Prompts(p) if p.len() > MAX_PROMPTS => return Err(AiError::input("too many clicks for one job")),
            Input::Prompts(p) if p.iter().any(|q| !q.x.is_finite() || !q.y.is_finite()) => return Err(AiError::input("a click is not a number")),
            _ => {}
        }
        self.inputs.push(input);
        Ok(self)
    }

    /// Sets a numeric setting; non-finite values are dropped.
    pub fn param(mut self, key: &str, value: f64) -> Request {
        if value.is_finite() {
            self.params.insert(key.into(), value);
        }
        self
    }

    pub fn seed(mut self, seed: u64) -> Request {
        self.seed = seed;
        self
    }

    /// The first picture, if any.
    pub fn picture(&self) -> Option<&Arc<Picture>> {
        self.inputs.iter().find_map(|i| if let Input::Picture(p) = i { Some(p) } else { None })
    }

    /// The first sound, if any.
    pub fn sound(&self) -> Option<&Arc<Sound>> {
        self.inputs.iter().find_map(|i| if let Input::Sound(s) = i { Some(s) } else { None })
    }

    /// The first text, if any.
    pub fn text(&self) -> Option<&str> {
        self.inputs.iter().find_map(|i| if let Input::Text(t) = i { Some(&**t) } else { None })
    }

    /// Every prompt, in order.
    pub fn prompts(&self) -> Vec<Prompt> {
        self.inputs.iter().filter_map(|i| if let Input::Prompts(p) = i { Some(p.as_slice()) } else { None }).flatten().copied().collect()
    }

    /// A setting held to `min..=max`, or `default` when missing.
    pub fn get(&self, key: &str, default: f64, min: f64, max: f64) -> f64 {
        self.params.get(key).copied().filter(|v| v.is_finite()).map_or(default, |v| v.clamp(min, max))
    }
}

/// What a job produced.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Picture(Arc<Picture>),
    Field(Arc<Field>),
    Sound(Arc<Sound>),
    /// An embedding or a parameter vector.
    Vector(Arc<[f32]>),
    Text(Arc<str>),
    Many(Vec<Output>),
}

impl Output {
    pub fn field(&self) -> Option<&Arc<Field>> {
        match self {
            Output::Field(f) => Some(f),
            Output::Many(v) => v.iter().find_map(Output::field),
            _ => None,
        }
    }

    pub fn picture(&self) -> Option<&Arc<Picture>> {
        match self {
            Output::Picture(p) => Some(p),
            Output::Many(v) => v.iter().find_map(Output::picture),
            _ => None,
        }
    }

    pub fn vector(&self) -> Option<&Arc<[f32]>> {
        match self {
            Output::Vector(v) => Some(v),
            Output::Many(v) => v.iter().find_map(Output::vector),
            _ => None,
        }
    }

    pub fn sound(&self) -> Option<&Arc<Sound>> {
        match self {
            Output::Sound(s) => Some(s),
            Output::Many(v) => v.iter().find_map(Output::sound),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_sizes_are_refused() {
        assert!(Picture::new(0, 4, vec![]).is_err());
        assert!(Picture::new(MAX_SIDE + 1, 1, vec![[0.0; 4]; MAX_SIDE as usize + 1]).is_err());
        assert!(Picture::new(2, 2, vec![[0.0; 4]; 3]).is_err());
        let p = Picture::new(1, 1, vec![[f32::NAN, 1.0, f32::INFINITY, 0.5]]).unwrap();
        assert_eq!(p.rgba[0], [0.0, 1.0, 0.0, 0.5]);
        assert!(Field::new(2, 2, vec![0.0; 5]).is_err());
        assert!(Sound::new(f64::NAN, vec![]).is_err());
        assert!(Sound::new(48_000.0, vec![0.0; MAX_SAMPLES + 1]).is_err());
        assert!(Request::new().with(Input::Text("x".repeat(MAX_TEXT + 1).into())).is_err());
        assert!(Request::new().with(Input::Prompts(vec![Prompt { x: f32::NAN, y: 0.0, include: true }])).is_err());
    }

    #[test]
    fn resizing_keeps_flat_colour_and_ranges() {
        let p = Picture::new(64, 32, vec![[0.25, 0.5, 0.75, 1.0]; 64 * 32]).unwrap();
        let small = p.resized(7, 5);
        assert_eq!((small.width, small.height), (7, 5));
        assert!(small.rgba.iter().all(|c| (c[1] - 0.5).abs() < 1e-5));
        let f = Field::new(2, 1, vec![2.0, 6.0]).unwrap();
        assert_eq!(f.normalised().values, vec![0.0, 1.0]);
        assert_eq!(Field::new(1, 1, vec![3.0]).unwrap().normalised().values, vec![0.0]);
        assert_eq!(f.resized(4, 2).values.len(), 8);
    }

    #[test]
    fn settings_are_held_to_their_range() {
        let r = Request::new().param("steps", 1e9).param("bad", f64::NAN);
        assert_eq!(r.get("steps", 4.0, 1.0, 50.0), 50.0);
        assert_eq!(r.get("bad", 4.0, 1.0, 50.0), 4.0);
        assert_eq!(r.get("missing", 4.0, 1.0, 50.0), 4.0);
    }
}
