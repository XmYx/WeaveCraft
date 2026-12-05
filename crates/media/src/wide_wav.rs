//! Wide WAV files: any channel count up to [`MAX_CHANNELS`], any sample rate the engine takes
//! (8 kHz to 384 kHz), 16-, 24- or 32-bit integer or 32-bit float samples, with markers and the
//! sound-effect metadata.
//!
//! More than two channels are written as `WAVE_FORMAT_EXTENSIBLE` (craft-audio's writer). Markers
//! follow the RIFF/WAVE specification: a `cue ` chunk with one point per marker, named by `labl`
//! records in a `LIST`/`adtl` chunk, which other audio editors read as markers or regions. The
//! metadata (title, category, keywords, description, creator, date) goes in `LIST`/`INFO` and a
//! broadcast-wave `bext` chunk, as [`crate::sfx`] writes it. Reading goes through craft-audio's
//! decoder (which also reads the compressed formats) and its bounded marker reader.

use std::collections::BTreeMap;

use craft_audio::pcm_export::SampleFormat;

use crate::carry::append_riff_chunk;
use crate::sfx;

/// The most channels written or read.
pub const MAX_CHANNELS: u16 = 64;
/// The most markers written.
pub const MAX_MARKERS: usize = 10_000;
/// The longest marker name, in characters.
pub const MAX_MARKER_NAME: usize = 256;
/// The most samples (all channels) read from one file.
pub const MAX_READ_SAMPLES: u64 = 384_000 * 600 * 8;

/// A named point in a file, in frames from its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub frame: u64,
    pub name: String,
}

/// A file read back.
#[derive(Clone, Debug, PartialEq)]
pub struct Wide {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved samples.
    pub samples: Vec<f32>,
    pub markers: Vec<Marker>,
    /// The `LIST`/`INFO` fields (`INAM` title, `IGNR` category, `IKEY` keywords, …).
    pub info: BTreeMap<String, String>,
}

impl Wide {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }
}

/// The sample format named `bits` (16, 24, 32) or `float`.
pub fn format_named(name: &str) -> Option<SampleFormat> {
    match name.trim() {
        "16" => Some(SampleFormat::Int16),
        "24" => Some(SampleFormat::Int24),
        "32" => Some(SampleFormat::Int32),
        "float" | "32f" => Some(SampleFormat::Float32),
        _ => None,
    }
}

fn cue_chunk(markers: &[Marker]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + markers.len() * 24);
    v.extend_from_slice(&(markers.len() as u32).to_le_bytes());
    for (k, m) in markers.iter().enumerate() {
        let id = k as u32 + 1;
        let at = u32::try_from(m.frame).unwrap_or(u32::MAX);
        v.extend_from_slice(&id.to_le_bytes());
        v.extend_from_slice(&at.to_le_bytes()); // position (play order)
        v.extend_from_slice(b"data");
        v.extend_from_slice(&0u32.to_le_bytes()); // chunk start
        v.extend_from_slice(&0u32.to_le_bytes()); // block start
        v.extend_from_slice(&at.to_le_bytes()); // sample offset
    }
    v
}

fn adtl_chunk(markers: &[Marker]) -> Vec<u8> {
    let mut v = b"adtl".to_vec();
    for (k, m) in markers.iter().enumerate() {
        let mut text: Vec<u8> = (k as u32 + 1).to_le_bytes().to_vec();
        text.extend_from_slice(m.name.as_bytes());
        text.push(0);
        v.extend_from_slice(b"labl");
        v.extend_from_slice(&(text.len() as u32).to_le_bytes());
        let odd = text.len() % 2 == 1;
        v.extend_from_slice(&text);
        if odd {
            v.push(0);
        }
    }
    v
}

/// The bytes of a WAV file of `interleaved` samples in `channels` channels at `sample_rate`, in
/// `format`, carrying `markers` (sorted, inside the file, named) and `meta` when given.
pub fn write(
    interleaved: &[f32],
    channels: u16,
    sample_rate: u32,
    format: SampleFormat,
    markers: &[Marker],
    meta: Option<&sfx::Metadata>,
) -> Result<Vec<u8>, String> {
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(format!("channels must be 1 to {MAX_CHANNELS}"));
    }
    if !weavecraft_core::limits::SAMPLE_RATES.contains(&sample_rate) {
        let (lo, hi) = (weavecraft_core::limits::SAMPLE_RATES.start(), weavecraft_core::limits::SAMPLE_RATES.end());
        return Err(format!("the sample rate must be {lo} to {hi} Hz"));
    }
    if !interleaved.len().is_multiple_of(usize::from(channels)) {
        return Err("the samples do not fill whole frames".into());
    }
    if markers.len() > MAX_MARKERS {
        return Err(format!("at most {MAX_MARKERS} markers"));
    }
    let frames = (interleaved.len() / usize::from(channels)) as u64;
    let clean: Vec<f32> = interleaved.iter().map(|s| if s.is_finite() { *s } else { 0.0 }).collect();
    let mut bytes = craft_audio::pcm_export::write_wav(&clean, channels, sample_rate, format)?;
    if let Some(m) = meta {
        bytes = sfx::add_metadata(&bytes, m).ok_or("could not write the metadata")?;
    }
    if !markers.is_empty() {
        let mut marks: Vec<Marker> = markers
            .iter()
            .map(|m| Marker { frame: m.frame.min(frames), name: m.name.chars().filter(|c| !c.is_control()).take(MAX_MARKER_NAME).collect() })
            .collect();
        marks.sort_by_key(|m| m.frame);
        bytes = append_riff_chunk(&bytes, b"cue ", &cue_chunk(&marks)).ok_or("could not write the markers")?;
        bytes = append_riff_chunk(&bytes, b"LIST", &adtl_chunk(&marks)).ok_or("could not write the marker names")?;
    }
    Ok(bytes)
}

