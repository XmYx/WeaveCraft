//! Reading and writing `.4dgs` files.
//!
//! # Mapping
//!
//! The format stores gaussians that each carry a rest position, a linear motion, a temporal
//! marginal (`mu_t`, `sigma_t`) and a validity window. A clip maps onto it like this:
//!
//! * every pair of consecutive keys of a span becomes one file gaussian with the earlier key's
//!   attributes, the motion that carries it to the later key, `mu_t` at the earlier key,
//!   `sigma_t = +inf` (never fades) and the window `[t_a, t_b)`; the span's last key becomes one more
//!   gaussian, motionless, over `[t_last, end)`. Positions are therefore exact (within the file's
//!   declared bounds) along the whole span, while scale, rotation, colour and opacity are piecewise
//!   constant between keys in the file and exact at the keys;
//! * the splat id is written to the per-gaussian `object_id` label. The file carries no object
//!   tracks, so no reader moves anything because of it. Header attributes `weavecraft.splat4d.*`
//!   say that the labels are splat ids and record the frame rate;
//! * audio tracks become audio sources with codec `wav` (32-bit float mono WAV payload), with their
//!   gain, start, spatial flag and fixed or keyed position. Keys outside `0..=duration` are dropped,
//!   as the format requires.
//!
//! Reading a file this crate did not write treats each file gaussian as its own splat (id = its
//! index) and samples its visibility over its support at the file's frame rate (30 when unknown),
//! so fading gaussians become keyed opacity. Audio sources in a codec other than `wav`, or whose
//! payload does not decode, are skipped. Spherical harmonics are neither read nor written.

use std::collections::BTreeMap;

use fourdgs::model::{AudioSource, AudioSourceKeyframe, GaussianSet};
use fourdgs::quantization::Profile;
use fourdgs::{ReadOptions, SceneExtras, WriteOptions};

use crate::audio::{AudioPosition, AudioTrack};
use crate::clip::{Clip, Key, Track, check_fps_duration};
use crate::error::{Error, Result, invalid, limit};
use crate::gaussian::{Gaussian, SplatId, normalize_quat, positive_finite};
use crate::limits::{MAX_AUDIO_SAMPLES, MAX_AUDIO_TRACKS, MAX_DURATION_SECONDS, MAX_FILE_GAUSSIANS, MAX_FPS, MAX_SAMPLE_RATE, MAX_TOTAL_KEYS};

const ATTR_VERSION: &str = "weavecraft.splat4d.version";
const ATTR_FPS: &str = "weavecraft.splat4d.fps";
const ATTR_IDS: &str = "weavecraft.splat4d.ids";
const IDS_IN_OBJECT_ID: &str = "object_id";
const AUDIO_CODEC: &str = "wav";
const DEFAULT_FPS: f64 = 30.0;
const DEFAULT_CUTOFF: f64 = 0.05;

/// Quantization precision of a written file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Tightest bounds, largest file.
    #[default]
    Fine,
    /// The format's default bounds.
    Default,
    /// Loosest bounds, smallest file.
    Coarse,
}

/// How a clip is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SaveOptions {
    /// Quantization precision.
    pub quality: Quality,
}

