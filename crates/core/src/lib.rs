//! WeaveCraft's vocabulary, below everything else (layer 0): the clocks a node can run on, the
//! kinds of data a port carries, the five workspaces and the bounds every input is held to.
//!
//! Nothing here allocates per sample or knows about files, the UI or the scheduler; the graph,
//! the format, the engine and the apps all speak these types.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub mod lens;
pub mod lens_auto;
pub mod network;

/// The clock a node runs on. The scheduler (engine core, roadmap phase 2) runs each clock on its
/// own thread; values crossing between clocks are buffered and, where it makes sense,
/// interpolated (docs/SPEC.md §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    /// Audio blocks at the document's sample rate.
    Audio,
    /// Control signals, about 1 kHz (LFOs, envelopes, MIDI and OSC handling).
    Control,
    /// Simulation steps at a fixed 120 Hz.
    Physics,
    /// Once per displayed frame.
    Render,
    /// Model jobs on their own clock: results arrive as timestamped frames.
    Ai,
    /// No clock of its own: evaluated when an input changes (parameters, file loaders).
    Event,
}

impl Clock {
    pub const ALL: [Clock; 6] = [Clock::Audio, Clock::Control, Clock::Physics, Clock::Render, Clock::Ai, Clock::Event];

    /// The clock's nominal rate in Hz for a document running at `sample_rate` and `frame_rate`;
    /// `None` for clocks without a fixed rate (AI and event).
    pub fn nominal_hz(self, sample_rate: u32, frame_rate: f64) -> Option<f64> {
        match self {
            Clock::Audio => Some(f64::from(sample_rate)),
            Clock::Control => Some(CONTROL_HZ),
            Clock::Physics => Some(PHYSICS_HZ),
            Clock::Render => Some(frame_rate),
            Clock::Ai | Clock::Event => None,
        }
    }

    /// The short name shown on wires and in the inspector.
    pub fn label(self) -> &'static str {
        match self {
            Clock::Audio => "Audio",
            Clock::Control => "Control",
            Clock::Physics => "Physics",
            Clock::Render => "Render",
            Clock::Ai => "AI",
            Clock::Event => "Event",
        }
    }
}

/// The control clock's rate.
pub const CONTROL_HZ: f64 = 1000.0;
/// The physics clock's rate.
pub const PHYSICS_HZ: f64 = 120.0;

/// What a port carries. Ports connect only when the kinds match or one side is [`DataKind::Any`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataKind {
    /// Audio sample blocks, one or more channels.
    Audio,
    /// A scalar or vector control signal.
    Control,
    /// MIDI events.
    Midi,
    /// GPU textures and video frames.
    Texture,
    /// Points, meshes and attributes.
    Geometry,
    /// Gaussian splats.
    Splat,
    /// Discrete timestamped events (triggers, OSC, physics contacts).
    Events,
    /// Tracks, mattes and solved cameras.
    Track,
    /// Spectral frames (note objects and spectrogram layers).
    Spectrum,
    /// Strings and tables.
    Data,
    /// Accepts any kind (viewers, recorders).
    Any,
}

impl DataKind {
    pub const ALL: [DataKind; 11] = [
        DataKind::Audio,
        DataKind::Control,
        DataKind::Midi,
        DataKind::Texture,
        DataKind::Geometry,
        DataKind::Splat,
        DataKind::Events,
        DataKind::Track,
        DataKind::Spectrum,
        DataKind::Data,
        DataKind::Any,
    ];

    /// May an output of kind `self` feed an input of kind `to`?
    pub fn feeds(self, to: DataKind) -> bool {
        self == to || self == DataKind::Any || to == DataKind::Any
    }
}

/// The five workspaces. Each is a layout, a set of tools and node families over the same
/// document, graph, timeline and undo history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    /// The engine's home: patch, perform and map outputs.
    #[default]
    Live,
    /// Spectrogram layers, note objects, separation and repair.
    Spectral,
    /// Planar and point tracking, segmentation and camera solving.
    Track,
    /// Procedural and physically modelled sound.
    Foley,
    /// Gaussian splat training, editing and rendering.
    Splat,
}

