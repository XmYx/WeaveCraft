//! WeaveCraft's node families (layer 3): the registry of node types, what each one's ports and
//! parameters are, and the [`Processor`] that does its work while the graph runs.
//!
//! The scheduler (`weavecraft-sched`) owns the processors and calls them on their node's clock;
//! this crate knows nothing about threads, files or the UI. A node type is named
//! `<family>.<name>` (`audio.osc`, `splat.render`); [`spec`] gives the [`NodeSpec`] that adds one
//! to a graph with its ports and default parameters.
//!
//! Every audio effect in craft-audio-dsp is a node too (`fx.<effect id>`), so the restoration,
//! dynamics, delay and reverb effects the suite shares are patchable here without a copy.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::OnceLock;

use weavecraft_core::{Clock, DataKind, Workspace};
use weavecraft_graph::{NodeSpec, Port};

mod ai;
mod ai_remote;
pub mod analysis;
mod audio;
pub mod chain;
pub mod clip4d;
pub mod clips;
mod control;
mod cross;
pub mod curve;
pub mod demos;
pub mod expr;
pub mod fft;
pub mod fiducial;
mod foley;
pub mod footage;
mod fx;
pub mod gdtf;
mod gensound;
mod geometry;
pub mod hands;
pub mod icons;
mod kv;
mod laser;
pub mod lens;
mod lens_map;
pub mod listen;
pub mod live;
pub mod lut;
pub mod mapping;
pub mod matte;
pub mod midi_io;
pub mod movie;
pub mod mvr;
pub mod multi;
mod net;
mod noise;
pub mod ocio;
mod ops_audio;
mod ops_geometry;
mod ops_shader;
mod ops_texture;
mod ops_value;
pub mod panorama;
pub mod paths;
mod patterns;
mod perform;
mod physics;
pub mod pixelmap;
pub mod proto;
mod psn;
pub mod raw;
mod rdm;
pub mod record_types;
pub mod records;
pub mod scene3d;
pub mod scene_import;
mod script;
pub mod script_lang;
pub mod sensors;
mod separation;
pub mod sequence;
mod serial;
pub mod shapes;
pub mod solve_report;
mod spectral;
pub mod spectral_models;
mod splat;
mod splat_file;
mod splatfx;
pub mod stream_in;
pub mod stream_out;
mod testsignal;
pub mod text;
mod texture;
mod track;
pub mod track_chain;
pub mod track_fix;
mod track_head;
mod track_klt;
mod track_plane;
mod track_plate;
pub mod track_roto;
pub mod track_solve;
pub mod track_witness;
mod trackaid;
pub mod trackerr;
pub mod value;
mod vis;
mod voice;
pub mod websocket;

pub use splat::{OrbitView, render_orbit};
pub use value::{Attr, Event, Image, Multi, NONE, Note, Points, Spectrum, Splat, Splats, TrackPoint, Tracks, Value, clean_attr_name};

/// What a processor knows about the tick it runs in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cx {
    pub sample_rate: f64,
    pub frame_rate: f64,
    pub bpm: f64,
    /// Seconds since the transport started, at the start of this tick.
    pub time: f64,
    /// The tick's length in seconds.
    pub dt: f64,
    /// Audio frames in this tick (audio clock only; 0 on the others).
    pub frames: usize,
}

impl Cx {
    /// A tick for tests and offline tools.
    pub fn at(time: f64, dt: f64, frames: usize) -> Cx {
        Cx { sample_rate: 48_000.0, frame_rate: 60.0, bpm: 120.0, time, dt, frames }
    }
}

/// The device channels an audio output plays on (0-based).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    /// Every channel (a mono mix on all of them).
    #[default]
    All,
    /// One channel.
    One(u16),
    /// Two neighbouring channels, the first given.
    Pair(u16),
}

impl Route {
    /// Whether it plays on channel `c` of `channels`.
    pub fn plays_on(self, c: usize, channels: usize) -> bool {
        match self {
            Route::All => true,
            Route::One(k) => usize::from(k) == c,
            Route::Pair(k) => c == usize::from(k) || (c == usize::from(k) + 1 && c < channels),
        }
    }
}

