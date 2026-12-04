//! Choosing the frames worth reconstructing.
//!
//! Blurry frames give poor features and poses, and a video holds many near-identical frames that
//! add matching time but no new viewpoints. Sharpness is measured by the variance of the
//! Laplacian (Pech-Pacheco et al., 2000), computed on a copy shrunk to at most 1024 pixels so the
//! score is comparable across resolutions. For video the sharpest frame of each window of
//! consecutive frames is kept, and a frame whose small thumbnail barely differs from the last kept
//! frame is dropped as a near-duplicate (the camera hardly moved). For photos, images much less
//! sharp than the median are dropped.

use crate::image::GrayImage;
use crate::pipeline::Options;
use crate::{MAX_FRAMES, SfmError};

/// Longer side of the image used for the sharpness score.
const SHARPNESS_SIDE: usize = 1024;
/// Longer side of the thumbnail used for the near-duplicate test.
const THUMB_SIDE: usize = 64;

/// The outcome of [`select_frames`].
#[derive(Clone, Debug, PartialEq)]
pub struct FrameSelection {
    /// Indices of the kept frames, ascending.
    pub kept: Vec<usize>,
    /// Sharpness score of every input frame (larger is sharper).
    pub sharpness: Vec<f64>,
    /// For every input frame: dropped as a near-duplicate of the previous kept frame.
    pub duplicate: Vec<bool>,
}

/// The sharpness score of one image: variance of the Laplacian of a copy shrunk to at most
/// 1024 pixels on the longer side.
pub fn sharpness(img: &GrayImage) -> f64 {
    img.downscale_to(SHARPNESS_SIDE).0.laplacian_variance()
}

/// Picks the frames to reconstruct; `opts.video` chooses between the video and photo rules.
pub fn select_frames(images: &[GrayImage], opts: &Options) -> Result<FrameSelection, SfmError> {
    opts.validate()?;
    if images.is_empty() {
        return Err(SfmError::NoImages);
    }
    if images.len() > MAX_FRAMES {
        return Err(SfmError::TooManyImages { count: images.len(), max: MAX_FRAMES });
    }
    for (index, img) in images.iter().enumerate() {
        img.validate().map_err(|e| match e {
            SfmError::BadImage(reason) => SfmError::InvalidImage { index, reason },
            other => other,
        })?;
    }
    let scores: Vec<f64> = images.iter().map(sharpness).collect();
    let mut duplicate = vec![false; images.len()];
    let kept = if opts.video {
        let window = opts.frame_window.max(1);
        let mut kept = Vec::new();
        let mut last_thumb: Option<GrayImage> = None;
        let mut start = 0;
        while start < images.len() {
            let end = start.saturating_add(window).min(images.len());
            let mut best = start;
            for i in start..end {
                if scores.get(i).copied().unwrap_or(0.0) > scores.get(best).copied().unwrap_or(0.0) {
                    best = i;
                }
            }
            start = end;
            let Some(img) = images.get(best) else {
                continue;
            };
            let thumb = img.downscale_to(THUMB_SIDE).0;
            let is_dup = last_thumb.as_ref().and_then(|t| t.mean_abs_diff(&thumb)).is_some_and(|d| d < opts.duplicate_threshold);
            if is_dup {
                if let Some(flag) = duplicate.get_mut(best) {
                    *flag = true;
                }
                continue;
            }
            kept.push(best);
            last_thumb = Some(thumb);
        }
        kept
    } else {
        let mut sorted = scores.clone();
        sorted.sort_by(f64::total_cmp);
        let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
        let limit = opts.blur_fraction * median;
        scores.iter().enumerate().filter(|(_, s)| median <= 0.0 || **s >= limit).map(|(i, _)| i).collect()
    };
    Ok(FrameSelection { kept, sharpness: scores, duplicate })
}
