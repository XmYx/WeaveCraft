//! The values that travel on wires while a graph runs, one variant per [`DataKind`].
//!
//! Large values (textures, geometry, splats, tracks, spectra) are shared behind an `Arc`, so a
//! value read by several nodes or handed across clocks is never copied.
//!
//! [`DataKind`]: weavecraft_core::DataKind

use std::sync::Arc;

use weavecraft_core::DataKind;

/// The largest texture side, in pixels.
pub const MAX_TEXTURE_SIDE: u32 = 4096;
/// The most points one geometry value holds.
pub const MAX_POINTS: usize = 1 << 20;
/// The most splats one splat value holds.
pub const MAX_SPLATS: usize = 1 << 20;
/// The most events one wire carries in one tick.
pub const MAX_EVENTS: usize = 4096;

/// One value on a wire.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    /// Nothing yet (an unconnected input, or a node that has not run).
    #[default]
    None,
    /// One block of mono audio samples.
    Audio(Vec<f32>),
    /// One block of several audio channels (voices, a surround bed) on an audio wire.
    Multi(Multi),
    /// One control value.
    Control(f64),
    /// Triggers and other timestamped events.
    Events(Vec<Event>),
    /// MIDI notes.
    Midi(Vec<Note>),
    Texture(Arc<Image>),
    Geometry(Arc<Points>),
    Splat(Arc<Splats>),
    Track(Arc<Tracks>),
    Spectrum(Arc<Spectrum>),
    /// Text.
    Data(Arc<str>),
}

/// The value an unconnected input reads.
pub static NONE: Value = Value::None;

impl Value {
    /// The kind of data this value is, or `None` for [`Value::None`].
    pub fn kind(&self) -> Option<DataKind> {
        Some(match self {
            Value::None => return None,
            Value::Audio(_) | Value::Multi(_) => DataKind::Audio,
            Value::Control(_) => DataKind::Control,
            Value::Events(_) => DataKind::Events,
            Value::Midi(_) => DataKind::Midi,
            Value::Texture(_) => DataKind::Texture,
            Value::Geometry(_) => DataKind::Geometry,
            Value::Splat(_) => DataKind::Splat,
            Value::Track(_) => DataKind::Track,
            Value::Spectrum(_) => DataKind::Spectrum,
            Value::Data(_) => DataKind::Data,
        })
    }

    /// The control value, if this is a finite one.
    pub fn control(&self) -> Option<f64> {
        match self {
            Value::Control(v) if v.is_finite() => Some(*v),
            _ => None,
        }
    }

    /// The mono block; a multichannel block gives its first channel (fold it with Channels Mix
    /// to hear every channel in a mono node).
    pub fn audio(&self) -> Option<&[f32]> {
        match self {
            Value::Audio(v) => Some(v),
            Value::Multi(m) => Some(m.channel(0)),
            _ => None,
        }
    }

    /// The multichannel block, if this is one.
    pub fn multi(&self) -> Option<&Multi> {
        match self {
            Value::Multi(m) => Some(m),
            _ => None,
        }
    }

    /// How many audio channels the value holds (1 for mono audio, 0 for anything else).
    pub fn channels(&self) -> usize {
        match self {
            Value::Audio(_) => 1,
            Value::Multi(m) => m.channels,
            _ => 0,
        }
    }

    /// Channel `c` of an audio value (mono audio has only channel 0).
    pub fn channel(&self, c: usize) -> Option<&[f32]> {
        match self {
            Value::Audio(v) if c == 0 => Some(v),
            Value::Multi(m) if c < m.channels => Some(m.channel(c)),
            _ => None,
        }
    }

    /// The events, or none.
    pub fn events(&self) -> &[Event] {
        match self {
            Value::Events(v) => v,
            _ => &[],
        }
    }

    /// The notes, or none.
    pub fn notes(&self) -> &[Note] {
        match self {
            Value::Midi(v) => v,
            _ => &[],
        }
    }

    pub fn texture(&self) -> Option<&Arc<Image>> {
        match self {
            Value::Texture(v) => Some(v),
            _ => None,
        }
    }

    pub fn geometry(&self) -> Option<&Arc<Points>> {
        match self {
            Value::Geometry(v) => Some(v),
            _ => None,
        }
    }

    pub fn splats(&self) -> Option<&Arc<Splats>> {
        match self {
            Value::Splat(v) => Some(v),
            _ => None,
        }
    }

    pub fn track(&self) -> Option<&Arc<Tracks>> {
        match self {
            Value::Track(v) => Some(v),
            _ => None,
        }
    }

    pub fn spectrum(&self) -> Option<&Arc<Spectrum>> {
        match self {
            Value::Spectrum(v) => Some(v),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Data(v) => Some(v),
            _ => None,
        }
    }

