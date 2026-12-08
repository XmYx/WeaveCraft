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
/// Parameter links.
pub const MAX_LINKS: usize = 1024;
/// The longest expression a link holds.
pub const MAX_LINK_EXPR: usize = 2048;
/// Controls on the Perform panel.
pub const MAX_PERFORM: usize = 64;
/// Named parameter channels.
pub const MAX_CHANNELS: usize = 256;
/// Channel presets.
pub const MAX_CHANNEL_PRESETS: usize = 64;
/// The longest glide between channel values, in seconds.
pub const MAX_GLIDE: f64 = 600.0;
/// Two-way parameter binds.
pub const MAX_BINDS: usize = 512;
/// Octave bands an audio-band link can follow.
pub const BANDS: usize = 8;
/// The centre of each octave band, in hertz.
pub const BAND_HZ: [f64; BANDS] = [63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];

/// A named value the whole document shares: parameters link to it by name, OSC sets it by name,
/// and a new value glides from the old one over `glide` seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    /// The value it is gliding to (or holds).
    pub value: f64,
    /// The value it glides from.
    #[serde(default)]
    pub from: f64,
    /// Seconds the glide takes; 0 jumps.
    #[serde(default)]
    pub glide: f64,
    /// A MIDI controller that moves the channel while the graph runs: (MIDI channel 1..=16, or
    /// 0 for any; controller number). The channel then reads the controller's last value (0..1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi: Option<[u8; 2]>,
}

impl Channel {
    /// The value `since` seconds after the glide began.
    pub fn at(&self, since: f64) -> f64 {
        if self.glide.is_nan() || self.glide <= 0.0 || !since.is_finite() || since >= self.glide {
            return self.value;
        }
        let t = (since / self.glide).clamp(0.0, 1.0);
        self.from + (self.value - self.from) * t
    }
}

/// One channel's value in a preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelValue {
    pub name: String,
    pub value: f64,
}

/// The values of every channel, saved under a name to recall with a timed transition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelPreset {
    pub name: String,
    pub values: Vec<ChannelValue>,
}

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

/// The shape of a periodic link source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wave {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
}

impl Wave {
    /// The wave at `phase` (any number; one cycle per unit), from -1 to 1.
    pub fn at(self, phase: f64) -> f64 {
        let t = if phase.is_finite() { phase.rem_euclid(1.0) } else { 0.0 };
        match self {
            Wave::Sine => (t * std::f64::consts::TAU).sin(),
            Wave::Triangle => 1.0 - 4.0 * (t - 0.5).abs(),
            Wave::Saw => 2.0 * t - 1.0,
            Wave::Square => {
                if t < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
        }
    }
}

/// What drives a linked parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum LinkSource {
    /// A wave at `rate` cycles per second (-1..1).
    Lfo {
        #[serde(default)]
        wave: Wave,
        rate: f64,
    },
    /// A wave locked to the tempo, `cycles` per beat (-1..1).
    Beat {
        #[serde(default)]
        wave: Wave,
        cycles: f64,
    },
    /// An envelope struck every `beats` beats that falls away over `decay` seconds (0..1).
    Envelope { beats: f64, decay: f64 },
    /// How loud the document plays: its audio output's level (0..1).
    Level,
    /// Another node's control output (an export from that node).
    Node { node: NodeId, port: u16 },
    /// An expression over `t`, `beat`, `bpm`, `level` and the parameter's own value `base`.
    Expr { expr: String },
    /// A named channel of the document ([`Channel`]).
    Channel { channel: String },
    /// A controller (knob, fader) on the MIDI input: `number` 0..=127 on MIDI `channel` 1..=16,
    /// or on any channel when `channel` is 0 (0..1, the controller's last value).
    MidiController {
        #[serde(default)]
        channel: u8,
        number: u8,
    },
    /// How loud one octave band of the document's sound is (0..1): band 0 is around 63 Hz, band
    /// 7 around 8 kHz ([`BAND_HZ`]).
    Band { band: u8 },
}

/// A parameter that follows a source while the graph runs. The parameter's own value is the
/// base: an added link moves it by `depth` times the source, a replacing one sets it to the
/// source. Either way it stays in the parameter's range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub node: NodeId,
    pub key: String,
    #[serde(flatten)]
    pub source: LinkSource,
    #[serde(default = "one")]
    pub depth: f64,
    #[serde(default)]
    pub replace: bool,
}

fn one() -> f64 {
    1.0
}

