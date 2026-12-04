//! A 4D clip: splats with stable ids, keyed over time.
//!
//! A [`Track`] is one contiguous life span of one splat: keys at strictly increasing times and an
//! exclusive end. Between keys every attribute is interpolated linearly (rotations by normalized
//! lerp); after the last key the splat holds its last value until `end`. One id may own several
//! spans as long as they do not overlap, which is how "delete only within a range" and the
//! section stitching of `simplify` are represented without breaking id continuity.

use std::collections::BTreeSet;

use crate::audio::AudioTrack;
use crate::error::{Result, invalid, limit};
use crate::gaussian::{Gaussian, SplatId, positive_finite};
use crate::limits::{MAX_AUDIO_TRACKS, MAX_DURATION_SECONDS, MAX_FPS, MAX_FRAMES, MAX_SPLATS_PER_FRAME, MAX_TOTAL_KEYS, MAX_TRACKS};

/// One keyed value of a splat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// Clip time in seconds.
    pub t: f64,
    /// The splat at that time.
    pub g: Gaussian,
}

/// One contiguous life span of one splat.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// The splat this span belongs to.
    pub id: SplatId,
    /// Keys at strictly increasing times; never empty in a valid track.
    pub keys: Vec<Key>,
    /// Exclusive end of the span; at least the last key's time and greater than the first.
    pub end: f64,
}

impl Track {
    /// The first key's time (the span is alive from here), or `+inf` for an empty track.
    pub fn start(&self) -> f64 {
        self.keys.first().map_or(f64::INFINITY, |k| k.t)
    }

    /// Whether the span is alive at `t` (`start <= t < end`).
    pub fn alive_at(&self, t: f64) -> bool {
        t >= self.start() && t < self.end
    }

    /// The interpolated value at `t`, or `None` when the span is not alive then.
    pub fn value_at(&self, t: f64) -> Option<Gaussian> {
        if self.alive_at(t) { self.value_clamped(t) } else { None }
    }

    /// The interpolated value at `t`, clamped to the first and last keys. `None` only for an
    /// empty track or a NaN time.
    pub fn value_clamped(&self, t: f64) -> Option<Gaussian> {
        if t.is_nan() {
            return None;
        }
        let first = self.keys.first()?;
        let idx = self.keys.partition_point(|k| k.t <= t);
        if idx == 0 {
            return Some(first.g);
        }
        let a = self.keys.get(idx - 1)?;
        let Some(b) = self.keys.get(idx) else {
            return Some(a.g);
        };
        let span = b.t - a.t;
        if !positive_finite(span) {
            return Some(a.g);
        }
        let u = ((t - a.t) / span).clamp(0.0, 1.0) as f32;
        Some(a.g.lerp(&b.g, u))
    }

    /// The part of this span inside `[lo, hi)`, with interpolated keys at the cut points; `None`
    /// when nothing of it lies inside.
    pub fn slice(&self, lo: f64, hi: f64) -> Option<Track> {
        let s = lo.max(self.start());
        let e = hi.min(self.end);
        if s.is_nan() || e.is_nan() || e <= s {
            return None;
        }
        let mut keys = Vec::new();
        keys.push(Key { t: s, g: self.value_clamped(s)? });
        keys.extend(self.keys.iter().filter(|k| k.t > s && k.t < e).copied());
        if self.keys.iter().any(|k| k.t >= e) {
            keys.push(Key { t: e, g: self.value_clamped(e)? });
        }
        Some(Track { id: self.id, keys, end: e })
    }

    /// The same span with every key's splat passed through `f`.
    pub fn map_values(&self, f: impl Fn(&Gaussian) -> Gaussian) -> Track {
        Track { id: self.id, keys: self.keys.iter().map(|k| Key { t: k.t, g: f(&k.g) }).collect(), end: self.end }
    }

    fn check(&self) -> Result<()> {
        let Some(first) = self.keys.first() else {
            return Err(invalid(format!("track {} has no keys", self.id.0)));
        };
        if !first.t.is_finite() || !self.end.is_finite() || self.end <= first.t {
            return Err(invalid(format!("track {} has an empty or non-finite life span", self.id.0)));
        }
        let mut last = f64::NEG_INFINITY;
        for key in &self.keys {
            if !key.t.is_finite() || key.t <= last {
                return Err(invalid(format!("track {} keys are not at strictly increasing finite times", self.id.0)));
            }
            if !key.g.is_valid() {
                return Err(invalid(format!("track {} has a key outside the legal value domain at t={}", self.id.0, key.t)));
            }
            last = key.t;
        }
        if last > self.end {
            return Err(invalid(format!("track {} has a key after its end", self.id.0)));
        }
        Ok(())
    }
}