/// The work one node does on each tick of its clock.
///
/// `params` holds the node's parameters in its definition's order, already held to their
/// ranges; `inputs` holds one value per input port (unconnected ones read [`NONE`]); `outputs`
/// holds one value per output port and keeps the previous tick's values, so a processor may
/// reuse their allocations.
pub trait Processor: Send {
    fn process(&mut self, cx: &Cx, params: &[f64], inputs: &[&Value], outputs: &mut [Value]);

    /// What an output node shows or plays: the scheduler reads it after the tick. `None` for
    /// every other node.
    fn tap(&self) -> Option<&Value> {
        None
    }

    /// Which output channels an output node's [`Processor::tap`] plays on.
    fn route(&self) -> Route {
        Route::All
    }

    /// The node's text parameters (prompts, labels), in its definition's order, with defaults
    /// for absent ones and already cleaned and bounded. Called when the node is built and when a
    /// text changes; never on the audio clock's thread while it runs a block.
    fn set_texts(&mut self, texts: &[String]) {
        let _ = texts;
    }

    /// What stops this node from doing its work, in words for the user: a missing model, a
    /// failed job. `None` while it works. The scheduler collects these for the node's error mark.
    fn problem(&self) -> Option<String> {
        None
    }
}

/// How a node type is grouped in the node library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Audio,
    Effects,
    Control,
    Events,
    Midi,
    Texture,
    Geometry,
    Splat,
    Spectral,
    Track,
    Physics,
    Foley,
    Data,
    Ai,
}

impl Family {
    pub const ALL: [Family; 14] = [
        Family::Audio,
        Family::Effects,
        Family::Control,
        Family::Events,
        Family::Midi,
        Family::Texture,
        Family::Geometry,
        Family::Splat,
        Family::Spectral,
        Family::Track,
        Family::Physics,
        Family::Foley,
        Family::Data,
        Family::Ai,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Family::Audio => "Audio",
            Family::Effects => "Effects",
            Family::Control => "Control",
            Family::Events => "Events",
            Family::Midi => "MIDI",
            Family::Texture => "Texture",
            Family::Geometry => "Geometry",
            Family::Splat => "Splat",
            Family::Spectral => "Spectral",
            Family::Track => "Track",
            Family::Physics => "Physics",
            Family::Foley => "Foley",
            Family::Data => "Data",
            Family::Ai => "AI",
        }
    }
}

/// One parameter of a node type.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ParamDef {
    pub key: String,
    pub label: String,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    /// Named choices for a stepped parameter (index 0 at `min`); empty for a number.
    pub choices: Vec<&'static str>,
    /// Show the control on a logarithmic scale (frequencies, times).
    pub log: bool,
}

impl ParamDef {
    /// `value` held to the range; a missing or non-finite value is the default.
    pub fn clamp(&self, value: Option<f64>) -> f64 {
        match value {
            Some(v) if v.is_finite() => {
                let v = v.clamp(self.min, self.max);
                if self.choices.is_empty() { v } else { v.round() }
            }
            _ => self.default,
        }
    }
}

/// One text parameter of a node type (a prompt, a label).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TextDef {
    pub key: String,
    pub label: String,
    pub default: &'static str,
    /// Show a multi-line editor.
    pub multiline: bool,
}

/// How the scheduler builds a node type's processor.
#[derive(Clone, Copy)]
pub enum Maker {
    /// A processor of this crate.
    Native(fn(&Setup) -> Box<dyn Processor>),
    /// A craft-audio-dsp effect, by its registry id.
    Effect(&'static str),
}

/// What a processor is built for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    pub sample_rate: f64,
    pub frame_rate: f64,
    /// A per-node seed for noise and randomness (the node id), so runs are repeatable.
    pub seed: u64,
}

/// One node type.
#[derive(Clone)]
pub struct NodeDef {
    /// `<family>.<name>`.
    pub kind: String,
    /// The English name (the app translates it).
    pub label: String,
    pub family: Family,
    /// The workspace whose node library lists it first.
    pub workspace: Workspace,
    pub clock: Clock,
    pub inputs: Vec<(&'static str, DataKind)>,
    pub outputs: Vec<(&'static str, DataKind)>,
    pub params: Vec<ParamDef>,
    /// Text parameters, in order.
    pub texts: Vec<TextDef>,
    /// One line on what the node does.
    pub about: &'static str,
    /// The name of the suite icon that stands for the type ([`icons`]).
    pub icon: &'static str,
    pub maker: Maker,
    /// Its outputs depend only on its inputs and parameters (not on time or its own history),
    /// so with lazy evaluation on, a tick whose inputs and parameters did not change keeps the
    /// last result instead of running ([`STEADY`]).
    pub steady: bool,
}

/// The node types whose outputs depend only on their inputs and parameters.
pub const STEADY: &[&str] = &["texture.solid", "texture.gradient", "texture.shape", "texture.blend", "texture.transform", "texture.levels", "texture.xfade"];

impl std::fmt::Debug for NodeDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeDef").field("kind", &self.kind).field("clock", &self.clock).finish_non_exhaustive()
    }
}

