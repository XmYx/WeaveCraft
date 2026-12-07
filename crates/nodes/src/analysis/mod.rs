//! Spectral analysis and editing on whole clips: the pure logic behind the Spectral workspace's
//! spectrogram view (frequency scales, short-time analysis, display curves), the loudness
//! readout, selections, the edit modules and their presets. Nothing here knows about the UI or
//! about files, so every piece is tested on plain sample buffers.
//!
//! Audio is mono `f32` at a stated sample rate; a non-finite sample reads as silence.

pub mod loudness;
pub mod module;
pub mod region;
pub mod scale;
pub mod select;
pub mod stft;

/// A sample that is safe to analyse.
pub(crate) fn clean(s: f32) -> f32 {
    if s.is_finite() { s.clamp(-64.0, 64.0) } else { 0.0 }
}

/// Decibels of a linear level, floored at -200 so silence stays a finite number.
pub fn db(x: f64) -> f64 {
    if x.is_finite() && x > 1e-10 { 20.0 * x.log10() } else { -200.0 }
}

/// The linear gain of `db` decibels.
pub fn gain(db: f64) -> f32 {
    if db.is_finite() { 10f64.powf(db.clamp(-200.0, 200.0) / 20.0) as f32 } else { 1.0 }
}
