//! What a document keeps beside its graph: dashboard macros, editor bookmarks, parameter
//! snapshots with the 2D morph pad, favourite node types, the media the project uses and the
//! devices the show plays on.
//!
//! All of it is plain data with bounds ([`MAX_MACROS`] and friends); a file or an agent may ask
//! for more and gets the first part. Engine commands edit it, so every change is one undo step.

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

use crate::NodeId;

/// Macros in one document.
pub const MAX_MACROS: usize = 64;
/// Parameters one macro drives.
pub const MAX_TARGETS: usize = 256;
/// Editor bookmarks.
pub const MAX_BOOKMARKS: usize = 64;
/// Parameter snapshots.
pub const MAX_SNAPSHOTS: usize = 64;
/// Parameter values in one snapshot.
pub const MAX_SNAPSHOT_VALUES: usize = 20_000;
/// Favourite node types.
pub const MAX_FAVOURITES: usize = 256;
/// Media references.
pub const MAX_MEDIA: usize = 256;

fn unit(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

fn num(v: f64) -> f64 {
    if v.is_finite() { v.clamp(-1.0e12, 1.0e12) } else { 0.0 }
}

/// One parameter a macro drives: the macro at 0 puts `from` there, at 1 puts `to`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroTarget {
    pub node: NodeId,
    pub key: String,
    pub from: f64,
    pub to: f64,
}

/// A dashboard control: one knob from 0 to 1 that moves many parameters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Macro {
    pub name: String,
    #[serde(default)]
    pub value: f64,
    #[serde(default)]
    pub targets: Vec<MacroTarget>,
}

impl Macro {
    /// The parameter values the macro makes at `v` (0..1): a straight blend from `from` to `to`.
    pub fn values_at(&self, v: f64) -> Vec<(NodeId, String, f64)> {
        let v = unit(v);
        self.targets.iter().map(|t| (t.node, t.key.clone(), t.from + (t.to - t.from) * v)).collect()
    }
}

/// A saved place in the node editor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    /// The editor's pan when it was saved, in editor units.
    pub pan: [f32; 2],
}

/// One parameter value in a snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamValue {
    pub node: NodeId,
    pub key: String,
    pub value: f64,
}

/// A named copy of every parameter in the graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub name: String,
    #[serde(default)]
    pub values: Vec<ParamValue>,
}

/// The 2D morph pad: four snapshots at the corners (top left, top right, bottom left, bottom
/// right) and a point between them; the parameters are the bilinear blend.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Morph {
    #[serde(default)]
    pub corners: [Option<String>; 4],
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
}

impl Morph {
    fn is_empty(&self) -> bool {
        self.corners.iter().all(Option::is_none) && self.x == 0.0 && self.y == 0.0
    }
}

/// What a media reference is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// One file (a sound, a picture, a clip).
    #[default]
    File,
    /// A folder of numbered pictures played as video.
    Sequence,
}

/// A file or folder the project uses; packaging copies it next to the document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaRef {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub kind: MediaKind,
}

/// Camera sources one document keeps.
pub const MAX_CAMERA_SOURCES: usize = 8;

/// The devices a show uses, saved with the document so it opens on the same hardware. Empty
/// device ids mean the system default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceSettings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio_output: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio_input: String,
    /// Whether live audio input is opened with the output.
    #[serde(default)]
    pub use_input: bool,
    /// Input channels (0: the default of two).
    #[serde(default)]
    pub input_channels: u16,
    /// Device buffer in frames (0: the default).
    #[serde(default)]
    pub buffer: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<CameraSetting>,
}

/// The camera one live video source uses, and how it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraSetting {
    /// The live video source, 1..=[`MAX_CAMERA_SOURCES`].
    pub source: u8,
    pub camera: String,
    /// 0 for the camera's own choice.
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub fps: u32,
    /// The pixel format's name (`MJPEG`, `YUYV`, …); empty for the camera's own choice.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
}

impl DeviceSettings {
    pub fn is_empty(&self) -> bool {
        *self == DeviceSettings::default()
    }

    /// The camera setting of `source` (1-based), if any.
    pub fn camera(&self, source: u8) -> Option<&CameraSetting> {
        self.cameras.iter().find(|c| c.source == source)
    }

