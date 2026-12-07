//! Clip-level spectral editing for the Spectral workspace (layer 3, beside the nodes): the pure
//! signal processing behind note objects, stem separation, dialogue isolation and the repair
//! tools. Everything works on whole mono clips (`&[f32]` at a stated sample rate) and knows
//! nothing about files, threads or the UI, so each piece is tested on plain buffers.
//!
//! Methods come from published papers: probabilistic YIN for pitch (Mauch and Dixon 2014), a
//! phase vocoder with identity phase locking for resynthesis (Laroche and Dolson 1999),
//! median-filter harmonic/percussive separation (Fitzgerald 2010), non-negative matrix
//! factorisation (Lee and Seung 2001), minimum-statistics noise tracking (Martin 2001) and the
//! decision-directed Wiener gain (Ephraim and Malah 1984). Learned methods run on the shared model
//! runtime through [`model::AudioModel`]; until a model is installed the DSP method answers.
//!
//! Every input is hostile: non-finite samples read as silence, lengths and iteration counts are
//! capped ([`MAX_SECONDS`]), and nothing here panics.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod align;
pub mod assist;
pub mod dialogue;
pub mod fft;
pub mod inpaint;
pub mod learned;
pub mod live;
pub mod matching;
pub mod midi;
pub mod model;
pub mod notes;
pub mod poly;
pub mod pyin;
pub mod render;
pub mod scales;
pub mod separate;
pub mod stft;
pub mod tempo;
pub mod transcript;

/// The longest clip any tool here works on, in seconds (at the clip's own rate).
pub const MAX_SECONDS: f64 = 10.0 * 60.0;

/// A sample that is safe to process.
#[inline]
pub fn clean(s: f32) -> f32 {
    if s.is_finite() { s.clamp(-64.0, 64.0) } else { 0.0 }
}

/// A sample rate held to the suite's limits.
pub fn rate(sample_rate: u32) -> u32 {
    sample_rate.clamp(*weavecraft_core::limits::SAMPLE_RATES.start(), *weavecraft_core::limits::SAMPLE_RATES.end())
}

/// The samples of `x` that any tool here takes: at most [`MAX_SECONDS`], cleaned.
pub fn clip(x: &[f32], sample_rate: u32) -> Vec<f32> {
    let max = (MAX_SECONDS * f64::from(rate(sample_rate))) as usize;
    x.iter().take(max).map(|s| clean(*s)).collect()
}

/// Decibels of a linear amplitude, floored at -200.
pub fn db(x: f64) -> f64 {
    if x.is_finite() && x > 1e-10 { 20.0 * x.log10() } else { -200.0 }
}

/// The linear gain of `db` decibels (1 for a non-finite value).
pub fn gain(db: f64) -> f64 {
    if db.is_finite() { 10f64.powf(db.clamp(-200.0, 200.0) / 20.0) } else { 1.0 }
}

/// Hertz to a fractional MIDI note number (A4 = 69 = 440 Hz).
pub fn hz_to_midi(hz: f64) -> f64 {
    if hz.is_finite() && hz > 0.0 { 69.0 + 12.0 * (hz / 440.0).log2() } else { 0.0 }
}

/// A fractional MIDI note number to hertz.
pub fn midi_to_hz(m: f64) -> f64 {
    if m.is_finite() { 440.0 * 2f64.powf((m.clamp(-200.0, 400.0) - 69.0) / 12.0) } else { 0.0 }
}

/// The value at `i`, or 0.
#[inline]
pub(crate) fn at(v: &[f32], i: usize) -> f32 {
    v.get(i).copied().unwrap_or(0.0)
}

/// The median of `v` (reorders it); 0 when empty.
pub(crate) fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    at(v, mid)
}

/// Root mean square of `v`.
pub(crate) fn rms(v: &[f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt()
}

#[cfg(test)]
pub(crate) mod test_util {
    /// A sine of `f` Hz, `secs` long, at 48 kHz.
    pub fn sine(f: f64, secs: f64, amp: f32) -> Vec<f32> {
        (0..(secs * 48_000.0) as usize).map(|k| amp * (std::f64::consts::TAU * f * k as f64 / 48_000.0).sin() as f32).collect()
    }

    /// A harmonic tone (five partials falling 6 dB each) following `f(t)`.
    pub fn tone(f: impl Fn(f64) -> f64, secs: f64, amp: f32) -> Vec<f32> {
        let mut ph = 0.0f64;
        (0..(secs * 48_000.0) as usize)
            .map(|k| {
                ph += std::f64::consts::TAU * f(k as f64 / 48_000.0) / 48_000.0;
                let s: f64 = (1..=5).map(|h| (ph * h as f64).sin() / h as f64).sum();
                amp * (s * 0.5) as f32
            })
            .collect()
    }

    /// White noise from a fixed seed.
    pub fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                let u = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64;
                amp * (u * 2.0 - 1.0) as f32
            })
            .collect()
    }

    /// Correlation coefficient of two signals over their common length.
    pub fn corr(a: &[f32], b: &[f32]) -> f64 {
        let n = a.len().min(b.len());
        let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
        for k in 0..n {
            let (x, y) = (f64::from(a[k]), f64::from(b[k]));
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        ab / (aa * bb).sqrt().max(1e-12)
    }
}
