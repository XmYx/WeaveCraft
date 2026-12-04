//! Spatial audio stored with a clip, and a stereo mix for a listener.
//!
//! Each [`AudioTrack`] is mono PCM placed in clip time, with a fixed or keyed position. Mixing
//! follows each timeline entry's playback mapping: clip time is derived per output sample, so a
//! speed change resamples (linear interpolation), backwards play reads the samples backwards, and
//! outside the entry's clip section the track is silent. Spatial tracks get inverse-distance
//! attenuation (reference distance 1) and equal-power panning; the listener's up is +Y.

use crate::error::{Error, Result, invalid, limit};
use crate::gaussian::{cross3, dot3, len3, lerp3, positive_finite, scale3, sub3};
use crate::limits::{MAX_AUDIO_KEYS, MAX_AUDIO_SAMPLES, MAX_GAIN, MAX_MIX_FRAMES, MAX_SAMPLE_RATE};
use crate::playback::{ClipLibrary, Timeline};

/// Where an audio source is.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioPosition {
    /// Always here.
    Fixed([f32; 3]),
    /// Keyed in clip time (strictly increasing times), linearly interpolated, clamped at the ends.
    Keyed(Vec<(f64, [f32; 3])>),
}

/// One mono audio track of a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioTrack {
    /// Display name.
    pub name: String,
    /// Mono samples, nominally `-1..=1`.
    pub samples: Vec<f32>,
    /// Samples per second.
    pub sample_rate: u32,
    /// Clip time of the first sample.
    pub start: f64,
    /// Linear gain, `0..=MAX_GAIN`.
    pub gain: f32,
    /// Source position.
    pub position: AudioPosition,
    /// When false the track is mixed centred without distance attenuation.
    pub spatial: bool,
}

impl AudioTrack {
    /// A spatial track, validated; non-finite samples become silence.
    pub fn new(name: impl Into<String>, mut samples: Vec<f32>, sample_rate: u32, start: f64, gain: f32, position: AudioPosition) -> Result<AudioTrack> {
        for s in &mut samples {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let track = AudioTrack { name: name.into(), samples, sample_rate, start, gain, position, spatial: true };
        track.validate()?;
        Ok(track)
    }

    /// Length in seconds.
    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 { 0.0 } else { self.samples.len() as f64 / f64::from(self.sample_rate) }
    }

    /// Check sizes, rate, timing, gain and positions.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate == 0 || self.sample_rate > MAX_SAMPLE_RATE {
            return Err(invalid(format!("audio sample rate {} is not in 1..={MAX_SAMPLE_RATE}", self.sample_rate)));
        }
        if self.samples.len() > MAX_AUDIO_SAMPLES {
            return Err(limit(format!("{} audio samples, at most {MAX_AUDIO_SAMPLES}", self.samples.len())));
        }
        if !self.samples.iter().all(|s| s.is_finite()) {
            return Err(invalid("audio samples must be finite"));
        }
        if !self.start.is_finite() {
            return Err(invalid("audio start time must be finite"));
        }
        if !self.gain.is_finite() || !(0.0..=MAX_GAIN).contains(&self.gain) {
            return Err(invalid(format!("audio gain {} is not in 0..={MAX_GAIN}", self.gain)));
        }
        match &self.position {
            AudioPosition::Fixed(p) => {
                if !p.iter().all(|v| v.is_finite()) {
                    return Err(invalid("audio position must be finite"));
                }
            }
            AudioPosition::Keyed(keys) => {
                if keys.len() > MAX_AUDIO_KEYS {
                    return Err(limit(format!("{} audio position keys, at most {MAX_AUDIO_KEYS}", keys.len())));
                }
                let mut last = f64::NEG_INFINITY;
                for (t, p) in keys {
                    if !t.is_finite() || *t <= last || !p.iter().all(|v| v.is_finite()) {
                        return Err(invalid("audio position keys must be finite at strictly increasing times"));
                    }
                    last = *t;
                }
            }
        }
        Ok(())
    }

    /// The source position at clip time `t`.
    pub fn position_at(&self, t: f64) -> [f32; 3] {
        match &self.position {
            AudioPosition::Fixed(p) => *p,
            AudioPosition::Keyed(keys) => {
                let idx = keys.partition_point(|(kt, _)| *kt <= t);
                let Some(first) = keys.first() else {
                    return [0.0; 3];
                };
                if idx == 0 {
                    return first.1;
                }
                let Some(a) = keys.get(idx - 1) else {
                    return first.1;
                };
                let Some(b) = keys.get(idx) else {
                    return a.1;
                };
                let span = b.0 - a.0;
                if !positive_finite(span) {
                    return a.1;
                }
                lerp3(a.1, b.1, ((t - a.0) / span).clamp(0.0, 1.0) as f32)
            }
        }
    }

    /// The (linearly interpolated) sample at clip time `t`; silence outside the track.
    pub fn sample_at(&self, t: f64) -> f32 {
        let pos = (t - self.start) * f64::from(self.sample_rate);
        if !pos.is_finite() || pos < 0.0 {
            return 0.0;
        }
        let i = pos.floor();
        let frac = (pos - i) as f32;
        let i = i as usize;
        let Some(a) = self.samples.get(i) else {
            return 0.0;
        };
        let b = self.samples.get(i.saturating_add(1)).copied().unwrap_or(0.0);
        a + (b - a) * frac
    }
}