/// A 4D splat clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// Nominal frame rate (used to place sampled keys and for frame-based UIs).
    pub fps: f64,
    /// Length in seconds; clip time runs over `0..duration`.
    pub duration: f64,
    /// Life spans, sorted by `(id, start)` in a valid clip.
    pub tracks: Vec<Track>,
    /// Audio stored with the clip, timed in clip time.
    pub audio: Vec<AudioTrack>,
}

impl Clip {
    /// An empty clip.
    pub fn new(fps: f64, duration: f64) -> Result<Clip> {
        check_fps_duration(fps, duration)?;
        Ok(Clip { fps, duration, tracks: Vec::new(), audio: Vec::new() })
    }

    /// A clip from spans; validates them and sorts by `(id, start)`.
    pub fn from_tracks(fps: f64, duration: f64, mut tracks: Vec<Track>) -> Result<Clip> {
        tracks.sort_by(|a, b| a.id.cmp(&b.id).then(a.start().total_cmp(&b.start())));
        let clip = Clip { fps, duration, tracks, audio: Vec::new() };
        clip.validate()?;
        Ok(clip)
    }

    /// A frame-sequence clip: frame `k` is shown over `[k / fps, (k + 1) / fps)` and every splat of
    /// every frame gets its own id (no correspondence between frames; see [`crate::build_clip`]
    /// for tracking). Splats whose centre is not finite are dropped; other fields are sanitized.
    pub fn from_frames(frames: &[Vec<Gaussian>], fps: f64) -> Result<Clip> {
        check_frames(frames)?;
        let duration = frames.len() as f64 / fps;
        check_fps_duration(fps, duration)?;
        let dt = 1.0 / fps;
        let mut tracks = Vec::new();
        let mut next = 0u32;
        for (k, frame) in frames.iter().enumerate() {
            let t = k as f64 * dt;
            for g in frame.iter().filter_map(Gaussian::sanitized) {
                tracks.push(Track { id: SplatId(next), keys: vec![Key { t, g }], end: t + dt });
                next = next.checked_add(1).ok_or_else(|| limit("more splats than ids"))?;
            }
        }
        Clip::from_tracks(fps, duration, tracks)
    }

    /// Every splat alive at clip time `t`, interpolated, in ascending id order.
    pub fn sample(&self, t: f64) -> Vec<(SplatId, Gaussian)> {
        if !t.is_finite() {
            return Vec::new();
        }
        self.tracks.iter().filter_map(|tr| tr.value_at(t).map(|g| (tr.id, g))).collect()
    }

    /// The number of whole frames at the nominal rate.
    pub fn frame_count(&self) -> usize {
        let n = (self.duration * self.fps).round();
        if n.is_finite() && n > 0.0 { n as usize } else { 0 }
    }

    /// Every id that appears in the clip.
    pub fn ids(&self) -> BTreeSet<SplatId> {
        self.tracks.iter().map(|t| t.id).collect()
    }

    /// One past the largest id in use (the next free id).
    pub fn next_id(&self) -> Option<SplatId> {
        match self.tracks.iter().map(|t| t.id.0).max() {
            None => Some(SplatId(0)),
            Some(m) => m.checked_add(1).map(SplatId),
        }
    }

    /// Total number of keys over all spans.
    pub fn key_count(&self) -> usize {
        self.tracks.iter().map(|t| t.keys.len()).sum()
    }

    /// Check every invariant: rate and duration in range, spans well formed and sorted, no two
    /// spans of one id overlapping, sizes within [`crate::limits`], audio well formed.
    pub fn validate(&self) -> Result<()> {
        check_fps_duration(self.fps, self.duration)?;
        if self.tracks.len() > MAX_TRACKS {
            return Err(limit(format!("{} track spans, at most {MAX_TRACKS}", self.tracks.len())));
        }
        if self.key_count() > MAX_TOTAL_KEYS {
            return Err(limit(format!("{} keys, at most {MAX_TOTAL_KEYS}", self.key_count())));
        }
        let mut previous: Option<&Track> = None;
        for track in &self.tracks {
            track.check()?;
            if let Some(p) = previous {
                if p.id > track.id || (p.id == track.id && p.start() > track.start()) {
                    return Err(invalid("tracks are not sorted by (id, start)"));
                }
                if p.id == track.id && p.end > track.start() {
                    return Err(invalid(format!("two spans of splat {} overlap", track.id.0)));
                }
            }
            previous = Some(track);
        }
        if self.audio.len() > MAX_AUDIO_TRACKS {
            return Err(limit(format!("{} audio tracks, at most {MAX_AUDIO_TRACKS}", self.audio.len())));
        }
        for track in &self.audio {
            track.validate()?;
        }
        Ok(())
    }
}