    /// The same settings with every value held to what the host supports.
    pub fn sanitized(mut self) -> DeviceSettings {
        let id = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).take(512).collect::<String>().trim().to_string() };
        self.audio_output = id(&self.audio_output);
        self.audio_input = id(&self.audio_input);
        self.input_channels = self.input_channels.min(64);
        self.buffer = if self.buffer == 0 { 0 } else { self.buffer.clamp(16, 8192) };
        self.cameras.truncate(MAX_CAMERA_SOURCES * 4);
        for c in &mut self.cameras {
            c.source = c.source.clamp(1, MAX_CAMERA_SOURCES as u8);
            c.camera = id(&c.camera);
            c.width = c.width.min(16_384);
            c.height = c.height.min(16_384);
            c.fps = c.fps.min(1000);
            c.format = id(&c.format).chars().take(16).collect();
        }
        // One setting per source (the last wins), none without a camera.
        let mut seen = Vec::new();
        let mut kept: Vec<CameraSetting> = Vec::new();
        for c in self.cameras.into_iter().rev() {
            if !c.camera.is_empty() && !seen.contains(&c.source) {
                seen.push(c.source);
                kept.push(c);
            }
        }
        kept.sort_by_key(|c| c.source);
        self.cameras = kept;
        self
    }
}

/// Everything a document keeps beside its graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Extras {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<Macro>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<Bookmark>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Morph::is_empty")]
    pub morph: Morph,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favourites: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<MediaRef>,
    #[serde(default, skip_serializing_if = "DeviceSettings::is_empty")]
    pub devices: DeviceSettings,
}

impl Extras {
    pub fn is_empty(&self) -> bool {
        *self == Extras::default()
    }