impl Link {
    /// The link with its numbers finite and bounded and its texts cleaned.
    pub fn sanitized(mut self) -> Link {
        self.key = clean_name(&self.key);
        self.depth = num(self.depth);
        let pos = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { lo };
        match &mut self.source {
            LinkSource::Lfo { rate, .. } => *rate = pos(*rate, 0.0, 1000.0),
            LinkSource::Beat { cycles, .. } => *cycles = pos(*cycles, 0.0, 64.0),
            LinkSource::Envelope { beats, decay } => {
                *beats = pos(*beats, 1.0 / 64.0, 1024.0);
                *decay = pos(*decay, 0.001, 60.0);
            }
            LinkSource::Expr { expr } => *expr = expr.chars().filter(|c| !c.is_control()).take(MAX_LINK_EXPR).collect(),
            LinkSource::Channel { channel } => *channel = clean_name(channel),
            LinkSource::MidiController { channel, number } => {
                *channel = (*channel).min(16);
                *number = (*number).min(127);
            }
            LinkSource::Band { band } => *band = (*band).min(BANDS as u8 - 1),
            LinkSource::Level | LinkSource::Node { .. } => {}
        }
        self
    }
}

/// Two parameters that move together: setting either one sets the other, `to = from × scale +
/// offset` (and back). Binds reach one step: a parameter bound to two others moves both, but
/// not what those are bound to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bind {
    pub node: NodeId,
    pub key: String,
    pub to_node: NodeId,
    pub to_key: String,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub offset: f64,
}

impl Bind {
    /// The bind with its texts cleaned and its numbers finite; a scale too close to 0 to run
    /// backwards becomes 1.
    pub fn sanitized(mut self) -> Bind {
        self.key = clean_name(&self.key);
        self.to_key = clean_name(&self.to_key);
        self.scale = num(self.scale);
        if self.scale.abs() < 1.0e-9 {
            self.scale = 1.0;
        }
        self.offset = num(self.offset);
        self
    }

    /// Whether it ties the same two parameters as `other`, either way round.
    pub fn same_pair(&self, other: &Bind) -> bool {
        (self.node == other.node && self.key == other.key && self.to_node == other.to_node && self.to_key == other.to_key)
            || (self.node == other.to_node && self.key == other.to_key && self.to_node == other.node && self.to_key == other.key)
    }

    fn ok(&self) -> bool {
        !self.key.is_empty() && !self.to_key.is_empty() && !(self.node == self.to_node && self.key == self.to_key)
    }
}

/// What one Perform panel control moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum PerformSource {
    /// One parameter of one node.
    Param { node: NodeId, key: String },
    /// A dashboard macro (one knob that moves many parameters).
    Macro { name: String },
}

/// A large control on the Perform panel, over the running graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerformControl {
    #[serde(flatten)]
    pub source: PerformSource,
    /// The name shown on the control; empty shows the parameter's or macro's own name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// How the control is drawn and played; a fader unless set.
    #[serde(default, skip_serializing_if = "PerformStyle::is_fader")]
    pub style: PerformStyle,
    /// What a [`PerformStyle::Pad`] moves up and down (its `source` moves left and right).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<PerformSource>,
}

/// How a Perform control is drawn and played.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformStyle {
    /// A horizontal fader.
    #[default]
    Fader,
    /// A rotary knob.
    Knob,
    /// A momentary button: held down it is at the top of the range, let go at the bottom.
    Button,
    /// A latching button: each press flips it between the bottom and the top of the range.
    Toggle,
    /// A square pad that moves two targets, `source` left and right and `y` up and down.
    Pad,
}

impl PerformStyle {
    /// Every style, in menu order.
    pub const ALL: [PerformStyle; 5] = [PerformStyle::Fader, PerformStyle::Knob, PerformStyle::Button, PerformStyle::Toggle, PerformStyle::Pad];

    /// Whether this is the default style.
    pub fn is_fader(&self) -> bool {
        *self == PerformStyle::Fader
    }
}

impl PerformControl {
    /// The control with its names cleaned.
    pub fn sanitized(mut self) -> PerformControl {
        self.label = clean_name(&self.label);
        match &mut self.source {
            PerformSource::Param { key, .. } => *key = clean_name(key),
            PerformSource::Macro { name } => *name = clean_name(name),
        }
        self.y = self.y.take().and_then(|y| {
            let y = match y {
                PerformSource::Param { node, key } => PerformSource::Param { node, key: clean_name(&key) },
                PerformSource::Macro { name } => PerformSource::Macro { name: clean_name(&name) },
            };
            let named = match &y {
                PerformSource::Param { key, .. } => !key.is_empty(),
                PerformSource::Macro { name } => !name.is_empty(),
            };
            named.then_some(y)
        });
        self
    }