/// Where a node type lives and how it runs, for [`NodeDef::new`].
pub(crate) struct Place {
    pub family: Family,
    pub workspace: Workspace,
    pub clock: Clock,
}

impl NodeDef {
    pub(crate) fn new(kind: &str, label: &str, place: Place, about: &'static str, make: fn(&Setup) -> Box<dyn Processor>) -> NodeDef {
        NodeDef {
            kind: kind.into(),
            label: label.into(),
            family: place.family,
            workspace: place.workspace,
            clock: place.clock,
            inputs: Vec::new(),
            outputs: Vec::new(),
            params: Vec::new(),
            texts: Vec::new(),
            about,
            icon: icons::icon_of(kind, place.family),
            maker: Maker::Native(make),
            steady: STEADY.contains(&kind),
        }
    }

    pub(crate) fn i(mut self, name: &'static str, kind: DataKind) -> Self {
        self.inputs.push((name, kind));
        self
    }

    pub(crate) fn o(mut self, name: &'static str, kind: DataKind) -> Self {
        self.outputs.push((name, kind));
        self
    }

    /// A number parameter.
    pub(crate) fn p(mut self, key: &str, label: &str, default: f64, min: f64, max: f64) -> Self {
        self.params.push(ParamDef { key: key.into(), label: label.into(), default, min, max, choices: Vec::new(), log: false });
        self
    }

    /// A number parameter shown on a logarithmic scale.
    pub(crate) fn plog(mut self, key: &str, label: &str, default: f64, min: f64, max: f64) -> Self {
        self.params.push(ParamDef { key: key.into(), label: label.into(), default, min, max, choices: Vec::new(), log: true });
        self
    }

