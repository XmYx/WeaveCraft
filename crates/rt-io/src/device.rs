//! Audio devices through cpal: listing them and opening output and input streams whose callbacks
//! only touch the rings ([`OutputSide::fill`], [`InputSide::push`]).

use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::RtError;
use crate::ring::{InputSide, OutputSide, Stats};

/// One audio device as the device list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable across runs where the platform allows; saved with the document.
    pub id: String,
    pub name: String,
    /// Most input channels offered in 32-bit float (0: not an input).
    pub inputs: u16,
    /// Most output channels offered in 32-bit float (0: not an output).
    pub outputs: u16,
    pub default_input: bool,
    pub default_output: bool,
    /// Sample rates (Hz) among the common ones that the device offers in 32-bit float.
    pub rates: Vec<u32>,
}

/// What a stream actually opened with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// The device buffer in frames; `None` when the device chose its own.
    pub buffer_frames: Option<u32>,
}

/// An open output stream. Dropping it stops the device.
pub struct OutputStream {
    _stream: cpal::Stream,
    stats: Arc<Stats>,
    info: StreamInfo,
}

/// An open input stream. Dropping it stops the device.
pub struct InputStream {
    _stream: cpal::Stream,
    stats: Arc<Stats>,
    info: StreamInfo,
}

impl std::fmt::Debug for OutputStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputStream").field("info", &self.info).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for InputStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputStream").field("info", &self.info).finish_non_exhaustive()
    }
}

impl OutputStream {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }
    /// The device reported itself gone (unplugged, taken by another app).
    pub fn lost(&self) -> bool {
        self.stats.snapshot().lost
    }
}

impl InputStream {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }
    /// The device reported itself gone (unplugged, taken by another app).
    pub fn lost(&self) -> bool {
        self.stats.snapshot().lost
    }
}

/// The sample rates the device list checks for.
const COMMON_RATES: [u32; 8] = [22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Every audio device of the platform's default audio system. An audio system that is missing
/// or refuses to list gives an empty list, never an error the caller must handle.
pub fn devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default_in = host.default_input_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    let default_out = host.default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    let Ok(list) = host.devices() else { return Vec::new() };
    let mut out = Vec::new();
    for d in list {
        let Ok(id) = d.id().map(|i| i.to_string()) else { continue };
        let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| id.clone());
        let mut rates = Vec::new();
        let mut inputs = 0u16;
        let mut outputs = 0u16;
        if let Ok(cfgs) = d.supported_input_configs() {
            for c in cfgs.filter(|c| c.sample_format() == cpal::SampleFormat::F32) {
                inputs = inputs.max(c.channels());
                rates.extend(COMMON_RATES.iter().filter(|r| (c.min_sample_rate()..=c.max_sample_rate()).contains(r)));
            }
        }
        if let Ok(cfgs) = d.supported_output_configs() {
            for c in cfgs.filter(|c| c.sample_format() == cpal::SampleFormat::F32) {
                outputs = outputs.max(c.channels());
                rates.extend(COMMON_RATES.iter().filter(|r| (c.min_sample_rate()..=c.max_sample_rate()).contains(r)));
            }
        }
        rates.sort_unstable();
        rates.dedup();
        out.push(DeviceInfo {
            default_input: default_in.as_deref() == Some(id.as_str()),
            default_output: default_out.as_deref() == Some(id.as_str()),
            id,
            name,
            inputs,
            outputs,
            rates,
        });
    }
    out
}

/// Finds a device by its id or name; `None` or an empty string means the system default.
fn find(want: Option<&str>, input: bool) -> Result<cpal::Device, RtError> {
    let host = cpal::default_host();
    let Some(want) = want.map(str::trim).filter(|w| !w.is_empty()) else {
        let d = if input { host.default_input_device() } else { host.default_output_device() };
        return d.ok_or(RtError::NoDefault(if input { "input" } else { "output" }));
    };
    let list = host.devices().map_err(|e| RtError::Device(e.to_string()))?;
    for d in list {
        let id = d.id().map(|i| i.to_string()).unwrap_or_default();
        let name = d.description().map(|x| x.name().to_string()).unwrap_or_default();
        if id == want || name == want {
            return Ok(d);
        }
    }
    Err(RtError::NoDevice(want.to_string()))
}