    pub fn snapshot(&self, name: &str) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.name == name)
    }

    /// The parameter values the morph pad makes at its current point: each parameter is the
    /// bilinear blend of the corners that have it, weights renormalised over those corners.
    pub fn morph_values(&self) -> Vec<(NodeId, String, f64)> {
        let (x, y) = (unit(self.morph.x), unit(self.morph.y));
        let weights = [(1.0 - x) * (1.0 - y), x * (1.0 - y), (1.0 - x) * y, x * y];
        let corners: Vec<Option<&Snapshot>> = self.morph.corners.iter().map(|c| c.as_deref().and_then(|n| self.snapshot(n))).collect();
        let mut keys: Vec<(NodeId, &str)> = Vec::new();
        for s in corners.iter().flatten() {
            for v in &s.values {
                keys.push((v.node, v.key.as_str()));
            }
        }
        keys.sort();
        keys.dedup();
        let mut out = Vec::new();
        for (node, key) in keys {
            let (mut sum, mut total) = (0.0, 0.0);
            for (w, c) in weights.iter().zip(&corners) {
                if let Some(v) = c.and_then(|s| s.values.iter().find(|v| v.node == node && v.key == key)) {
                    sum += w * v.value;
                    total += w;
                }
            }
            if total > 1.0e-9 {
                out.push((node, key.to_string(), sum / total));
            }
        }
        out
    }

    /// Every part held to its bounds, names cleaned, numbers finite.
    pub fn sanitized(mut self) -> Extras {
        self.macros.truncate(MAX_MACROS);
        for m in &mut self.macros {
            m.name = clean_name(&m.name);
            m.value = unit(m.value);
            m.targets.truncate(MAX_TARGETS);
            for t in &mut m.targets {
                t.key = clean_name(&t.key);
                t.from = num(t.from);
                t.to = num(t.to);
            }
            m.targets.retain(|t| !t.key.is_empty());
        }
        self.bookmarks.truncate(MAX_BOOKMARKS);
        for b in &mut self.bookmarks {
            b.name = clean_name(&b.name);
            for p in &mut b.pan {
                *p = if p.is_finite() { p.clamp(-1.0e7, 1.0e7) } else { 0.0 };
            }
        }
        self.snapshots.truncate(MAX_SNAPSHOTS);
        for s in &mut self.snapshots {
            s.name = clean_name(&s.name);
            s.values.truncate(MAX_SNAPSHOT_VALUES);
            for v in &mut s.values {
                v.key = clean_name(&v.key);
                v.value = num(v.value);
            }
            s.values.retain(|v| !v.key.is_empty());
        }
        for c in self.morph.corners.iter_mut().flatten() {
            *c = clean_name(c);
        }
        self.morph.x = unit(self.morph.x);
        self.morph.y = unit(self.morph.y);
        self.favourites.truncate(MAX_FAVOURITES);
        for f in &mut self.favourites {
            *f = clean_name(f);
        }
        self.favourites.retain(|f| !f.is_empty());
        self.media.truncate(MAX_MEDIA);
        for m in &mut self.media {
            m.name = clean_name(&m.name);
            m.path = m.path.chars().filter(|c| !c.is_control()).take(1024).collect();
        }
        self.media.retain(|m| !m.name.is_empty() && !m.path.is_empty());
        self.devices = std::mem::take(&mut self.devices).sanitized();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_device_settings_are_held_and_one_camera_per_source_is_kept() {
        let d = DeviceSettings {
            audio_output: "hw:1\u{0}\n".repeat(400),
            input_channels: u16::MAX,
            buffer: 3,
            cameras: vec![
                CameraSetting { source: 0, camera: "a".into(), width: u32::MAX, ..Default::default() },
                CameraSetting { source: 1, camera: "b".into(), ..Default::default() },
                CameraSetting { source: 200, camera: "".into(), ..Default::default() },
            ],
            ..Default::default()
        }
        .sanitized();
        assert!(d.audio_output.len() <= 512 && !d.audio_output.chars().any(char::is_control));
        assert!(d.input_channels <= 64 && d.buffer >= 16);
        assert_eq!(d.cameras.len(), 1, "source 1 twice keeps one; an empty camera is dropped");
        assert_eq!(d.camera(1).map(|c| c.camera.as_str()), Some("b"));
    }

    fn snap(name: &str, v: f64) -> Snapshot {
        Snapshot { name: name.into(), values: vec![ParamValue { node: NodeId(1), key: "freq".into(), value: v }] }
    }

    #[test]
    fn a_macro_blends_from_to() {
        let m = Macro { name: "Energy".into(), value: 0.0, targets: vec![MacroTarget { node: NodeId(1), key: "gain".into(), from: 0.0, to: 2.0 }] };
        assert_eq!(m.values_at(0.5)[0].2, 1.0);
        assert_eq!(m.values_at(7.0)[0].2, 2.0, "held to 0..1");
        assert_eq!(m.values_at(f64::NAN)[0].2, 0.0);
    }

    #[test]
    fn the_morph_pad_blends_corners_bilinearly() {
        let mut e = Extras { snapshots: vec![snap("a", 0.0), snap("b", 100.0), snap("c", 200.0), snap("d", 300.0)], ..Extras::default() };
        e.morph.corners = [Some("a".into()), Some("b".into()), Some("c".into()), Some("d".into())];
        let at = |e: &mut Extras, x: f64, y: f64| {
            e.morph.x = x;
            e.morph.y = y;
            e.morph_values()[0].2
        };
        assert_eq!(at(&mut e, 0.0, 0.0), 0.0);
        assert_eq!(at(&mut e, 1.0, 0.0), 100.0);
        assert_eq!(at(&mut e, 0.0, 1.0), 200.0);
        assert_eq!(at(&mut e, 1.0, 1.0), 300.0);
        assert!((at(&mut e, 0.5, 0.5) - 150.0).abs() < 1.0e-9);
    }

    #[test]
    fn a_missing_corner_renormalises_over_the_others() {
        let mut e = Extras { snapshots: vec![snap("a", 10.0)], ..Extras::default() };
        e.morph.corners = [Some("a".into()), None, Some("gone".into()), None];
        e.morph.x = 0.7;
        e.morph.y = 0.4;
        assert_eq!(e.morph_values()[0].2, 10.0);
    }

    #[test]
    fn hostile_extras_are_cut_to_bounds() {
        let e = Extras {
            macros: (0..500).map(|i| Macro { name: format!("m{i}\n"), value: f64::NAN, targets: vec![] }).collect(),
            favourites: vec![String::new(), "audio.osc".into()],
            morph: Morph { corners: [Some("x\u{0}".into()), None, None, None], x: 9.0, y: -3.0 },
            ..Extras::default()
        }
        .sanitized();
        assert_eq!(e.macros.len(), MAX_MACROS);
        assert_eq!(e.macros[0].name, "m0");
        assert_eq!(e.macros[0].value, 0.0);
        assert_eq!(e.favourites, vec!["audio.osc".to_string()]);
        assert_eq!((e.morph.x, e.morph.y), (1.0, 0.0));
        assert_eq!(e.morph.corners[0].as_deref(), Some("x"));
    }

    #[test]
    fn empty_extras_are_not_written() {
        let json = serde_json::to_string(&Extras::default()).unwrap_or_default();
        assert_eq!(json, "{}");
    }
}