/// Encode a clip as `.4dgs` bytes.
pub fn save_4dgs(clip: &Clip, options: &SaveOptions) -> Result<Vec<u8>> {
    clip.validate()?;
    let mut set = GaussianSet::default();
    let mut ids = Vec::new();
    let mut count = 0usize;
    let mut last_end = clip.duration;
    for track in &clip.tracks {
        last_end = last_end.max(track.end);
        let mut keys = track.keys.iter().peekable();
        while let Some(a) = keys.next() {
            let (t1, motion) = match keys.peek() {
                Some(b) => {
                    let dt = b.t - a.t;
                    let m = [b.g.pos[0] - a.g.pos[0], b.g.pos[1] - a.g.pos[1], b.g.pos[2] - a.g.pos[2]].map(|d| (f64::from(d) / dt) as f32);
                    (b.t, m)
                }
                None => (track.end, [0.0; 3]),
            };
            let (lo, hi) = (a.t as f32, t1 as f32);
            if hi <= lo || !motion.iter().all(|m| m.is_finite()) {
                continue;
            }
            count += 1;
            if count > MAX_TOTAL_KEYS {
                return Err(limit(format!("more than {MAX_TOTAL_KEYS} file gaussians")));
            }
            let g = &a.g;
            set.positions.extend_from_slice(&g.pos);
            set.scales.extend_from_slice(&g.scale);
            set.rotations.extend_from_slice(&[g.rot[1], g.rot[2], g.rot[3], g.rot[0]]);
            set.colors.extend_from_slice(&[g.color[0], g.color[1], g.color[2], g.opacity]);
            set.motions.extend_from_slice(&motion);
            set.mu_t.push(lo);
            set.sigma_t.push(f32::INFINITY);
            set.win_lo.push(lo);
            set.win_hi.push(hi);
            ids.push(track.id.0);
        }
    }
    set.object_id = Some(ids);
    let duration = if last_end > clip.duration { last_end } else { clip.duration };

    let mut attributes = BTreeMap::new();
    attributes.insert(ATTR_VERSION.to_string(), "1".to_string());
    attributes.insert(ATTR_FPS.to_string(), format!("{}", clip.fps));
    attributes.insert(ATTR_IDS.to_string(), IDS_IN_OBJECT_ID.to_string());
    let profile = match options.quality {
        Quality::Fine => Profile::Fine,
        Quality::Default => Profile::Default,
        Quality::Coarse => Profile::Coarse,
    };
    let write_options = WriteOptions { profile, metadata: attributes, ..WriteOptions::default() };

    let mut extras = SceneExtras::default();
    for (index, track) in clip.audio.iter().enumerate() {
        if let Some(source) = audio_source(track, index, duration)? {
            extras.audio_sources.push(source);
        }
    }
    Ok(fourdgs::write_to_vec(&set, duration, &write_options, &extras)?)
}

fn audio_source(track: &AudioTrack, index: usize, duration: f64) -> Result<Option<AudioSource>> {
    track.validate()?;
    if track.samples.is_empty() {
        return Ok(None);
    }
    let source_id = u32::try_from(index).map_err(|_| limit("too many audio tracks"))?;
    let (position, keyframes) = match &track.position {
        AudioPosition::Fixed(p) => (p.map(f64::from), Vec::new()),
        AudioPosition::Keyed(keys) => {
            let kept: Vec<AudioSourceKeyframe> = keys
                .iter()
                .filter(|(t, _)| (0.0..=duration).contains(t))
                .map(|(t, p)| AudioSourceKeyframe { time: *t, position: p.map(f64::from), rotation: [0.0, 0.0, 0.0, 1.0] })
                .collect();
            (track.position_at(track.start).map(f64::from), kept)
        }
    };
    Ok(Some(AudioSource {
        source_id,
        name: track.name.clone(),
        codec: AUDIO_CODEC.to_string(),
        channel_layout: "mono".to_string(),
        start_sec: track.start,
        duration_sec: track.duration(),
        gain: f64::from(track.gain),
        spatial: track.spatial,
        loop_: false,
        position,
        rotation: [0.0, 0.0, 0.0, 1.0],
        keyframes,
        interpolation: "linear".to_string(),
        data: encode_wav_f32(&track.samples, track.sample_rate),
    }))
}

/// One decoded file gaussian, cut to its visible interval and turned into keys.
struct Segment {
    id: SplatId,
    lo: f64,
    hi: f64,
    keys: Vec<Key>,
}