impl Workspace {
    pub const ALL: [Workspace; 5] = [Workspace::Live, Workspace::Spectral, Workspace::Track, Workspace::Foley, Workspace::Splat];

    /// The stable id used in files, settings and command arguments.
    pub fn id(self) -> &'static str {
        match self {
            Workspace::Live => "live",
            Workspace::Spectral => "spectral",
            Workspace::Track => "track",
            Workspace::Foley => "foley",
            Workspace::Splat => "splat",
        }
    }

    /// The English label (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Workspace::Live => "Live",
            Workspace::Spectral => "Spectral",
            Workspace::Track => "Track",
            Workspace::Foley => "Foley",
            Workspace::Splat => "Splat",
        }
    }

    /// The workspace an id names.
    pub fn from_id(id: &str) -> Option<Workspace> {
        Workspace::ALL.into_iter().find(|w| w.id() == id)
    }
}

/// Bounds every document is held to: a file, a command or an agent may ask for more, and gets an
/// error instead of an allocation.
pub mod limits {
    /// Nodes in one document, counting the nodes inside subgraphs.
    pub const MAX_NODES: usize = 100_000;
    /// Wires in one document, counting the wires inside subgraphs.
    pub const MAX_EDGES: usize = 400_000;
    /// Subgraphs nested inside one another: a document whose subgraphs go deeper is refused, so
    /// a hostile file cannot make the editor or the scheduler recurse without end.
    pub const MAX_SUBGRAPH_DEPTH: usize = 16;
    /// Ports on one side of one node.
    pub const MAX_PORTS: usize = 256;
    /// Parameters on one node.
    pub const MAX_PARAMS: usize = 1024;
    /// Characters in a name, a node type id or a parameter key.
    pub const MAX_NAME: usize = 256;
    /// Text parameters on one node (prompts, labels).
    pub const MAX_TEXTS: usize = 64;
    /// Characters in one text parameter.
    pub const MAX_TEXT: usize = 16_384;
    /// Bytes of one document file.
    pub const MAX_FILE_BYTES: usize = 256 << 20;
    /// Undo steps kept.
    pub const MAX_UNDO: usize = 1000;
    /// Lowest and highest sample rate.
    pub const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;
    /// Lowest and highest frame rate.
    pub const FRAME_RATES: std::ops::RangeInclusive<f64> = 1.0..=480.0;
}

/// A text parameter cut to [`limits::MAX_TEXT`] characters, keeping line breaks and tabs but no
/// other control characters.
pub fn clean_text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').take(limits::MAX_TEXT).collect()
}

/// A name cut to [`limits::MAX_NAME`] characters, with control characters removed.
pub fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(limits::MAX_NAME).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_ids_round_trip() {
        for w in Workspace::ALL {
            assert_eq!(Workspace::from_id(w.id()), Some(w));
        }
        assert_eq!(Workspace::from_id("nope"), None);
    }

    #[test]
    fn kinds_feed_themselves_and_any() {
        for k in DataKind::ALL {
            assert!(k.feeds(k));
            assert!(k.feeds(DataKind::Any) && DataKind::Any.feeds(k));
        }
        assert!(!DataKind::Audio.feeds(DataKind::Texture));
    }

    #[test]
    fn clocks_have_their_rates() {
        assert_eq!(Clock::Audio.nominal_hz(48_000, 60.0), Some(48_000.0));
        assert_eq!(Clock::Control.nominal_hz(48_000, 60.0), Some(1000.0));
        assert_eq!(Clock::Physics.nominal_hz(48_000, 60.0), Some(120.0));
        assert_eq!(Clock::Render.nominal_hz(48_000, 60.0), Some(60.0));
        assert_eq!(Clock::Ai.nominal_hz(48_000, 60.0), None);
    }

    #[test]
    fn names_are_cleaned_and_capped() {
        assert_eq!(clean_name("a\u{0}b\nc"), "abc");
        assert_eq!(clean_name(&"x".repeat(10_000)).chars().count(), limits::MAX_NAME);
    }
}
