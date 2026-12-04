//! Structure from motion for unposed photos and video frames.
//!
//! Given images of a static scene, this crate finds matching points between them and hands
//! them, as tracks, to `weavecraft-vision`'s incremental solver, which finds where each camera
//! stood, its focal length and lens, and the tracks' 3D points: the input a Gaussian-splat trainer
//! needs when the user only has photos or a phone video.
//!
//! 1. [`frames`]: the frames worth using: sharp ones, and for video one per short window,
//!    skipping near-duplicates (variance of the Laplacian; Pech-Pacheco et al., 2000).
//! 2. [`features`]: Harris corners over an image pyramid, spread by a grid, each with an
//!    intensity-centroid orientation and a rotated 256-bit binary descriptor (the ideas of BRIEF
//!    and ORB, with our own seeded sampling pattern).
//! 3. [`matching`]: brute-force Hamming matching with Lowe's ratio test and a mutual check;
//!    every pair for photos, a window of following frames for video.
//! 4. [`tracks`]: each pair's matches checked against an essential matrix (RANSAC), then joined
//!    across images into tracks.
//! 5. [`pipeline`]: [`reconstruct`] runs it all and the solve, with presets and progress.
//!
//! Every input is treated as hostile: sizes are bounded, non-finite numbers are rejected, and all
//! iterations are bounded. Randomness is seeded, so results are repeatable.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod features;
pub mod frames;
pub mod image;
pub mod matching;
pub mod pipeline;
pub mod rng;
pub mod tracks;

use std::fmt;

pub use frames::{FrameSelection, select_frames};
pub use image::GrayImage;
pub use pipeline::{MatchStrategy, Options, Preset, Progress, Reconstruction, Stage, reconstruct};

/// The most images one reconstruction accepts.
pub const MAX_IMAGES: usize = 2000;
/// The most frames [`select_frames`] accepts (a long video, before thinning).
pub const MAX_FRAMES: usize = 20_000;

/// Why a reconstruction or one of its steps failed.
#[derive(Clone, Debug, PartialEq)]
pub enum SfmError {
    /// No images were given.
    NoImages,
    /// Fewer than two images were given; a reconstruction needs at least a pair.
    NotEnoughImages,
    /// More images than the limit.
    TooManyImages {
        /// How many were given.
        count: usize,
        /// The limit.
        max: usize,
    },
    /// An image (or pixel buffer) is malformed: empty, too large, wrong length or non-finite.
    BadImage(&'static str),
    /// The image at `index` in the input list is malformed.
    InvalidImage {
        /// Position in the input list.
        index: usize,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// An option is out of its allowed range.
    InvalidOptions(&'static str),
    /// No image pair had enough geometrically consistent matches.
    NotEnoughMatches,
    /// The solver could not pose the cameras.
    Solve(String),
    /// The progress callback asked to stop.
    Cancelled,
}

impl fmt::Display for SfmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoImages => write!(f, "no images were given"),
            Self::NotEnoughImages => write!(f, "at least two images are needed"),
            Self::TooManyImages { count, max } => write!(f, "{count} images given, at most {max} are supported"),
            Self::BadImage(reason) => write!(f, "bad image: {reason}"),
            Self::InvalidImage { index, reason } => write!(f, "image {index} is invalid: {reason}"),
            Self::InvalidOptions(reason) => write!(f, "invalid options: {reason}"),
            Self::NotEnoughMatches => write!(f, "no image pair had enough consistent feature matches"),
            Self::Solve(reason) => write!(f, "the cameras could not be posed: {reason}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for SfmError {}

#[cfg(test)]
mod tests;