/// Reads a WAV (or any format craft-audio decodes) with its markers and metadata. Markers come
/// from the cue points; a file in another format has none.
pub fn read(bytes: &[u8], ext: Option<&str>) -> Result<Wide, String> {
    let opts = craft_audio::DecodeOptions::default().with_max_samples(MAX_READ_SAMPLES);
    let (_, buf) = craft_audio::decode_with(bytes, ext, &opts).map_err(|e| e.to_string())?;
    let channels = buf.num_channels();
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(format!("{channels} channels; at most {MAX_CHANNELS} are read"));
    }
    let markers = craft_audio::wav_markers::read(bytes)
        .cue
        .into_iter()
        .take(MAX_MARKERS)
        .map(|m| Marker { frame: if m.start.is_finite() && m.start > 0.0 { m.start as u64 } else { 0 }, name: m.name })
        .collect();
    Ok(Wide { sample_rate: buf.sample_rate, channels, samples: buf.interleaved(), markers, info: sfx::read_info(bytes) })
}

/// Parses `seconds:name` (or a bare number of seconds) into a marker at `sample_rate`.
pub fn parse_marker(text: &str, sample_rate: u32) -> Option<Marker> {
    let (at, name) = text.split_once(':').unwrap_or((text, ""));
    let secs: f64 = at.trim().parse().ok().filter(|s: &f64| s.is_finite() && *s >= 0.0 && *s < 1.0e7)?;
    let name = if name.trim().is_empty() { format!("Marker {}", at.trim()) } else { name.trim().to_string() };
    Some(Marker { frame: (secs * f64::from(sample_rate)).round() as u64, name })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(channels: u16, frames: usize, rate: u32) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| (0..channels).map(move |c| ((i as f32 * (c as f32 + 1.0) * 997.0 / rate as f32) * std::f32::consts::TAU).sin() * 0.5))
            .collect()
    }

    #[test]
    fn eight_channels_at_384_khz_round_trip_with_markers_and_metadata() {
        let (ch, rate, frames) = (8u16, 384_000u32, 3_840usize);
        let samples = tone(ch, frames, rate);
        let markers = [Marker { frame: 2_000, name: "Hit".into() }, Marker { frame: 100, name: "Start".into() }];
        let meta = sfx::Metadata::now("Wide test", sfx::Category::new("Impacts", "Metal"));
        let bytes = write(&samples, ch, rate, SampleFormat::Float32, &markers, Some(&meta)).unwrap();
        let back = read(&bytes, Some("wav")).unwrap();
        assert_eq!((back.channels, back.sample_rate, back.frames()), (ch, rate, frames));
        assert_eq!(back.samples, samples, "float samples come back exactly, in channel order");
        assert_eq!(back.markers, vec![Marker { frame: 100, name: "Start".into() }, Marker { frame: 2_000, name: "Hit".into() }]);
        assert_eq!(back.info.get("INAM").map(String::as_str), Some("Wide test"));
    }

    #[test]
    fn integer_formats_keep_the_signal_within_their_step() {
        let samples = tone(6, 480, 96_000);
        for (fmt, step) in [(SampleFormat::Int16, 1.0 / 32_768.0), (SampleFormat::Int24, 1.0 / 8_388_608.0)] {
            let back = read(&write(&samples, 6, 96_000, fmt, &[], None).unwrap(), Some("wav")).unwrap();
            assert_eq!(back.channels, 6);
            let worst = back.samples.iter().zip(&samples).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(worst <= step * 1.5, "{fmt:?}: {worst}");
            assert!(back.markers.is_empty());
        }
    }

    #[test]
    fn bad_requests_are_refused_and_markers_are_held_inside_the_file() {
        assert!(write(&[0.0; 4], 0, 48_000, SampleFormat::Int16, &[], None).is_err());
        assert!(write(&[0.0; 4], 65, 48_000, SampleFormat::Int16, &[], None).is_err());
        assert!(write(&[0.0; 4], 2, 1_000_000, SampleFormat::Int16, &[], None).is_err());
        assert!(write(&[0.0; 3], 2, 48_000, SampleFormat::Int16, &[], None).is_err());
        let late = [Marker { frame: u64::MAX, name: "End\u{7}".into() }];
        let back = read(&write(&[f32::NAN, 0.5, 0.0, 0.0], 2, 48_000, SampleFormat::Float32, &late, None).unwrap(), Some("wav")).unwrap();
        assert_eq!(back.markers, vec![Marker { frame: 2, name: "End".into() }]);
        assert_eq!(back.samples[0], 0.0, "a NaN sample is written as silence");
        assert!(read(b"RIFF\x04\0\0\0WAVE", Some("wav")).is_err());
    }

    #[test]
    fn markers_parse_from_seconds_and_names() {
        assert_eq!(parse_marker("1.5:Door", 48_000), Some(Marker { frame: 72_000, name: "Door".into() }));
        assert_eq!(parse_marker("2", 1_000).map(|m| m.frame), Some(2_000));
        assert!(parse_marker("-1:x", 48_000).is_none() && parse_marker("nan", 48_000).is_none());
    }
}