pub(crate) fn check_fps_duration(fps: f64, duration: f64) -> Result<()> {
    if !positive_finite(fps) || fps > MAX_FPS {
        return Err(invalid(format!("frame rate {fps} is not in (0, {MAX_FPS}]")));
    }
    if !(0.0..=MAX_DURATION_SECONDS).contains(&duration) {
        return Err(invalid(format!("duration {duration} is not in [0, {MAX_DURATION_SECONDS}]")));
    }
    Ok(())
}

pub(crate) fn check_frames(frames: &[Vec<Gaussian>]) -> Result<()> {
    if frames.len() > MAX_FRAMES {
        return Err(limit(format!("{} frames, at most {MAX_FRAMES}", frames.len())));
    }
    let mut total = 0usize;
    for (k, frame) in frames.iter().enumerate() {
        if frame.len() > MAX_SPLATS_PER_FRAME {
            return Err(limit(format!("frame {k} has {} splats, at most {MAX_SPLATS_PER_FRAME}", frame.len())));
        }
        total = total.saturating_add(frame.len());
    }
    if total > MAX_TOTAL_KEYS {
        return Err(limit(format!("{total} splats over all frames, at most {MAX_TOTAL_KEYS}")));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn splat(x: f32, y: f32, z: f32) -> Gaussian {
        Gaussian { pos: [x, y, z], scale: [0.05; 3], color: [0.8, 0.4, 0.2], ..Gaussian::default() }
    }

    pub(crate) fn moving_clip() -> Clip {
        // Two splats moving along +x over two seconds.
        let tracks = vec![
            Track { id: SplatId(1), keys: vec![Key { t: 0.0, g: splat(0.0, 0.0, 0.0) }, Key { t: 2.0, g: splat(2.0, 0.0, 0.0) }], end: 2.0 },
            Track { id: SplatId(2), keys: vec![Key { t: 0.0, g: splat(0.0, 1.0, 0.0) }, Key { t: 2.0, g: splat(1.0, 1.0, 0.0) }], end: 2.0 },
        ];
        Clip::from_tracks(10.0, 2.0, tracks).unwrap()
    }

    #[test]
    fn sampling_interpolates_between_keys() {
        let clip = moving_clip();
        let s = clip.sample(0.5);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].0, SplatId(1));
        assert!((s[0].1.pos[0] - 0.5).abs() < 1e-6);
        assert!((s[1].1.pos[0] - 0.25).abs() < 1e-6);
        assert!(clip.sample(2.0).is_empty());
        assert!(clip.sample(f64::NAN).is_empty());
    }

    #[test]
    fn frame_sequence_steps_between_frames() {
        let frames = vec![vec![splat(0.0, 0.0, 0.0)], vec![splat(1.0, 0.0, 0.0), splat(2.0, 0.0, 0.0)], vec![]];
        let clip = Clip::from_frames(&frames, 10.0).unwrap();
        assert_eq!(clip.frame_count(), 3);
        assert_eq!(clip.sample(0.05).len(), 1);
        assert_eq!(clip.sample(0.15).len(), 2);
        assert!(clip.sample(0.25).is_empty());
    }

    #[test]
    fn hostile_frames_are_refused_or_sanitized() {
        let frames = vec![vec![Gaussian { pos: [f32::NAN, 0.0, 0.0], ..Gaussian::default() }, splat(0.0, 0.0, 0.0)]];
        let clip = Clip::from_frames(&frames, 30.0).unwrap();
        assert_eq!(clip.tracks.len(), 1);
        assert!(Clip::from_frames(&[], 30.0).unwrap().tracks.is_empty());
        assert!(Clip::from_frames(&frames, f64::NAN).is_err());
        assert!(Clip::from_frames(&frames, 0.0).is_err());
        assert!(Clip::from_frames(&frames, 1.0e9).is_err());
        let too_many = vec![Vec::new(); MAX_FRAMES + 1];
        assert!(Clip::from_frames(&too_many, 30.0).is_err());
    }

    #[test]
    fn overlapping_spans_of_one_id_are_refused() {
        let a = Track { id: SplatId(0), keys: vec![Key { t: 0.0, g: splat(0.0, 0.0, 0.0) }], end: 1.0 };
        let b = Track { id: SplatId(0), keys: vec![Key { t: 0.5, g: splat(0.0, 0.0, 0.0) }], end: 1.5 };
        assert!(Clip::from_tracks(10.0, 2.0, vec![a, b]).is_err());
    }

    #[test]
    fn slice_keeps_values_at_cut_points() {
        let clip = moving_clip();
        let t = clip.tracks[0].slice(0.5, 1.5).unwrap();
        assert_eq!(t.keys.len(), 2);
        assert!((t.keys[0].g.pos[0] - 0.5).abs() < 1e-6);
        assert!((t.keys[1].g.pos[0] - 1.5).abs() < 1e-6);
        assert_eq!(t.end, 1.5);
        assert!(clip.tracks[0].slice(3.0, 4.0).is_none());
    }
}