    /// A choice parameter.
    pub(crate) fn c(mut self, key: &str, label: &str, default: usize, choices: &[&'static str]) -> Self {
        let max = choices.len().saturating_sub(1) as f64;
        self.params.push(ParamDef { key: key.into(), label: label.into(), default: default as f64, min: 0.0, max, choices: choices.to_vec(), log: false });
        self
    }

    /// A text parameter (multi-line when `multiline`).
    pub(crate) fn t(mut self, key: &str, label: &str, default: &'static str, multiline: bool) -> Self {
        self.texts.push(TextDef { key: key.into(), label: label.into(), default, multiline });
        self
    }

    /// The output size parameters every texture generator has.
    pub(crate) fn size(self) -> Self {
        self.p("width", "Width", 320.0, 8.0, 2048.0).p("height", "Height", 180.0, 8.0, 2048.0)
    }

    /// The parameter values a node with `params` runs with, in definition order.
    pub fn resolve(&self, params: &BTreeMap<String, f64>) -> Vec<f64> {
        self.params.iter().map(|d| d.clamp(params.get(&d.key).copied())).collect()
    }

    /// The texts a node with `texts` runs with, in definition order, cleaned and bounded.
    pub fn resolve_texts(&self, texts: &BTreeMap<String, String>) -> Vec<String> {
        self.texts.iter().map(|d| weavecraft_core::clean_text(texts.get(&d.key).map_or(d.default, String::as_str))).collect()
    }

    /// Builds this type's processor.
    pub fn make(&self, setup: &Setup) -> Box<dyn Processor> {
        match self.maker {
            Maker::Native(f) => f(setup),
            Maker::Effect(id) => fx::make(id, setup),
        }
    }

    /// The spec that adds a node of this type, named after the type, at `pos`.
    pub fn spec(&self, pos: [f32; 2]) -> NodeSpec {
        NodeSpec {
            kind: self.kind.clone(),
            name: self.label.clone(),
            clock: self.clock,
            inputs: self.inputs.iter().map(|(n, k)| Port::new(n, *k)).collect(),
            outputs: self.outputs.iter().map(|(n, k)| Port::new(n, *k)).collect(),
            params: self.params.iter().map(|p| (p.key.clone(), p.default)).collect(),
            pos,
        }
    }
}

/// Every node type, native ones first, then the effects.
pub fn registry() -> &'static [NodeDef] {
    static REG: OnceLock<Vec<NodeDef>> = OnceLock::new();
    REG.get_or_init(|| {
        let mut v = Vec::new();
        audio::defs(&mut v);
        ops_audio::defs(&mut v);
        multi::defs(&mut v);
        listen::defs(&mut v);
        control::defs(&mut v);
        ops_value::defs(&mut v);
        script::defs(&mut v);
        curve::defs(&mut v);
        perform::defs(&mut v);
        lut::defs(&mut v);
        ocio::defs(&mut v);
        mapping::defs(&mut v);
        scene3d::defs(&mut v);
        cross::defs(&mut v);
        texture::defs(&mut v);
        patterns::defs(&mut v);
        testsignal::defs(&mut v);
        gensound::defs(&mut v);
        text::defs(&mut v);
        ops_texture::defs(&mut v);
        ops_shader::defs(&mut v);
        panorama::defs(&mut v);
        sequence::defs(&mut v);
        movie::defs(&mut v);
        footage::defs(&mut v);
        clips::defs(&mut v);
        geometry::defs(&mut v);
        ops_geometry::defs(&mut v);
        splat::defs(&mut v);
        spectral::defs(&mut v);
        separation::defs(&mut v);
        track::defs(&mut v);
        lens::defs(&mut v);
        lens_map::defs(&mut v);
        sensors::defs(&mut v);
        trackaid::defs(&mut v);
        trackerr::defs(&mut v);
        track_fix::defs(&mut v);
        fiducial::defs(&mut v);
        matte::defs(&mut v);
        track_klt::defs(&mut v);
        track_plane::defs(&mut v);
        track_solve::defs(&mut v);
        track_roto::defs(&mut v);
        track_plate::defs(&mut v);
        track_head::defs(&mut v);
        track_chain::defs(&mut v);
        physics::defs(&mut v);
        foley::defs(&mut v);
        live::defs(&mut v);
        hands::defs(&mut v);
        midi_io::defs(&mut v);
        net::defs(&mut v);
        stream_out::defs(&mut v);
        stream_in::defs(&mut v);
        pixelmap::defs(&mut v);
        laser::defs(&mut v);
        rdm::defs(&mut v);
        psn::defs(&mut v);
        websocket::defs(&mut v);
        kv::defs(&mut v);
        serial::defs(&mut v);
        voice::defs(&mut v);
        shapes::defs(&mut v);
        paths::defs(&mut v);
        records::defs(&mut v);
        record_types::defs(&mut v);
        splatfx::defs(&mut v);
        clip4d::defs(&mut v);
        splat_file::defs(&mut v);
        ai::defs(&mut v);
        ai_remote::defs(&mut v);
        fx::defs(&mut v);
        v
    })
}

/// The node type named `kind`.
pub fn def(kind: &str) -> Option<&'static NodeDef> {
    registry().iter().find(|d| d.kind == kind)
}

/// The spec that adds a node of type `kind` at `pos`.
pub fn spec(kind: &str, pos: [f32; 2]) -> Option<NodeSpec> {
    def(kind).map(|d| d.spec(pos))
}

// --- helpers shared by the node modules ---

/// Parameter `i`, or 0 when the definition and the values disagree.
pub(crate) fn pv(p: &[f64], i: usize) -> f64 {
    p.get(i).copied().unwrap_or(0.0)
}

/// Input `i`, or [`NONE`].
pub(crate) fn input<'a>(inputs: &[&'a Value], i: usize) -> &'a Value {
    inputs.get(i).copied().unwrap_or(&NONE)
}

/// The control value on input `i`, or `fallback` when it is not connected.
pub(crate) fn ctl(inputs: &[&Value], i: usize, fallback: f64) -> f64 {
    input(inputs, i).control().unwrap_or(fallback)
}