/// Left and right gains for a source at `src` heard from `listener` with unit `right` vector.
pub(crate) fn spatial_gains(src: [f32; 3], listener: [f32; 3], right: [f32; 3]) -> (f32, f32) {
    let d = sub3(src, listener);
    let dist = len3(d);
    let attenuation = 1.0 / dist.max(1.0);
    let pan = if dist > 1.0e-6 { (dot3(d, right) / dist).clamp(-1.0, 1.0) } else { 0.0 };
    let theta = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    (theta.cos() * attenuation, theta.sin() * attenuation)
}

/// The listener's right vector for a forward vector (up is +Y); +X when forward is degenerate.
pub(crate) fn right_vector(forward: [f32; 3]) -> [f32; 3] {
    let r = cross3(forward, [0.0, 1.0, 0.0]);
    let n = len3(r);
    if n.is_finite() && n > 1.0e-6 { scale3(r, 1.0 / n) } else { [1.0, 0.0, 0.0] }
}

impl Timeline {
    /// Render the stereo mix heard at `listener_pos` facing `listener_forward`, for the block of
    /// `out.len()` frames starting at `timeline_time`. `out` is overwritten.
    pub fn mix(
        &self,
        clips: &ClipLibrary,
        listener_pos: [f32; 3],
        listener_forward: [f32; 3],
        timeline_time: f64,
        out: &mut [[f32; 2]],
        sample_rate: u32,
    ) -> Result<()> {
        if sample_rate == 0 || sample_rate > MAX_SAMPLE_RATE {
            return Err(invalid(format!("output sample rate {sample_rate} is not in 1..={MAX_SAMPLE_RATE}")));
        }
        if out.len() > MAX_MIX_FRAMES {
            return Err(Error::Limit(format!("{} output frames, at most {MAX_MIX_FRAMES}", out.len())));
        }
        if !timeline_time.is_finite() || !listener_pos.iter().chain(listener_forward.iter()).all(|v| v.is_finite()) {
            return Err(invalid("listener and time must be finite"));
        }
        for frame in out.iter_mut() {
            *frame = [0.0, 0.0];
        }
        let right = right_vector(listener_forward);
        let centre = std::f32::consts::FRAC_1_SQRT_2;
        let dt = 1.0 / f64::from(sample_rate);
        for entry in self.entries.iter().take(crate::limits::MAX_TIMELINE_ENTRIES) {
            let Some(clip) = clips.get(&entry.clip) else {
                continue;
            };
            if clip.audio.is_empty() {
                continue;
            }
            for (i, frame) in out.iter_mut().enumerate() {
                let t = timeline_time + i as f64 * dt;
                let Some((ct, _rate)) = entry.clip_time(clip, t) else {
                    continue;
                };
                for track in &clip.audio {
                    let v = track.sample_at(ct) * track.gain;
                    if v == 0.0 {
                        continue;
                    }
                    let (l, r) = if track.spatial { spatial_gains(track.position_at(ct), listener_pos, right) } else { (centre, centre) };
                    frame[0] += v * l;
                    frame[1] += v * r;
                }
            }
        }
        for frame in out.iter_mut() {
            for v in frame.iter_mut() {
                if !v.is_finite() {
                    *v = 0.0;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::Clip;
    use crate::playback::{ClipId, PlayMode, Playback, TimelineEntry, Trim};

    fn tone_clip(position: [f32; 3]) -> ClipLibrary {
        let sr = 1000u32;
        let samples: Vec<f32> = (0..2000).map(|i| ((i as f32) * 0.3).sin() * 0.5).collect();
        let mut clip = Clip::new(10.0, 2.0).unwrap();
        clip.audio.push(AudioTrack::new("tone", samples, sr, 0.0, 1.0, AudioPosition::Fixed(position)).unwrap());
        let mut lib = ClipLibrary::new();
        lib.insert(ClipId(0), clip);
        lib
    }

    fn timeline(playback: Playback, start: f64) -> Timeline {
        Timeline { entries: vec![TimelineEntry { clip: ClipId(0), start, playback, trim: Trim::full() }] }
    }

    fn energy(out: &[[f32; 2]]) -> (f32, f32) {
        out.iter().fold((0.0, 0.0), |(l, r), f| (l + f[0] * f[0], r + f[1] * f[1]))
    }

    #[test]
    fn source_on_the_left_pans_left() {
        let lib = tone_clip([-5.0, 0.0, 0.0]);
        let mut out = vec![[0.0f32; 2]; 256];
        timeline(Playback::default(), 0.0).mix(&lib, [0.0; 3], [0.0, 0.0, -1.0], 0.1, &mut out, 1000).unwrap();
        let (l, r) = energy(&out);
        assert!(l > 0.0);
        assert!(l > 100.0 * r, "left {l} right {r}");
        // Facing the other way puts it on the right.
        timeline(Playback::default(), 0.0).mix(&lib, [0.0; 3], [0.0, 0.0, 1.0], 0.1, &mut out, 1000).unwrap();
        let (l, r) = energy(&out);
        assert!(r > 100.0 * l);
    }

    #[test]
    fn farther_is_quieter_and_outside_is_silent() {
        let near = tone_clip([0.0, 0.0, -1.0]);
        let far = tone_clip([0.0, 0.0, -10.0]);
        let mut a = vec![[0.0f32; 2]; 128];
        let mut b = vec![[0.0f32; 2]; 128];
        let tl = timeline(Playback::new(PlayMode::Once, 1.0), 0.0);
        tl.mix(&near, [0.0; 3], [0.0, 0.0, -1.0], 0.2, &mut a, 1000).unwrap();
        tl.mix(&far, [0.0; 3], [0.0, 0.0, -1.0], 0.2, &mut b, 1000).unwrap();
        assert!(energy(&a).0 > 50.0 * energy(&b).0);
        // Before the entry starts and after a once-entry ends: silence.
        let late = timeline(Playback::new(PlayMode::Once, 1.0), 5.0);
        late.mix(&near, [0.0; 3], [0.0, 0.0, -1.0], 0.2, &mut a, 1000).unwrap();
        assert_eq!(energy(&a), (0.0, 0.0));
        tl.mix(&near, [0.0; 3], [0.0, 0.0, -1.0], 3.0, &mut a, 1000).unwrap();
        assert_eq!(energy(&a), (0.0, 0.0));
    }

    #[test]
    fn speed_resamples_and_ping_pong_plays_backwards() {
        let samples: Vec<f32> = (0..2000).map(|i| i as f32 / 2000.0).collect();
        let mut clip = Clip::new(10.0, 2.0).unwrap();
        let mut track = AudioTrack::new("ramp", samples, 1000, 0.0, 1.0, AudioPosition::Fixed([0.0; 3])).unwrap();
        track.spatial = false;
        clip.audio.push(track);
        let mut lib = ClipLibrary::new();
        lib.insert(ClipId(0), clip);
        let mut out = vec![[0.0f32; 2]; 4];
        // Double speed: 0.5 s of timeline reads clip time 1.0.
        timeline(Playback::new(PlayMode::Loop, 2.0), 0.0).mix(&lib, [0.0; 3], [0.0, 0.0, -1.0], 0.5, &mut out, 1000).unwrap();
        let c = std::f32::consts::FRAC_1_SQRT_2;
        assert!((out[0][0] - 0.5 * c).abs() < 1e-3);
        assert!(out[1][0] > out[0][0]);
        // Ping-pong on the way back reads a falling ramp.
        timeline(Playback::new(PlayMode::PingPong, 1.0), 0.0).mix(&lib, [0.0; 3], [0.0, 0.0, -1.0], 2.5, &mut out, 1000).unwrap();
        assert!((out[0][0] - 0.75 * c).abs() < 1e-3);
        assert!(out[1][0] < out[0][0]);
    }

    #[test]
    fn hostile_audio_is_refused() {
        assert!(AudioTrack::new("x", vec![0.0], 0, 0.0, 1.0, AudioPosition::Fixed([0.0; 3])).is_err());
        assert!(AudioTrack::new("x", vec![0.0], 48_000, f64::NAN, 1.0, AudioPosition::Fixed([0.0; 3])).is_err());
        assert!(AudioTrack::new("x", vec![0.0], 48_000, 0.0, f32::NAN, AudioPosition::Fixed([0.0; 3])).is_err());
        assert!(AudioTrack::new("x", vec![0.0], 48_000, 0.0, 1.0, AudioPosition::Keyed(vec![(1.0, [0.0; 3]), (0.5, [0.0; 3])])).is_err());
        let t = AudioTrack::new("x", vec![f32::NAN, 1.0], 48_000, 0.0, 1.0, AudioPosition::Fixed([0.0; 3])).unwrap();
        assert_eq!(t.samples[0], 0.0);
        let lib = tone_clip([0.0; 3]);
        let mut out = vec![[0.0f32; 2]; 4];
        assert!(timeline(Playback::default(), 0.0).mix(&lib, [f32::NAN; 3], [0.0, 0.0, -1.0], 0.0, &mut out, 1000).is_err());
        assert!(timeline(Playback::default(), 0.0).mix(&lib, [0.0; 3], [0.0, 0.0, -1.0], 0.0, &mut out, 0).is_err());
    }
}
