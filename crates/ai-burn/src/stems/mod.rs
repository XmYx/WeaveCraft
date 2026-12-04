//! AI Stem Separation: a song into vocals, drums, bass and other, on the stem card
//! (`weavecraft_ai::card::SONG_STEMS`).
//!
//! The request carries one sound per channel (one or two; a mono clip is fed to both of the
//! model's channels). The sound is resampled to the model's 44.1 kHz, normalised by the mono mix,
//! and cut into 7.8-second segments that overlap by a quarter; each segment's spectrogram and
//! waveform go through [`net::StemNet`], each source's spectrogram is inverted and added to its
//! waveform, and the segments are cross-faded back together with triangular weights. The answer
//! is four mono sounds at the request's rate and length, in the order vocals, drums, bass, other.

pub mod dsp;
pub mod net;

use std::path::PathBuf;
use std::sync::Arc;

use burn::module::{Module, ModuleMapper, Param};
use burn::tensor::{Device, FloatDType, Tensor, TensorData};
use weavecraft_ai::card::SONG_STEMS;
use weavecraft_ai::{AiError, Input, Loaded, ModelCard, Output, Request, RunCx, Runner, Sound};

use crate::device::{guarded, pick};
use crate::weights::fill_remapped;
use dsp::Spectrogram;
use net::{AUDIO_CHANNELS, BINS, HOP, NFFT, REMAP, SAMPLE_RATE, SEGMENT, SOURCES, StemNet};

/// The order the answer lists the sources in, as indices into [`SOURCES`]: vocals, drums, bass,
/// other.
pub const ORDER: [usize; 4] = [3, 0, 1, 2];
/// How much consecutive segments overlap.
const OVERLAP: f64 = 0.25;

/// The engine's runner for the stem card.
pub struct StemsRunner;

/// Turns every floating-point parameter into 32-bit floats (the checkpoint stores 16-bit ones).
struct ToF32;

impl ModuleMapper for ToF32 {
    fn map_float<const D: usize>(&mut self, param: Param<Tensor<D>>) -> Param<Tensor<D>> {
        param.map(|t| t.cast(FloatDType::F32))
    }
}

impl Runner for StemsRunner {
    fn card(&self) -> &'static ModelCard {
        &SONG_STEMS
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let label = SONG_STEMS.label.to_string();
        let path = files.first().ok_or_else(|| AiError::Load { label: label.clone(), why: "no weights file".into() })?;
        let (device, place) = pick();
        let net = guarded(|| StemNet::new(&device)).ok_or_else(|| AiError::Load { label: label.clone(), why: "the graphics layer stopped".into() })?;
        let net = fill_remapped(net, path, &REMAP).map_err(|why| AiError::Load { label: label.clone(), why })?;
        let net = guarded(|| net.map(&mut ToF32)).ok_or_else(|| AiError::Load { label, why: "the weights could not be converted".into() })?;
        log::info!("AI Stem Separation loaded on the {place}");
        Ok(Box::new(Separator { net, device, place, segment: SEGMENT }))
    }
}

pub(crate) struct Separator {
    net: StemNet,
    device: Device,
    place: &'static str,
    /// Samples per run at the model's rate ([`SEGMENT`]; tests use shorter ones).
    segment: usize,
}

/// One source's two channels.
type Pair = [Vec<f32>; AUDIO_CHANNELS];

/// The network's spectrogram of one channel: [`BINS`] bins (the Nyquist bin dropped), one frame
/// per [`HOP`] samples (rounded up), aligned so the frames cover the signal exactly.
pub fn spec(x: &[f32]) -> Spectrogram {
    let frames = x.len().div_ceil(HOP);
    let pad = HOP / 2 * 3;
    let padded = dsp::reflect(x, pad, pad + frames * HOP - x.len());
    let z = dsp::stft(&padded, NFFT, HOP);
    let mut out = Spectrogram::zeros(BINS, frames);
    for k in 0..BINS.min(z.bins) {
        for t in 0..frames.min(z.frames.saturating_sub(2)) {
            out.re[k * frames + t] = z.re[k * z.frames + t + 2];
            out.im[k * frames + t] = z.im[k * z.frames + t + 2];
        }
    }
    out
}