/// Picks the stream config: 32-bit float at `rate` with `channels`, and the asked buffer size
/// held to what the device allows (the device's own size when it does not say).
fn choose<I>(configs: I, rate: u32, channels: u16, buffer_frames: Option<u32>) -> Result<(cpal::StreamConfig, Option<u32>), RtError>
where
    I: Iterator<Item = cpal::SupportedStreamConfigRange>,
{
    let mut found = None;
    for c in configs {
        if c.sample_format() == cpal::SampleFormat::F32 && c.channels() == channels && (c.min_sample_rate()..=c.max_sample_rate()).contains(&rate) {
            found = Some(*c.buffer_size());
            break;
        }
    }
    let Some(range) = found else { return Err(RtError::Unsupported { rate }) };
    let frames = match (buffer_frames, range) {
        (Some(b), cpal::SupportedBufferSize::Range { min, max }) if min <= max => Some(b.clamp(min.max(16), max.max(16))),
        _ => None,
    };
    let buffer_size = frames.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed);
    Ok((cpal::StreamConfig { channels, sample_rate: rate, buffer_size }, frames))
}

fn on_error(stats: Arc<Stats>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e: cpal::Error| {
        if e.kind() == cpal::ErrorKind::DeviceNotAvailable {
            stats.mark_lost();
        }
    }
}

/// Opens an output device (`None`: the default) at `sample_rate` with `channels` (as the audio
/// clock was configured) and starts it. The callback only copies from the ring.
pub fn open_output(device: Option<&str>, sample_rate: u32, channels: u16, buffer_frames: Option<u32>, mut side: OutputSide) -> Result<OutputStream, RtError> {
    let dev = find(device, false)?;
    let configs = dev.supported_output_configs().map_err(|e| RtError::Device(e.to_string()))?;
    let (config, used) = choose(configs, sample_rate, channels, buffer_frames)?;
    let stats = side.stats.clone();
    let name = dev.description().map(|x| x.name().to_string()).unwrap_or_default();
    let stream = dev
        .build_output_stream(config, move |data: &mut [f32], _: &cpal::OutputCallbackInfo| side.fill(data), on_error(stats.clone()), None)
        .map_err(|e| RtError::Device(e.to_string()))?;
    stream.play().map_err(|e| RtError::Device(e.to_string()))?;
    Ok(OutputStream { _stream: stream, stats, info: StreamInfo { device: name, sample_rate, channels, buffer_frames: used } })
}

/// Opens an input device (`None`: the default) at `sample_rate` with `channels` and starts it.
/// The callback only copies into the ring.
pub fn open_input(device: Option<&str>, sample_rate: u32, channels: u16, buffer_frames: Option<u32>, mut side: InputSide) -> Result<InputStream, RtError> {
    let dev = find(device, true)?;
    let configs = dev.supported_input_configs().map_err(|e| RtError::Device(e.to_string()))?;
    let (config, used) = choose(configs, sample_rate, channels, buffer_frames)?;
    let stats = side.stats.clone();
    let name = dev.description().map(|x| x.name().to_string()).unwrap_or_default();
    let stream = dev
        .build_input_stream(config, move |data: &[f32], _: &cpal::InputCallbackInfo| side.push(data), on_error(stats.clone()), None)
        .map_err(|e| RtError::Device(e.to_string()))?;
    stream.play().map_err(|e| RtError::Device(e.to_string()))?;
    Ok(InputStream { _stream: stream, stats, info: StreamInfo { device: name, sample_rate, channels, buffer_frames: used } })
}
