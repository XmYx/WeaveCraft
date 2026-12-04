//! Mapping timeline time onto clip time, and sampling several clips in sync.

use std::collections::BTreeMap;

use crate::clip::Clip;
use crate::gaussian::{Gaussian, SplatId, positive_finite};

/// Slowest playback speed.
pub const MIN_SPEED: f64 = 0.25;
/// Fastest playback speed.
pub const MAX_SPEED: f64 = 4.0;

/// What happens when playback reaches the end of the (trimmed) clip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayMode {
    /// Start over from the beginning.
    #[default]
    Loop,
    /// Play once, then nothing.
    Once,
    /// Play forwards, then backwards, and so on.
    PingPong,
}

/// How an entry plays its clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playback {
    /// End behaviour.
    pub mode: PlayMode,
    /// Speed factor, `0.25..=4` (values outside are clamped when used, NaN plays at 1).
    pub speed: f64,
}

impl Default for Playback {
    fn default() -> Self {
        Playback { mode: PlayMode::Loop, speed: 1.0 }
    }
}

impl Playback {
    /// A playback with the speed clamped into range.
    pub fn new(mode: PlayMode, speed: f64) -> Playback {
        Playback { mode, speed: sanitize_speed(speed) }
    }

    /// The speed actually used.
    pub fn effective_speed(&self) -> f64 {
        sanitize_speed(self.speed)
    }

    /// Map `local` seconds since the entry started onto an offset into a clip section of length
    /// `len`. Returns the offset (`0..len`) and the rate at which clip time advances per local
    /// second (negative while a ping-pong plays backwards), or `None` when nothing plays.
    pub fn map(&self, local: f64, len: f64) -> Option<(f64, f64)> {
        if !local.is_finite() || local < 0.0 || !positive_finite(len) {
            return None;
        }
        let s = self.effective_speed();
        let p = local * s;
        let (offset, rate) = match self.mode {
            PlayMode::Once => {
                if p >= len {
                    return None;
                }
                (p, s)
            }
            PlayMode::Loop => (p.rem_euclid(len), s),
            PlayMode::PingPong => {
                let q = p.rem_euclid(2.0 * len);
                if q < len { (q, s) } else { (2.0 * len - q, -s) }
            }
        };
        // Keep the offset strictly inside the section: spans end exclusively.
        let offset = if offset >= len { len.next_down() } else { offset.max(0.0) };
        Some((offset, rate))
    }
}

fn sanitize_speed(speed: f64) -> f64 {
    if speed.is_nan() { 1.0 } else { speed.clamp(MIN_SPEED, MAX_SPEED) }
}

/// The section of a clip an entry plays, in clip seconds (`start..end`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trim {
    /// In point.
    pub start: f64,
    /// Out point (exclusive).
    pub end: f64,
}

impl Default for Trim {
    fn default() -> Self {
        Trim::full()
    }
}

impl Trim {
    /// The whole clip.
    pub fn full() -> Trim {
        Trim { start: 0.0, end: f64::INFINITY }
    }

    /// The trim brought inside `0..=duration`, or `None` when it selects nothing.
    pub fn resolve(&self, duration: f64) -> Option<(f64, f64)> {
        if !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        let s = if self.start.is_nan() { 0.0 } else { self.start.clamp(0.0, duration) };
        let e = if self.end.is_nan() { duration } else { self.end.clamp(0.0, duration) };
        if e > s { Some((s, e)) } else { None }
    }
}

/// Identifies a clip in a [`ClipLibrary`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClipId(pub u32);

/// The clips a timeline refers to.
pub type ClipLibrary = BTreeMap<ClipId, Clip>;

/// One clip placed on a timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineEntry {
    /// Which clip.
    pub clip: ClipId,
    /// Timeline time at which it starts.
    pub start: f64,
    /// How it plays.
    pub playback: Playback,
    /// Which section of it plays.
    pub trim: Trim,
}