/// Decode `.4dgs` bytes into a clip. Garbage, truncated or oversized input is an error.
pub fn load_4dgs(bytes: &[u8]) -> Result<Clip> {
    let options = ReadOptions { recover_truncated: false, ..ReadOptions::default() };
    let scene = fourdgs::read_bytes_with_options(bytes, &options)?;
    if scene.truncated {
        return Err(invalid("the file is truncated"));
    }
    let attributes = &scene.header.attributes;
    let ours = attributes.get(ATTR_IDS).is_some_and(|v| v == IDS_IN_OBJECT_ID);
    let fps = attributes.get(ATTR_FPS).and_then(|v| v.parse::<f64>().ok()).filter(|f| positive_finite(*f) && *f <= MAX_FPS).unwrap_or(DEFAULT_FPS);
    let file_duration = scene.duration_sec;
    if !(0.0..=MAX_DURATION_SECONDS).contains(&file_duration) {
        return Err(invalid(format!("file duration {file_duration} is not in [0, {MAX_DURATION_SECONDS}]")));
    }
    let duration = if file_duration > 0.0 { file_duration } else { 1.0 / fps };
    check_fps_duration(fps, duration)?;
    let cutoff = scene.header.cutoff;
    let cutoff = if cutoff > 0.0 && cutoff <= 1.0 { cutoff } else { DEFAULT_CUTOFF };
    let k = (-2.0 * cutoff.ln()).sqrt();

    let gs = &scene.gaussians;
    let n = gs.count();
    if n > MAX_FILE_GAUSSIANS {
        return Err(limit(format!("{n} gaussians in the file, at most {MAX_FILE_GAUSSIANS}")));
    }
    let object_ids = if ours { gs.object_id.as_deref() } else { None };
    let mut budget = MAX_TOTAL_KEYS;
    let mut segments = Vec::new();
    for i in 0..n {
        let id = match object_ids {
            Some(list) => SplatId(*list.get(i).ok_or_else(|| invalid("object_id list is shorter than the gaussians"))?),
            None => SplatId(u32::try_from(i).map_err(|_| limit("too many gaussians"))?),
        };
        if let Some(segment) = segment_of(gs, i, id, duration, fps, k, &mut budget)? {
            segments.push(segment);
        }
    }
    let tracks = chain_segments(segments);
    let mut clip = Clip::from_tracks(fps, duration, tracks)?;

    for source in scene.audio_sources.iter().take(MAX_AUDIO_TRACKS) {
        if let Some(track) = audio_track(source) {
            clip.audio.push(track);
        }
    }
    clip.validate()?;
    Ok(clip)
}

fn get<const N: usize>(values: &[f32], i: usize) -> Result<[f32; N]> {
    let start = i.checked_mul(N).ok_or_else(|| invalid("gaussian index overflow"))?;
    let end = start.checked_add(N).ok_or_else(|| invalid("gaussian index overflow"))?;
    let slice = values.get(start..end).ok_or_else(|| invalid("inconsistent gaussian arrays in the file"))?;
    let mut out = [0.0f32; N];
    out.copy_from_slice(slice);
    Ok(out)
}