    /// One number that stands for the value, for probes and graphs: a control's value, an audio
    /// block's RMS, a texture's mean luminance, or how many events or notes arrived. `None` for
    /// values with no useful single number.
    pub fn scalar(&self) -> Option<f64> {
        let v = match self {
            Value::Control(v) => *v,
            Value::Audio(a) if !a.is_empty() => (a.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / a.len() as f64).sqrt(),
            Value::Multi(m) if !m.samples.is_empty() => (m.samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / m.samples.len() as f64).sqrt(),
            Value::Events(e) => e.len() as f64,
            Value::Midi(n) => n.len() as f64,
            Value::Texture(t) => {
                let m = t.mean();
                f64::from(0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2])
            }
            Value::Geometry(g) => g.pos.len() as f64,
            Value::Splat(s) => s.items.len() as f64,
            Value::Track(t) => t.points.len() as f64,
            _ => return None,
        };
        v.is_finite().then_some(v)
    }

    /// Does the value hold a NaN or infinity (control values and audio blocks are checked)?
    pub fn is_non_finite(&self) -> bool {
        match self {
            Value::Control(v) => !v.is_finite(),
            Value::Audio(a) => a.iter().any(|s| !s.is_finite()),
            Value::Multi(m) => m.samples.iter().any(|s| !s.is_finite()),
            _ => false,
        }
    }

    /// A one-line description for viewers and agents.
    pub fn describe(&self) -> String {
        match self {
            Value::None => "none".into(),
            Value::Audio(v) => {
                let peak = v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                format!("audio: {} samples, peak {peak:.3}", v.len())
            }
            Value::Multi(m) => {
                let peak = m.samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
                format!("audio: {} channels of {} samples, peak {peak:.3}", m.channels, m.frames())
            }
            Value::Control(v) => format!("{v:.4}"),
            Value::Events(v) => format!("{} events", v.len()),
            Value::Midi(v) => format!("{} notes", v.len()),
            Value::Texture(t) => format!("texture {}×{}", t.width, t.height),
            Value::Geometry(g) => format!("{} points", g.pos.len()),
            Value::Splat(s) => format!("{} splats", s.items.len()),
            Value::Track(t) => format!("{} tracks", t.points.len()),
            Value::Spectrum(s) => format!("spectrum: {} bins", s.mags.len()),
            Value::Data(s) => s.chars().take(80).collect(),
        }
    }
}

/// The most channels one multichannel audio value holds.
pub const MAX_CHANNELS: usize = 64;

/// Several channels of one audio block, one channel after another (`channels` runs of
/// [`Multi::frames`] samples).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Multi {
    pub channels: usize,
    pub samples: Vec<f32>,
}

impl Multi {
    /// Samples in each channel.
    pub fn frames(&self) -> usize {
        self.samples.len().checked_div(self.channels).unwrap_or(0)
    }

    /// Channel `c` (empty past the last).
    pub fn channel(&self, c: usize) -> &[f32] {
        let n = self.frames();
        self.samples.get(c * n..(c + 1) * n).unwrap_or(&[])
    }

    /// Channel `c`, to write (empty past the last).
    pub fn channel_mut(&mut self, c: usize) -> &mut [f32] {
        let n = self.frames();
        self.samples.get_mut(c * n..(c + 1) * n).unwrap_or(&mut [])
    }

    /// Makes it `channels` (at most [`MAX_CHANNELS`]) of `frames` silent samples, keeping its
    /// allocation when it is big enough.
    pub fn reset(&mut self, channels: usize, frames: usize) {
        self.channels = channels.min(MAX_CHANNELS);
        self.samples.clear();
        self.samples.resize(self.channels * frames, 0.0);
    }
}

/// A timestamped event: a trigger, a contact, an OSC value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Seconds since the transport started.
    pub at: f64,
    /// The event's value (a trigger's strength, a contact's speed).
    pub value: f64,
}

/// A MIDI note on or off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    /// Seconds since the transport started.
    pub at: f64,
    pub key: u8,
    /// 0..1.
    pub velocity: f32,
    pub on: bool,
}

/// An RGBA image in linear light, straight (not premultiplied) alpha, rows top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub px: Vec<[f32; 4]>,
}

impl Image {
    /// A transparent black image; sides are held to 1..=[`MAX_TEXTURE_SIDE`].
    pub fn new(width: u32, height: u32) -> Image {
        let width = width.clamp(1, MAX_TEXTURE_SIDE);
        let height = height.clamp(1, MAX_TEXTURE_SIDE);
        Image { width, height, px: vec![[0.0; 4]; width as usize * height as usize] }
    }