impl TimelineEntry {
    /// The clip time shown at timeline time `t` and the clip-time rate per timeline second, or
    /// `None` when the entry shows nothing then.
    pub fn clip_time(&self, clip: &Clip, t: f64) -> Option<(f64, f64)> {
        let (s, e) = self.trim.resolve(clip.duration)?;
        let (offset, rate) = self.playback.map(t - self.start, e - s)?;
        let ct = s + offset;
        Some((if ct >= e { e.next_down() } else { ct }, rate))
    }
}

/// Several clips placed in time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    /// The placed clips.
    pub entries: Vec<TimelineEntry>,
}

/// What one timeline entry shows at one instant.
#[derive(Clone, Debug, PartialEq)]
pub struct EntrySample {
    /// Index into [`Timeline::entries`].
    pub entry: usize,
    /// The clip shown.
    pub clip: ClipId,
    /// The clip time shown.
    pub clip_time: f64,
    /// The splats alive then, ascending id order.
    pub splats: Vec<(SplatId, Gaussian)>,
}

impl Timeline {
    /// Sample every entry at timeline time `t`. Entries whose clip is missing from `clips`, or that
    /// show nothing at `t`, are left out. At most [`crate::limits::MAX_TIMELINE_ENTRIES`] entries
    /// are considered.
    pub fn sample(&self, clips: &ClipLibrary, t: f64) -> Vec<EntrySample> {
        self.entries
            .iter()
            .take(crate::limits::MAX_TIMELINE_ENTRIES)
            .enumerate()
            .filter_map(|(i, entry)| {
                let clip = clips.get(&entry.clip)?;
                let (ct, _) = entry.clip_time(clip, t)?;
                Some(EntrySample { entry: i, clip: entry.clip, clip_time: ct, splats: clip.sample(ct) })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::tests::moving_clip;

    #[test]
    fn ping_pong_mapping_turns_around() {
        let p = Playback::new(PlayMode::PingPong, 1.0);
        let (o, r) = p.map(0.5, 2.0).unwrap();
        assert!((o - 0.5).abs() < 1e-12 && r > 0.0);
        let (o, r) = p.map(2.5, 2.0).unwrap();
        assert!((o - 1.5).abs() < 1e-12 && r < 0.0);
        let (o, _) = p.map(4.5, 2.0).unwrap();
        assert!((o - 0.5).abs() < 1e-12);
        assert!(p.map(-1.0, 2.0).is_none());
        assert!(p.map(f64::NAN, 2.0).is_none());
    }

    #[test]
    fn loop_once_and_speed() {
        let once = Playback::new(PlayMode::Once, 2.0);
        assert!((once.map(0.5, 2.0).unwrap().0 - 1.0).abs() < 1e-12);
        assert!(once.map(1.0, 2.0).is_none());
        let fast = Playback::new(PlayMode::Loop, 100.0);
        assert_eq!(fast.speed, MAX_SPEED);
        assert!((Playback::new(PlayMode::Loop, 1.0).map(2.5, 2.0).unwrap().0 - 0.5).abs() < 1e-12);
        assert_eq!(Playback::new(PlayMode::Loop, f64::NAN).speed, 1.0);
    }

    #[test]
    fn timeline_samples_clips_in_sync() {
        let mut clips = ClipLibrary::new();
        clips.insert(ClipId(0), moving_clip());
        clips.insert(ClipId(1), moving_clip());
        let timeline = Timeline {
            entries: vec![
                TimelineEntry { clip: ClipId(0), start: 0.0, playback: Playback::default(), trim: Trim::full() },
                TimelineEntry { clip: ClipId(1), start: 1.0, playback: Playback::new(PlayMode::Once, 1.0), trim: Trim { start: 0.5, end: 1.5 } },
                TimelineEntry { clip: ClipId(9), start: 0.0, playback: Playback::default(), trim: Trim::full() },
            ],
        };
        let s = timeline.sample(&clips, 1.25);
        assert_eq!(s.len(), 2);
        assert!((s[0].clip_time - 1.25).abs() < 1e-12);
        assert!((s[1].clip_time - 0.75).abs() < 1e-12);
        assert!((s[1].splats[0].1.pos[0] - 0.75).abs() < 1e-5);
        // The once entry ends after its one-second trim.
        assert_eq!(timeline.sample(&clips, 2.25).len(), 1);
    }
}