    fn is_named(&self) -> bool {
        match &self.source {
            PerformSource::Param { key, .. } => !key.is_empty(),
            PerformSource::Macro { name } => !name.is_empty(),
        }
    }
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
    /// Output channels the audio clock plays on (0: the default of two). Audio Out nodes route
    /// to one channel, a pair or all of them.
    #[serde(default)]
    pub output_channels: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<CameraSetting>,
    /// The MIDI input port's name (empty: none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub midi_input: String,
    /// The MIDI output port's name (empty: none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub midi_output: String,
    /// How the performer's hands are read from a camera.
    #[serde(default, skip_serializing_if = "HandsSetting::is_default")]
    pub hands: HandsSetting,
}

/// Who steers with their hands, and how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandsProfile {
    /// Both hands: one edits, the other is the clutch and joins in two-hand gestures.
    #[default]
    TwoHands,
    /// One hand: two-hand gestures have one-hand stand-ins, and the clutch is a key or a pedal.
    OneHand,
    /// For hands that cannot pinch: holding the cursor still clicks.
    Dwell,
}

/// The hand-tracking setup a show uses: which live video source the hands are read from, and
/// how the picture maps to the screen.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HandsSetting {
    /// The live video source, 1..=[`MAX_CAMERA_SOURCES`]; 0 for none.
    pub source: u8,
    /// Left and right as in a mirror, so moving right moves right.
    pub mirror: bool,
    /// The editing hand is the left one.
    pub left_handed: bool,
    /// The camera inset with the skeleton is shown.
    pub skeleton: bool,
    pub profile: HandsProfile,
    /// The work box in the camera picture, as fractions of its size: left, top, right, bottom.
    /// Only hands inside it count.
    pub work_box: [f32; 4],
    /// The palm's size, as a fraction of the picture's height, at the near and far ends of the
    /// reach (set when the work box is calibrated).
    pub near: f32,
    pub far: f32,
    /// The MIDI controller that is the clutch while it is held down: channel (1..=16) and
    /// number.
    pub pedal: Option<[u8; 2]>,
    /// No trails, and no glide after a pan.
    pub reduce_motion: bool,
}

impl Default for HandsSetting {
    fn default() -> Self {
        // a low box, between waist and chest for a performer framed from the hips up
        HandsSetting {
            source: 0,
            mirror: true,
            left_handed: false,
            skeleton: true,
            profile: HandsProfile::TwoHands,
            work_box: [0.1, 0.4, 0.9, 0.98],
            near: 0.22,
            far: 0.08,
            pedal: None,
            reduce_motion: false,
        }
    }
}

impl HandsSetting {
    pub fn is_default(&self) -> bool {
        *self == HandsSetting::default()
    }

