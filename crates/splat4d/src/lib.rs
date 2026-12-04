//! 4D gaussian splat clips for WeaveCraft.
//!
//! A [`Clip`] is a set of splats with stable ids ([`SplatId`]) whose attributes are keyed over
//! time and interpolated between keys. It maps onto the `.4dgs` container (see [`io`]): every
//! pair of consecutive keys becomes one file gaussian with a linear motion and a validity window,
//! and the splat id travels in the file's per-gaussian `object_id` label.
//!
//! The crate covers five areas:
//!
//! * playback: [`Playback`] maps timeline time onto clip time, [`Timeline`] samples several clips
//!   in sync;
//! * time-aware editing: [`EditList`] is a non-destructive list of trims, retimes and per-selection
//!   operations, [`bake`] applies it;
//! * building a clip from per-frame splat sets with correspondence tracking: [`build_clip`];
//! * simplifying a clip in independent time sections: [`simplify`], with image comparison through a
//!   caller-supplied [`Render`] and a self-contained SSIM ([`ssim`]);
//! * spatial audio stored with the clip and mixed for a listener: [`AudioTrack`], [`Timeline::mix`].
//!
//! Every input is treated as hostile: sizes are bounded by the constants in [`limits`],
//! non-finite numbers are rejected or sanitized, and failures are reported as [`Error`].
//! Everything is deterministic.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod audio;
pub mod build;
pub mod clip;
pub mod compare;
pub mod edit;
pub mod error;
pub mod gaussian;
pub mod io;
pub mod limits;
pub mod playback;
pub mod simplify;

pub use crate::audio::{AudioPosition, AudioTrack};
pub use crate::build::{BuildOptions, build_clip};
pub use crate::clip::{Clip, Key, Track};
pub use crate::compare::{Comparison, Image, Render, compare, similarity_over_time, ssim};
pub use crate::edit::{EditList, EditOp, Marker, Selection, TimeRange, Transform, bake, export_4dgs};
pub use crate::error::{Error, Result};
pub use crate::gaussian::{Gaussian, SplatId};
pub use crate::io::{Quality, SaveOptions, load_4dgs, save_4dgs};
pub use crate::playback::{ClipId, ClipLibrary, EntrySample, PlayMode, Playback, Timeline, TimelineEntry, Trim};
pub use crate::simplify::{SimplifyOptions, simplify};