fn segment_of(gs: &GaussianSet, i: usize, id: SplatId, duration: f64, fps: f64, k: f64, budget: &mut usize) -> Result<Option<Segment>> {
    let pos: [f32; 3] = get(&gs.positions, i)?;
    let scale: [f32; 3] = get(&gs.scales, i)?;
    let rot_xyzw: [f32; 4] = get(&gs.rotations, i)?;
    let color: [f32; 4] = get(&gs.colors, i)?;
    let motion: [f32; 3] = get(&gs.motions, i)?;
    let [mu]: [f32; 1] = get(&gs.mu_t, i)?;
    let [sigma]: [f32; 1] = get(&gs.sigma_t, i)?;
    let [win_lo]: [f32; 1] = get(&gs.win_lo, i)?;
    let [win_hi]: [f32; 1] = get(&gs.win_hi, i)?;
    let (mu, sigma) = (f64::from(mu), f64::from(sigma));
    if mu.is_nan() || sigma.is_nan() || win_lo.is_nan() || win_hi.is_nan() {
        return Ok(None);
    }
    let fades = sigma.is_finite();
    let half = if fades { if sigma > 0.0 { k * sigma } else { 0.0 } } else { f64::INFINITY };
    let lo = (mu - half).max(f64::from(win_lo)).max(0.0);
    let hi = (mu + half).min(f64::from(win_hi)).min(duration);
    if lo.is_nan() || hi.is_nan() || hi <= lo {
        return Ok(None);
    }
    let base = Gaussian {
        pos,
        scale,
        rot: normalize_quat([rot_xyzw[3], rot_xyzw[0], rot_xyzw[1], rot_xyzw[2]]),
        color: [color[0], color[1], color[2]],
        opacity: color[3],
    };
    let value = |t: f64| -> Option<Gaussian> {
        let dt = t - mu;
        let mut p = [0.0f32; 3];
        for ((out, x), v) in p.iter_mut().zip(pos).zip(motion) {
            *out = (f64::from(x) + f64::from(v) * dt) as f32;
        }
        let marginal = if fades { (-0.5 * (dt / sigma.max(1.0e-30)).powi(2)).exp() } else { 1.0 };
        Gaussian { pos: p, opacity: (f64::from(base.opacity) * marginal) as f32, ..base }.sanitized()
    };
    let mut times = vec![lo];
    if fades {
        // Refuse before sampling, so a huge support cannot make us loop or allocate first.
        let frames = (hi * fps).ceil() - (lo * fps).floor() + 2.0;
        if !frames.is_finite() || frames > *budget as f64 {
            return Err(limit(format!("decoding needs more than {MAX_TOTAL_KEYS} keys")));
        }
        let first = (lo * fps).floor() + 1.0;
        let mut frame = first;
        loop {
            let t = frame / fps;
            if !t.is_finite() || t >= hi {
                break;
            }
            if t > lo {
                times.push(t);
            }
            if times.len() > *budget {
                return Err(limit(format!("decoding needs more than {MAX_TOTAL_KEYS} keys")));
            }
            frame += 1.0;
        }
    }
    times.push(hi);
    if times.len() > *budget {
        return Err(limit(format!("decoding needs more than {MAX_TOTAL_KEYS} keys")));
    }
    *budget -= times.len();
    let mut keys = Vec::with_capacity(times.len());
    for t in times {
        let Some(g) = value(t) else {
            return Ok(None);
        };
        if keys.last().is_some_and(|last: &Key| last.t >= t) {
            continue;
        }
        keys.push(Key { t, g });
    }
    Ok(Some(Segment { id, lo, hi, keys }))
}

/// Join segments of one id that follow each other exactly into one span; drop segments that would
/// overlap an earlier span of the same id.
fn chain_segments(mut segments: Vec<Segment>) -> Vec<Track> {
    segments.sort_by(|a, b| a.id.cmp(&b.id).then(a.lo.total_cmp(&b.lo)));
    let mut tracks: Vec<Track> = Vec::new();
    for segment in segments {
        if let Some(last) = tracks.last_mut().filter(|t| t.id == segment.id) {
            if segment.lo < last.end {
                continue;
            }
            if segment.lo == last.end {
                if last.keys.last().is_some_and(|k| k.t >= segment.lo) {
                    last.keys.pop();
                }
                last.keys.extend(segment.keys);
                last.end = segment.hi;
                continue;
            }
        }
        tracks.push(Track { id: segment.id, keys: segment.keys, end: segment.hi });
    }
    tracks.retain(|t| t.keys.first().is_some_and(|k| k.t < t.end));
    tracks
}

fn audio_track(source: &AudioSource) -> Option<AudioTrack> {
    if source.codec != AUDIO_CODEC {
        return None;
    }
    let (samples, sample_rate) = decode_wav(&source.data).ok()?;
    let position = if source.keyframes.is_empty() {
        AudioPosition::Fixed(source.position.map(|v| v as f32))
    } else {
        AudioPosition::Keyed(source.keyframes.iter().map(|k| (k.time, k.position.map(|v| v as f32))).collect())
    };
    let gain = if source.gain.is_finite() { (source.gain as f32).clamp(0.0, crate::limits::MAX_GAIN) } else { 1.0 };
    let mut track = AudioTrack::new(source.name.clone(), samples, sample_rate, source.start_sec, gain, position).ok()?;
    track.spatial = source.spatial;
    Some(track)
}