/// The inverse of [`spec`]: `re`/`im` are `BINS × frames`, the answer `length` samples.
pub fn ispec(re: &[f32], im: &[f32], frames: usize, length: usize) -> Vec<f32> {
    let mut z = Spectrogram::zeros(BINS + 1, frames + 4);
    for k in 0..BINS {
        for t in 0..frames {
            let i = k * frames + t;
            z.re[k * z.frames + t + 2] = re.get(i).copied().unwrap_or(0.0);
            z.im[k * z.frames + t + 2] = im.get(i).copied().unwrap_or(0.0);
        }
    }
    let pad = HOP / 2 * 3;
    let total = HOP * length.div_ceil(HOP) + 2 * pad;
    let x = dsp::istft(&z, HOP, total);
    x.get(pad..pad + length).map_or_else(|| vec![0.0; length], <[f32]>::to_vec)
}

/// The cross-fade weight of each sample of a segment: a triangle peaking at 1 in the middle.
fn triangle(n: usize) -> Vec<f32> {
    let half = n / 2;
    let peak = half.max(n - half).max(1) as f32;
    (0..n).map(|i| if i < half { (i + 1) as f32 } else { (n - i) as f32 } / peak).collect()
}

/// Mean and unbiased deviation.
fn mean_std(x: &[f32]) -> (f32, f32) {
    if x.len() < 2 {
        return (x.first().copied().unwrap_or(0.0), 0.0);
    }
    let n = x.len() as f64;
    let mean = x.iter().map(|v| f64::from(*v)).sum::<f64>() / n;
    let var = x.iter().map(|v| (f64::from(*v) - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean as f32, var.sqrt() as f32)
}

fn fail(why: impl Into<String>) -> AiError {
    AiError::Run { label: SONG_STEMS.label.into(), why: why.into() }
}

impl Separator {
    /// One segment of `n` samples per channel → each source's two channels, `n` samples each.
    fn segment(&self, left: &[f32], right: &[f32]) -> Result<[Pair; 4], AiError> {
        let n = left.len().min(right.len());
        let (sl, sr) = (spec(&left[..n]), spec(&right[..n]));
        let frames = sl.frames;
        let mut sdata = Vec::with_capacity(4 * BINS * frames);
        for part in [&sl.re, &sl.im, &sr.re, &sr.im] {
            sdata.extend_from_slice(part);
        }
        let mut wdata = Vec::with_capacity(2 * n);
        wdata.extend_from_slice(&left[..n]);
        wdata.extend_from_slice(&right[..n]);
        let (xs, xt) = guarded(|| {
            let spec = Tensor::<4>::from_data(TensorData::new(sdata, [1, 2 * AUDIO_CHANNELS, BINS, frames]), &self.device);
            let wave = Tensor::<3>::from_data(TensorData::new(wdata, [1, AUDIO_CHANNELS, n]), &self.device);
            let (xs, xt) = self.net.forward(spec, wave)?;
            Some((xs.into_data().try_to_vec::<f32>().ok()?, xt.into_data().try_to_vec::<f32>().ok()?))
        })
        .flatten()
        .ok_or_else(|| fail("the engine stopped while running"))?;
        let bf = BINS * frames;
        if xs.len() != SOURCES.len() * 2 * AUDIO_CHANNELS * bf || xt.len() != SOURCES.len() * AUDIO_CHANNELS * n {
            return Err(fail("the network answered with the wrong shape"));
        }
        let mut out: [Pair; 4] = Default::default();
        for (s, pair) in out.iter_mut().enumerate() {
            for (c, channel) in pair.iter_mut().enumerate() {
                let at = (s * 2 * AUDIO_CHANNELS + 2 * c) * bf;
                let mut wave = ispec(&xs[at..at + bf], &xs[at + bf..at + 2 * bf], frames, n);
                let t = (s * AUDIO_CHANNELS + c) * n;
                for (w, v) in wave.iter_mut().zip(&xt[t..t + n]) {
                    *w += v;
                }
                *channel = wave;
            }
        }
        Ok(out)
    }

    /// The whole stereo signal at the model's rate → each source's two channels, segment by
    /// segment with cross-fades. Progress and cancellation are checked between segments.
    fn separate(&self, left: &[f32], right: &[f32], cx: &RunCx) -> Result<[Pair; 4], AiError> {
        let n = left.len().min(right.len());
        let mut out: [Pair; 4] = Default::default();
        for pair in &mut out {
            for ch in pair.iter_mut() {
                *ch = vec![0.0; n];
            }
        }
        if n == 0 {
            return Ok(out);
        }
        let seg = self.segment.max(1024);
        let stride = (((1.0 - OVERLAP) * seg as f64) as usize).max(1);
        let weight = triangle(seg);
        let mut sum = vec![0.0f32; n];
        let offsets: Vec<usize> = (0..n).step_by(stride).collect();
        for (i, &offset) in offsets.iter().enumerate() {
            cx.check()?;
            let len = seg.min(n - offset);
            let delta = seg - len;
            // A short last chunk sits in the middle of a full segment, with the signal before it
            // (and silence past the end) as context.
            let start = offset as i64 - (delta / 2) as i64;
            let take =
                |x: &[f32]| -> Vec<f32> { (0..seg as i64).map(|j| usize::try_from(start + j).ok().and_then(|k| x.get(k).copied()).unwrap_or(0.0)).collect() };
            let res = self.segment(&take(&left[..n]), &take(&right[..n]))?;
            for (o, r) in out.iter_mut().zip(&res) {
                for (oc, rc) in o.iter_mut().zip(r) {
                    for (j, w) in weight.iter().enumerate().take(len) {
                        oc[offset + j] += w * rc[delta / 2 + j];
                    }
                }
            }
            for (s, w) in sum[offset..offset + len].iter_mut().zip(&weight) {
                *s += w;
            }
            cx.progress((((i + 1) * 99) / offsets.len()).min(99) as u8);
        }
        for pair in &mut out {
            for ch in pair.iter_mut() {
                for (v, w) in ch.iter_mut().zip(&sum) {
                    *v = if *w > 0.0 { *v / w } else { 0.0 };
                }
            }
        }
        Ok(out)
    }

    /// One or two channels at `rate` → four mono sources (vocals, drums, bass, other) at `rate`,
    /// as long as the input.
    pub(crate) fn run_channels(&self, channels: &[&[f32]], rate: f64, cx: &RunCx) -> Result<Vec<Vec<f32>>, AiError> {
        let (l, r) = match channels {
            [one] => (*one, *one),
            [l, r] => (*l, *r),
            _ => return Err(AiError::input("AI Stem Separation takes one or two channels")),
        };
        let length = l.len().min(r.len());
        let (l, r) = (dsp::resample(&l[..length], rate, SAMPLE_RATE), dsp::resample(&r[..length], rate, SAMPLE_RATE));
        let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
        let (mean, std) = mean_std(&mono);
        let std = std + 1e-8;
        let norm = |x: &[f32]| -> Vec<f32> { x.iter().map(|v| (v - mean) / std).collect() };
        let sources = self.separate(&norm(&l), &norm(&r), cx)?;
        Ok(ORDER
            .iter()
            .map(|&s| {
                let [a, b] = &sources[s];
                let mono: Vec<f32> = a.iter().zip(b).map(|(x, y)| 0.5 * (x + y) * std + mean).collect();
                let mut back = dsp::resample(&mono, SAMPLE_RATE, rate);
                back.resize(length, 0.0);
                back
            })
            .collect())
    }
}

impl Loaded for Separator {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let sounds: Vec<&Arc<Sound>> = request.inputs.iter().filter_map(|i| if let Input::Sound(s) = i { Some(s) } else { None }).collect();
        let first = sounds.first().ok_or_else(|| AiError::input("AI Stem Separation needs a sound"))?;
        if sounds.iter().any(|s| (s.rate - first.rate).abs() > 0.5) {
            return Err(AiError::input("the channels have different sample rates"));
        }
        cx.check()?;
        let channels: Vec<&[f32]> = sounds.iter().map(|s| s.samples.as_slice()).collect();
        let stems = self.run_channels(&channels, first.rate, cx)?;
        let mut out = Vec::with_capacity(stems.len());
        for samples in stems {
            out.push(Output::Sound(Arc::new(Sound::new(first.rate, samples)?)));
        }
        Ok(Output::Many(out))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests;