    /// An image filled with one colour.
    pub fn filled(width: u32, height: u32, c: [f32; 4]) -> Image {
        let mut i = Image::new(width, height);
        i.px.fill(c);
        i
    }

    /// The pixel at `x`, `y`, clamped to the edges.
    pub fn get(&self, x: i64, y: i64) -> [f32; 4] {
        let x = x.clamp(0, i64::from(self.width) - 1) as usize;
        let y = y.clamp(0, i64::from(self.height) - 1) as usize;
        self.px.get(y * self.width as usize + x).copied().unwrap_or([0.0; 4])
    }

    /// Bilinear sample at normalized `u`, `v` (0..1 across the image), clamped to the edges.
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let fx = if u.is_finite() { u * self.width as f32 - 0.5 } else { 0.0 };
        let fy = if v.is_finite() { v * self.height as f32 - 0.5 } else { 0.0 };
        let x0 = fx.floor();
        let y0 = fy.floor();
        let tx = fx - x0;
        let ty = fy - y0;
        let (x0, y0) = (x0 as i64, y0 as i64);
        let a = self.get(x0, y0);
        let b = self.get(x0 + 1, y0);
        let c = self.get(x0, y0 + 1);
        let d = self.get(x0 + 1, y0 + 1);
        let mut out = [0.0; 4];
        for (k, o) in out.iter_mut().enumerate() {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bottom = c[k] + (d[k] - c[k]) * tx;
            *o = top + (bottom - top) * ty;
        }
        out
    }

    /// The luminance at `x`, `y`.
    pub fn luma(&self, x: i64, y: i64) -> f32 {
        let p = self.get(x, y);
        0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
    }

    /// 8-bit sRGB-encoded RGBA, for viewers and PNG files.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            for c in &p[..3] {
                out.push(to_u8(linear_to_srgb(*c)));
            }
            out.push(to_u8(p[3]));
        }
        out
    }

    /// The mean of every channel, for tests and summaries.
    pub fn mean(&self) -> [f32; 4] {
        let mut m = [0.0f64; 4];
        for p in &self.px {
            for (a, b) in m.iter_mut().zip(p) {
                *a += f64::from(*b);
            }
        }
        let n = self.px.len().max(1) as f64;
        m.map(|v| (v / n) as f32)
    }
}

fn to_u8(v: f32) -> u8 {
    if v.is_finite() { (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 } else { 0 }
}

/// The sRGB transfer curve.
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// The most named attributes one geometry value carries.
pub const MAX_ATTRS: usize = 16;
/// The longest attribute name, in characters.
pub const MAX_ATTR_NAME: usize = 32;
/// Names that stand for a point's position, colour or number rather than an attribute of its
/// own: the attribute nodes read them, and writing `x`, `y`, `z`, `r`, `g`, `b` or `a` moves or
/// colours the points.
pub const BUILT_IN_ATTRS: &[&str] = &["x", "y", "z", "r", "g", "b", "a", "index", "radius"];

/// One named float per point.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attr {
    pub name: String,
    pub values: Vec<f32>,
}

/// A point cloud: positions with one colour each, and named per-point attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Points {
    pub pos: Vec<[f32; 3]>,
    pub color: Vec<[f32; 4]>,
    /// Each holds one value per point (kept so by [`Points::set_attr`]).
    pub attrs: Vec<Attr>,
}

/// `name` made into an attribute name: letters, digits and `_`, at most [`MAX_ATTR_NAME`]
/// characters; `None` when nothing is left.
pub fn clean_attr_name(name: &str) -> Option<String> {
    let s: String = name.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(MAX_ATTR_NAME).collect();
    (!s.is_empty()).then_some(s)
}

impl Points {
    /// Points with positions and colours and no attributes.
    pub fn new(pos: Vec<[f32; 3]>, color: Vec<[f32; 4]>) -> Points {
        Points { pos, color, attrs: Vec::new() }
    }