/// Encode mono samples as a 32-bit float WAV payload.
pub fn encode_wav_f32(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(samples.len().saturating_mul(4)).unwrap_or(u32::MAX - 64);
    let mut out = Vec::with_capacity(44 + samples.len().saturating_mul(4));
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&data_len.saturating_add(36).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&sample_rate.saturating_mul(4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples.iter().take(data_len as usize / 4) {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([*s.first()?, *s.get(1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    let mut a = [0u8; 4];
    a.copy_from_slice(s);
    Some(u32::from_le_bytes(a))
}

/// Decode a WAV payload (16-bit PCM or 32-bit float, 1 to 8 channels downmixed to mono).
pub fn decode_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32)> {
    let bad = |m: &str| Error::Malformed(format!("wav: {m}"));
    if bytes.get(0..4) != Some(b"RIFF".as_slice()) || bytes.get(8..12) != Some(b"WAVE".as_slice()) {
        return Err(bad("not a RIFF/WAVE stream"));
    }
    let mut at = 12usize;
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while let (Some(id), Some(size)) = (bytes.get(at..at.saturating_add(4)), u32_at(bytes, at.saturating_add(4))) {
        let body_start = at.checked_add(8).ok_or_else(|| bad("chunk offset overflow"))?;
        let body_end = body_start.checked_add(size as usize).ok_or_else(|| bad("chunk size overflow"))?;
        let body = bytes.get(body_start..body_end).ok_or_else(|| bad("chunk runs past the end"))?;
        if id == b"fmt " {
            let tag = u16_at(body, 0).ok_or_else(|| bad("short fmt chunk"))?;
            let channels = u16_at(body, 2).ok_or_else(|| bad("short fmt chunk"))?;
            let rate = u32_at(body, 4).ok_or_else(|| bad("short fmt chunk"))?;
            let bits = u16_at(body, 14).ok_or_else(|| bad("short fmt chunk"))?;
            format = Some((tag, channels, rate, bits));
        } else if id == b"data" {
            data = Some(body);
        }
        at = body_end.checked_add((size & 1) as usize).ok_or_else(|| bad("chunk offset overflow"))?;
    }
    let (tag, channels, rate, bits) = format.ok_or_else(|| bad("no fmt chunk"))?;
    let data = data.ok_or_else(|| bad("no data chunk"))?;
    if rate == 0 || rate > MAX_SAMPLE_RATE {
        return Err(bad("unsupported sample rate"));
    }
    if channels == 0 || channels > 8 {
        return Err(bad("unsupported channel count"));
    }
    let width = match (tag, bits) {
        (1, 16) => 2usize,
        (3, 32) => 4usize,
        _ => return Err(bad("only 16-bit PCM and 32-bit float are supported")),
    };
    let frame = width * usize::from(channels);
    let frames = data.len() / frame;
    if frames > MAX_AUDIO_SAMPLES {
        return Err(limit(format!("{frames} audio frames, at most {MAX_AUDIO_SAMPLES}")));
    }
    let mut samples = Vec::with_capacity(frames);
    for chunk in data.chunks_exact(frame) {
        let mut sum = 0.0f32;
        for s in chunk.chunks_exact(width) {
            let v = match s {
                [a, b] => f32::from(i16::from_le_bytes([*a, *b])) / 32768.0,
                [a, b, c, d] => f32::from_le_bytes([*a, *b, *c, *d]),
                _ => 0.0,
            };
            sum += if v.is_finite() { v } else { 0.0 };
        }
        samples.push(sum / f32::from(channels));
    }
    Ok((samples, rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::tests::{moving_clip, splat};

    fn close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
        a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() <= tol)
    }

    #[test]
    fn round_trip_keeps_ids_motion_and_rate() {
        let clip = moving_clip();
        let bytes = save_4dgs(&clip, &SaveOptions::default()).unwrap();
        let back = load_4dgs(&bytes).unwrap();
        assert_eq!(back.fps, clip.fps);
        assert!((back.duration - clip.duration).abs() < 1e-6);
        assert_eq!(back.ids(), clip.ids());
        for t in [0.0, 0.3, 1.0, 1.7] {
            let a = clip.sample(t);
            let b = back.sample(t);
            assert_eq!(a.len(), b.len(), "at t={t}");
            for ((ia, ga), (ib, gb)) in a.iter().zip(b.iter()) {
                assert_eq!(ia, ib);
                assert!(close(ga.pos, gb.pos, 5e-3), "{:?} vs {:?} at t={t}", ga.pos, gb.pos);
                assert!(close(ga.color, gb.color, 5e-3));
                assert!((ga.opacity - gb.opacity).abs() < 5e-3);
            }
        }
    }

    #[test]
    fn round_trip_of_split_spans_and_audio() {
        let g = splat(0.5, 0.0, 0.0);
        let tracks = vec![Track { id: SplatId(7), keys: vec![Key { t: 0.0, g }], end: 0.5 }, Track { id: SplatId(7), keys: vec![Key { t: 1.0, g }], end: 2.0 }];
        let mut clip = Clip::from_tracks(24.0, 2.0, tracks).unwrap();
        let samples: Vec<f32> = (0..480).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        clip.audio.push(
            AudioTrack::new("voice", samples.clone(), 48_000, 0.25, 0.5, AudioPosition::Keyed(vec![(0.0, [1.0, 0.0, 0.0]), (2.0, [-1.0, 0.0, 0.0])])).unwrap(),
        );
        let bytes = save_4dgs(&clip, &SaveOptions { quality: Quality::Default }).unwrap();
        let back = load_4dgs(&bytes).unwrap();
        assert_eq!(back.tracks.len(), 2);
        assert!(back.sample(0.75).is_empty());
        assert_eq!(back.sample(1.5).len(), 1);
        assert_eq!(back.audio.len(), 1);
        let a = &back.audio[0];
        assert_eq!(a.sample_rate, 48_000);
        assert_eq!(a.samples, samples);
        assert!((a.gain - 0.5).abs() < 1e-6);
        assert!((a.start - 0.25).abs() < 1e-9);
        assert!(close(a.position_at(1.0), [0.0, 0.0, 0.0], 1e-5));
    }

    #[test]
    fn empty_clip_round_trips() {
        let clip = Clip::new(30.0, 1.0).unwrap();
        let back = load_4dgs(&save_4dgs(&clip, &SaveOptions::default()).unwrap()).unwrap();
        assert!(back.tracks.is_empty());
    }

    #[test]
    fn garbage_and_truncation_are_errors() {
        assert!(load_4dgs(&[]).is_err());
        assert!(load_4dgs(b"definitely not a splat file").is_err());
        let noise: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        assert!(load_4dgs(&noise).is_err());
        let bytes = save_4dgs(&moving_clip(), &SaveOptions::default()).unwrap();
        assert!(load_4dgs(&bytes[..bytes.len() / 2]).is_err());
        // Flipping bytes must never panic, whatever the outcome.
        for at in (0..bytes.len()).step_by(7) {
            let mut b = bytes.clone();
            b[at] ^= 0x5a;
            let _ = load_4dgs(&b);
        }
    }

    #[test]
    fn wav_codec_round_trips_and_refuses_garbage() {
        let s = vec![0.0, 0.5, -0.25];
        let (back, rate) = decode_wav(&encode_wav_f32(&s, 44_100)).unwrap();
        assert_eq!((back, rate), (s, 44_100));
        assert!(decode_wav(b"RIFF\0\0\0\0WAVE").is_err());
        let mut huge = encode_wav_f32(&[0.0], 8000);
        huge[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_wav(&huge).is_err());
    }
}