    /// The same setting with every value held to what the tracker supports.
    pub fn sanitized(mut self) -> HandsSetting {
        let d = HandsSetting::default();
        self.source = self.source.min(MAX_CAMERA_SOURCES as u8);
        let b = self.work_box;
        let sound = b.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) && b[2] - b[0] >= 0.1 && b[3] - b[1] >= 0.1;
        if !sound {
            self.work_box = d.work_box;
        }
        let sizes = self.near.is_finite() && self.far.is_finite() && self.far >= 0.01 && self.near <= 2.0 && self.near > self.far;
        if !sizes {
            (self.near, self.far) = (d.near, d.far);
        }
        self.pedal = self.pedal.map(|[channel, number]| [channel.clamp(1, 16), number.min(127)]);
        self
    }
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
        self.midi_input = id(&self.midi_input);
        self.midi_output = id(&self.midi_output);
        self.hands = self.hands.sanitized();
        self.input_channels = self.input_channels.min(64);
        self.output_channels = self.output_channels.min(64);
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// The Perform panel's controls, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perform: Vec<PerformControl>,
    /// The document opens as a control app: only its Perform controls and its output.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app_mode: bool,
    /// Named parameter channels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<Channel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_presets: Vec<ChannelPreset>,
    /// Titled, coloured frames in the node editor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<crate::Group>,
    /// Two-way parameter binds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binds: Vec<Bind>,
    /// Parameters gliding to their values after a recall with a fade time (show state, not saved).
    #[serde(default, skip_serializing)]
    pub fades: Vec<crate::Fade>,
    /// The cue list, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<crate::Cue>,
    /// The cue that went last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_at: Option<usize>,
    /// Watchpoints on outputs, saved with the document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watchpoints: Vec<crate::cues::Watchpoint>,
    /// Compute only what is seen: nodes that feed no output, viewer or link are left idle, and
    /// steady nodes whose inputs and parameters did not change keep their last result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lazy: bool,
    /// The panels of modules (subgraph nodes): the inner parameters each one shows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<crate::ModulePanel>,
    /// The outputs the control app shows beside its main picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_outputs: Vec<crate::AppOutput>,
    /// The Track workspace's footage bin and chain.
    #[serde(default, skip_serializing_if = "crate::Footage::is_empty")]
    pub footage: crate::Footage,
    /// The show's output windows and their projection mapping.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<crate::Output>,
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
        self.footage = std::mem::take(&mut self.footage).sanitized();
        self.outputs = crate::outputs::sanitized(std::mem::take(&mut self.outputs));
        // One link per parameter: the last one wins.
        self.links.truncate(MAX_LINKS * 4);
        let mut kept: Vec<Link> = Vec::new();
        for l in std::mem::take(&mut self.links).into_iter().rev().map(Link::sanitized) {
            if !l.key.is_empty() && !kept.iter().any(|k| k.node == l.node && k.key == l.key) && kept.len() < MAX_LINKS {
                kept.push(l);
            }
        }
        kept.reverse();
        self.links = kept;
        // One control per parameter or macro: the first one stays.
        let mut controls: Vec<PerformControl> = Vec::new();
        for c in std::mem::take(&mut self.perform).into_iter().take(MAX_PERFORM * 4).map(PerformControl::sanitized) {
            if c.is_named() && !controls.iter().any(|k| k.source == c.source) && controls.len() < MAX_PERFORM {
                controls.push(c);
            }
        }
        self.perform = controls;
        // One channel per name: the first one stays.
        let glide = |g: f64| if g.is_finite() { g.clamp(0.0, MAX_GLIDE) } else { 0.0 };
        let mut channels: Vec<Channel> = Vec::new();
        for c in std::mem::take(&mut self.channels).into_iter().take(MAX_CHANNELS * 4) {
            let midi = c.midi.map(|[ch, n]| [ch.min(16), n.min(127)]);
            let c = Channel { name: clean_name(&c.name), value: num(c.value), from: num(c.from), glide: glide(c.glide), midi };
            if !c.name.is_empty() && !channels.iter().any(|k| k.name == c.name) && channels.len() < MAX_CHANNELS {
                channels.push(c);
            }
        }
        self.channels = channels;
        self.channel_presets.truncate(MAX_CHANNEL_PRESETS);
        for p in &mut self.channel_presets {
            p.name = clean_name(&p.name);
            p.values.truncate(MAX_CHANNELS);
            for v in &mut p.values {
                v.name = clean_name(&v.name);
                v.value = num(v.value);
            }
            p.values.retain(|v| !v.name.is_empty());
        }
        self.channel_presets.retain(|p| !p.name.is_empty());
        self.groups = crate::layout::sanitized_groups(std::mem::take(&mut self.groups));
        // One bind per pair of parameters: the last one wins.
        let mut binds: Vec<Bind> = Vec::new();
        for b in std::mem::take(&mut self.binds).into_iter().rev().take(MAX_BINDS * 4).map(Bind::sanitized) {
            if b.ok() && !binds.iter().any(|k| k.same_pair(&b)) && binds.len() < MAX_BINDS {
                binds.push(b);
            }
        }
        binds.reverse();
        self.binds = binds;
        self.fades = crate::cues::sanitized_fades(std::mem::take(&mut self.fades));
        self.cues = crate::cues::sanitized_cues(std::mem::take(&mut self.cues));
        self.cue_at = self.cue_at.filter(|&i| i < self.cues.len());
        self.watchpoints = crate::cues::sanitized_watchpoints(std::mem::take(&mut self.watchpoints));
        self.panels = crate::component::sanitized_panels(std::mem::take(&mut self.panels));
        self.app_outputs = crate::cues::sanitized_app_outputs(std::mem::take(&mut self.app_outputs));
        self
    }

    /// The parameters bound to `(node, key)` and the values they take when it is set to `v`.
    pub fn bound(&self, node: NodeId, key: &str, v: f64) -> Vec<(NodeId, String, f64)> {
        let mut out = Vec::new();
        for b in &self.binds {
            if b.node == node && b.key == key {
                out.push((b.to_node, b.to_key.clone(), num(v * b.scale + b.offset)));
            } else if b.to_node == node && b.to_key == key {
                out.push((b.node, b.key.clone(), num((v - b.offset) / b.scale)));
            }
        }
        out
    }

    pub fn channel(&self, name: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.name == name)
    }

    /// The link on a node's parameter, if any.
    pub fn link(&self, node: NodeId, key: &str) -> Option<&Link> {
        self.links.iter().find(|l| l.node == node && l.key == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_glide_and_hostile_ones_are_held() {
        let c = Channel { name: "Energy".into(), value: 1.0, from: 0.0, glide: 2.0, midi: None };
        assert!((c.at(1.0) - 0.5).abs() < 1e-12);
        assert_eq!(c.at(5.0), 1.0);
        assert_eq!(c.at(f64::NAN), 1.0);
        let x = Extras {
            channels: vec![
                Channel { name: "a\u{1}".into(), value: f64::NAN, from: 1e300, glide: -4.0, midi: Some([200, 200]) },
                Channel { name: "a".into(), value: 2.0, from: 0.0, glide: 0.0, midi: None },
                Channel { name: "".into(), value: 1.0, from: 0.0, glide: 1e9, midi: None },
            ],
            ..Extras::default()
        }
        .sanitized();
        assert_eq!(x.channels.len(), 1, "one per name, none unnamed");
        let a = x.channel("a").unwrap();
        assert!(a.value == 0.0 && a.from <= 1.0e12 && a.glide == 0.0);
        assert!(a.midi.is_some_and(|[c, n]| c <= 16 && n <= 127));
    }

    #[test]
    fn binds_move_both_ways_once_per_pair_and_never_to_themselves() {
        let b = |n: u64, k: &str, tn: u64, tk: &str, scale: f64| Bind {
            node: NodeId(n),
            key: k.into(),
            to_node: NodeId(tn),
            to_key: tk.into(),
            scale,
            offset: 1.0,
        };
        let x = Extras { binds: vec![b(1, "a", 2, "b", 2.0), b(2, "b", 1, "a", 3.0), b(1, "a", 1, "a", 1.0), b(3, "c", 1, "a", 0.0)], ..Extras::default() }
            .sanitized();
        assert_eq!(x.binds.len(), 2, "one bind per pair, none to itself");
        let there = x.bound(NodeId(2), "b", 7.0);
        assert!(there.iter().any(|(n, k, _)| *n == NodeId(1) && k == "a"));
        // the pair's bind kept is the later one, (2, b) to (1, a) with scale 3 and offset 1
        let (_, _, v) = there.iter().find(|(n, _, _)| *n == NodeId(1)).cloned().unwrap();
        let back = x.bound(NodeId(1), "a", v);
        let (_, _, w) = back.iter().find(|(n, _, _)| *n == NodeId(2)).cloned().unwrap();
        assert!((w - 7.0).abs() < 1e-9 && (v - 7.0).abs() > 1.0, "the two directions undo each other");
        assert!(back.iter().all(|(_, _, v)| v.is_finite()), "a zero scale is not divided by");
    }

    #[test]
    fn hostile_hands_settings_fall_back_and_a_default_setting_is_not_written() {
        let odd =
            HandsSetting { source: 200, work_box: [0.9, f32::NAN, 0.1, 2.0], near: -1.0, far: f32::INFINITY, pedal: Some([0, 250]), ..Default::default() }
                .sanitized();
        let d = HandsSetting::default();
        assert!(usize::from(odd.source) <= MAX_CAMERA_SOURCES);
        assert_eq!((odd.work_box, odd.near, odd.far), (d.work_box, d.near, d.far), "a box that is not a box and sizes that are not sizes are the defaults");
        assert_eq!(odd.pedal, Some([1, 127]));
        let kept = HandsSetting { work_box: [0.2, 0.5, 0.8, 0.9], near: 0.3, far: 0.1, left_handed: true, ..Default::default() };
        assert_eq!(kept.sanitized(), kept, "sound values pass unchanged");
        let json = serde_json::to_string(&DeviceSettings::default()).unwrap();
        assert!(!json.contains("hands"), "{json}");
        let with = DeviceSettings { hands: kept, ..Default::default() };
        let back: DeviceSettings = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back, with);
        let old: DeviceSettings = serde_json::from_str("{\"hands\":{\"source\":2}}").unwrap();
        assert!(old.hands.mirror && old.hands.source == 2, "fields a file leaves out take their defaults");
    }

    #[test]
    fn hostile_device_settings_are_held_and_one_camera_per_source_is_kept() {
        let d = DeviceSettings {
            audio_output: "hw:1\u{0}\n".repeat(400),
            midi_input: "keys\u{7}".repeat(300),
            input_channels: u16::MAX,
            output_channels: u16::MAX,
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
        assert!(d.midi_input.len() <= 512 && !d.midi_input.chars().any(char::is_control));
        assert!(d.output_channels <= 64);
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
    fn links_are_bounded_and_one_per_parameter() {
        let l = |rate: f64| Link { node: NodeId(1), key: "freq\n".into(), source: LinkSource::Lfo { wave: Wave::Sine, rate }, depth: f64::NAN, replace: false };
        let e = Extras { links: vec![l(1.0), l(f64::INFINITY)], ..Extras::default() }.sanitized();
        assert_eq!(e.links.len(), 1, "the second link on the same parameter replaces the first");
        assert_eq!(e.links[0].key, "freq");
        assert_eq!(e.links[0].depth, 0.0);
        assert_eq!(e.links[0].source, LinkSource::Lfo { wave: Wave::Sine, rate: 0.0 });
        let json = r#"{"links":[{"node":3,"key":"gain","source":"beat","cycles":2}]}"#;
        let e: Extras = serde_json::from_str(json).unwrap();
        assert_eq!(e.links[0].source, LinkSource::Beat { wave: Wave::Sine, cycles: 2.0 });
        assert_eq!(e.links[0].depth, 1.0);
        let too_many = Extras { links: (0..5000).map(|i| Link { node: NodeId(i), ..l(1.0) }).collect(), ..Extras::default() }.sanitized();
        assert_eq!(too_many.links.len(), MAX_LINKS);
        // A MIDI controller link from a file: an unnamed channel is any channel; numbers are held.
        let json = r#"{"links":[{"node":3,"key":"gain","source":"midi_controller","number":200},{"node":4,"key":"gain","source":"midi_controller","channel":99,"number":7}]}"#;
        let e = serde_json::from_str::<Extras>(json).unwrap().sanitized();
        assert_eq!(e.links[0].source, LinkSource::MidiController { channel: 0, number: 127 });
        assert_eq!(e.links[1].source, LinkSource::MidiController { channel: 16, number: 7 });
    }

    #[test]
    fn perform_controls_are_bounded_named_and_unique() {
        let p = |key: &str| PerformControl {
            source: PerformSource::Param { node: NodeId(1), key: key.into() },
            label: "Big\n".into(),
            style: PerformStyle::Fader,
            y: None,
        };
        let mut perform = vec![
            p("freq\u{0}"),
            p("freq"),
            p(""),
            PerformControl { source: PerformSource::Macro { name: "Energy".into() }, label: String::new(), style: PerformStyle::Knob, y: None },
        ];
        perform.extend((0..500).map(|i| p(&format!("k{i}"))));
        let e = Extras { perform, ..Extras::default() }.sanitized();
        assert_eq!(e.perform.len(), MAX_PERFORM);
        assert_eq!(e.perform[0].label, "Big");
        assert!(matches!(&e.perform[1].source, PerformSource::Macro { name } if name == "Energy"), "the duplicate and the unnamed one are dropped");
        let json = r#"{"perform":[{"source":"param","node":3,"key":"gain"}],"app_mode":true}"#;
        let e: Extras = serde_json::from_str(json).unwrap();
        assert!(e.app_mode);
        assert_eq!(e.perform[0].source, PerformSource::Param { node: NodeId(3), key: "gain".into() });
    }

    #[test]
    fn waves_stay_in_range() {
        for w in [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square] {
            for k in -40..40 {
                let v = w.at(f64::from(k) * 0.137);
                assert!((-1.0..=1.0).contains(&v), "{w:?}");
            }
            assert_eq!(w.at(f64::NAN), w.at(0.0));
        }
    }

    #[test]
    fn empty_extras_are_not_written() {
        let json = serde_json::to_string(&Extras::default()).unwrap_or_default();
        assert_eq!(json, "{}");
    }
}