    /// The attribute `name`, if the points carry it (built-in names are not stored).
    pub fn attr(&self, name: &str) -> Option<&[f32]> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.values.as_slice())
    }

    /// One value per point for `name`: an attribute, or a built-in (`x`, `y`, `z`, `r`, `g`,
    /// `b`, `a`, `index`, `radius`); `None` for a name the points do not have.
    pub fn read(&self, name: &str) -> Option<Vec<f32>> {
        let n = self.pos.len();
        let col = |c: usize| (0..n).map(|i| self.color.get(i).map_or(1.0, |k| k[c])).collect();
        Some(match name {
            "x" => self.pos.iter().map(|p| p[0]).collect(),
            "y" => self.pos.iter().map(|p| p[1]).collect(),
            "z" => self.pos.iter().map(|p| p[2]).collect(),
            "r" => col(0),
            "g" => col(1),
            "b" => col(2),
            "a" => col(3),
            "index" => (0..n).map(|i| i as f32).collect(),
            "radius" => self.pos.iter().map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()).collect(),
            _ => self.attr(name)?.to_vec(),
        })
    }

    /// Sets `name` to `values` (cut or padded with 0 to one a point): a built-in position or
    /// colour channel, or an attribute, added when new. Refuses (false) a bad name, `index`,
    /// `radius`, or a new attribute past [`MAX_ATTRS`].
    pub fn write(&mut self, name: &str, mut values: Vec<f32>) -> bool {
        let n = self.pos.len();
        values.resize(n, 0.0);
        for v in &mut values {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        let channel = |k: &str| ["x", "y", "z"].iter().position(|c| *c == k);
        let colour = |k: &str| ["r", "g", "b", "a"].iter().position(|c| *c == k);
        if let Some(c) = channel(name) {
            for (p, v) in self.pos.iter_mut().zip(values) {
                p[c] = v;
            }
            return true;
        }
        if let Some(c) = colour(name) {
            self.color.resize(n, [1.0; 4]);
            for (p, v) in self.color.iter_mut().zip(values) {
                p[c] = v;
            }
            return true;
        }
        let Some(name) = clean_attr_name(name) else { return false };
        if BUILT_IN_ATTRS.contains(&name.as_str()) {
            return false;
        }
        if let Some(a) = self.attrs.iter_mut().find(|a| a.name == name) {
            a.values = values;
            return true;
        }
        if self.attrs.len() >= MAX_ATTRS {
            return false;
        }
        self.attrs.push(Attr { name, values });
        true
    }

    /// The points whose `keep` entry is true (missing entries keep), with their colours and
    /// attributes.
    pub fn keep(&self, keep: &[bool]) -> Points {
        let k = |i: usize| keep.get(i).copied().unwrap_or(true);
        let pick = |v: &[f32]| v.iter().enumerate().filter(|(i, _)| k(*i)).map(|(_, x)| *x).collect();
        Points {
            pos: self.pos.iter().enumerate().filter(|(i, _)| k(*i)).map(|(_, p)| *p).collect(),
            color: self.color.iter().enumerate().filter(|(i, _)| k(*i)).map(|(_, c)| *c).collect(),
            attrs: self.attrs.iter().map(|a| Attr { name: a.name.clone(), values: pick(&a.values) }).collect(),
        }
    }

    /// These points with new positions, keeping colours and attributes.
    pub fn moved(&self, pos: Vec<[f32; 3]>) -> Points {
        Points { pos, color: self.color.clone(), attrs: self.attrs.clone() }
    }
}

/// One 3D Gaussian.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Splat {
    pub pos: [f32; 3],
    /// Standard deviation along each local axis.
    pub scale: [f32; 3],
    /// Orientation quaternion (w, x, y, z).
    pub rot: [f32; 4],
    /// Linear RGB.
    pub color: [f32; 3],
    pub opacity: f32,
}

/// A set of Gaussian splats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Splats {
    pub items: Vec<Splat>,
}

/// One tracked point, in normalized image coordinates (0..1, origin top left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackPoint {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    /// How sure the tracker is, 0..1.
    pub score: f32,
}

/// Tracked points for one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracks {
    pub points: Vec<TrackPoint>,
}

/// Magnitudes of one analysis frame, bin 0 (DC) to Nyquist.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spectrum {
    pub sample_rate: f64,
    pub mags: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_bounded_and_sample_safely() {
        let i = Image::new(0, 100_000);
        assert_eq!((i.width, i.height), (1, MAX_TEXTURE_SIDE));
        let f = Image::filled(4, 4, [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(f.sample(f32::NAN, 2.0), [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(f.get(-5, 99), [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(f.to_rgba8().len(), 64);
    }

    #[test]
    fn values_report_their_kind() {
        assert_eq!(Value::Control(1.0).kind(), Some(DataKind::Control));
        assert_eq!(Value::Control(f64::NAN).control(), None);
        assert!(NONE.events().is_empty());
    }

    #[test]
    fn a_value_reduces_to_one_probe_number() {
        assert_eq!(Value::Control(0.5).scalar(), Some(0.5));
        assert_eq!(Value::Control(f64::NAN).scalar(), None);
        assert!((Value::Audio(vec![0.5; 8]).scalar().unwrap() - 0.5).abs() < 1.0e-9);
        assert_eq!(Value::Events(vec![Event { at: 0.0, value: 1.0 }; 3]).scalar(), Some(3.0));
        assert_eq!(Value::None.scalar(), None);
        assert!(Value::Audio(vec![f32::NAN]).is_non_finite() && Value::Control(f64::INFINITY).is_non_finite());
        assert!(!Value::Audio(vec![0.0]).is_non_finite());
    }
}