/// Output `i` as an audio block of `frames` samples, reusing its allocation.
pub(crate) fn audio_out(out: &mut [Value], i: usize, frames: usize) -> Option<&mut [f32]> {
    let slot = out.get_mut(i)?;
    if !matches!(slot, Value::Audio(_)) {
        *slot = Value::Audio(Vec::new());
    }
    match slot {
        Value::Audio(v) => {
            v.clear();
            v.resize(frames, 0.0);
            Some(v.as_mut_slice())
        }
        _ => None,
    }
}

/// Output `i` as a multichannel block of `channels` × `frames` silent samples, reusing its
/// allocation.
pub(crate) fn multi_out(out: &mut [Value], i: usize, channels: usize, frames: usize) -> Option<&mut Multi> {
    let slot = out.get_mut(i)?;
    if !matches!(slot, Value::Multi(_)) {
        *slot = Value::Multi(Multi::default());
    }
    match slot {
        Value::Multi(m) => {
            m.reset(channels, frames);
            Some(m)
        }
        _ => None,
    }
}

/// Sets output `i`.
pub(crate) fn set(out: &mut [Value], i: usize, v: Value) {
    if let Some(slot) = out.get_mut(i) {
        *slot = v;
    }
}

/// A finite sample, or silence.
pub(crate) fn finite(s: f32) -> f32 {
    if s.is_finite() { s.clamp(-64.0, 64.0) } else { 0.0 }
}

/// A small, fast, repeatable random number generator (xorshift64*).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in 0..1.
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in -1..1.
    pub(crate) fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }
}

/// A parameter read as a count, held to `0..=max`.
pub(crate) fn count(v: f64, max: usize) -> usize {
    if v.is_finite() && v > 0.0 { (v as usize).min(max) } else { 0 }
}

/// A parameter read as a texture side.
pub(crate) fn side(v: f64) -> u32 {
    count(v, 2048).max(1) as u32
}

/// The network switch is process-wide: the tests that open sockets and the ones that turn the
/// switch off take turns.
#[cfg(test)]
pub(crate) fn net_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_unique_and_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for d in registry() {
            assert!(seen.insert(d.kind.clone()), "duplicate {}", d.kind);
            assert!(d.kind.contains('.'), "{}", d.kind);
            for p in &d.params {
                assert!(p.min <= p.default && p.default <= p.max, "{} {}", d.kind, p.key);
            }
        }
        assert!(registry().len() > 60);
    }

    #[test]
    fn every_family_has_a_node() {
        for f in Family::ALL {
            assert!(registry().iter().any(|d| d.family == f), "{f:?}");
        }
    }

    #[test]
    fn specs_carry_ports_and_defaults() {
        let s = spec("audio.osc", [1.0, 2.0]).unwrap();
        assert_eq!(s.clock, Clock::Audio);
        assert_eq!(s.outputs.len(), 1);
        assert_eq!(s.params.get("freq"), Some(&220.0));
        assert!(spec("nope.nothing", [0.0, 0.0]).is_none());
    }

    #[test]
    fn every_processor_survives_hostile_input() {
        // Every input gets a value of the wrong kind, a NaN control or a NaN block; every
        // parameter its extremes. Nothing may panic, and audio stays finite.
        let setup = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 7 };
        let wrong = [Value::None, Value::Control(f64::NAN), Value::Audio(vec![f32::NAN; 64]), Value::Events(vec![Event { at: f64::NAN, value: 1e300 }])];
        for d in registry() {
            for w in &wrong {
                for extreme in [false, true] {
                    let mut p = d.make(&setup);
                    let params: Vec<f64> = d
                        .params
                        .iter()
                        .map(|q| {
                            if q.key == "width" || q.key == "height" {
                                16.0 // small textures keep the test fast
                            } else if extreme {
                                q.max
                            } else {
                                q.min
                            }
                        })
                        .collect();
                    let ins: Vec<&Value> = d.inputs.iter().map(|_| w).collect();
                    let mut outs = vec![Value::None; d.outputs.len()];
                    let cx = Cx::at(0.0, 64.0 / 48_000.0, 64);
                    for _ in 0..3 {
                        p.process(&cx, &params, &ins, &mut outs);
                    }
                    for o in &outs {
                        if let Value::Audio(a) = o {
                            assert!(a.iter().all(|s| s.is_finite()), "{} gave a non-finite sample", d.kind);
                        }
                    }
                }
            }
        }
    }
}
