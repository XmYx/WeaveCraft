//! The Track workspace's footage bin and chain.
//!
//! The **bin** lists the footage a shot uses: folders of numbered pictures, `####` names and
//! movies, each with what was read from it when it was added (frame count, rate and size) and the
//! camera it was shot with. The **chain** plays clips of the bin one after the other as one
//! sequence; each entry names a clip with its own in and out frames, so a clip can be used more
//! than once or trimmed. An entry either starts a new shot (trackers start over there) or
//! continues the one before it (a take split into several files).
//!
//! Clips with the same camera number must have the same picture size: they are one camera to the
//! solver. Clips from another camera or lens get their own number, and the solver gives each
//! number its own lens. [`Footage::problems`] names every clip that breaks the rule.
//!
//! Everything here is plain data with bounds; a file or an agent may ask for more and gets the
//! first part ([`Footage::sanitized`]).

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

/// Clips in one bin.
pub const MAX_CLIPS: usize = 256;
/// Entries in one chain.
pub const MAX_CHAIN: usize = 1024;
/// Frames in one clip (the most an image sequence lists).
pub const MAX_CLIP_FRAMES: u32 = 100_000;
/// Frames in the whole chain.
pub const MAX_CHAIN_FRAMES: u64 = 1_000_000;
/// Camera numbers: 0 to `MAX_CAMERAS - 1`.
pub const MAX_CAMERAS: u32 = 16;
/// The longest path kept.
pub const MAX_PATH: usize = 4096;
/// The largest picture side recorded.
pub const MAX_SIDE: u32 = 65_536;

/// What a clip is read from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    /// A folder of numbered pictures, or a name with `#` for the number.
    #[default]
    Sequence,
    /// A movie file.
    Movie,
}

/// One piece of footage in the bin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FootageClip {
    /// Unique in the bin; chain entries name clips by it.
    pub name: String,
    /// The folder, `####` name or movie file.
    pub path: String,
    #[serde(default)]
    pub kind: ClipKind,
    /// The frames found when it was added.
    #[serde(default)]
    pub frames: u32,
    /// Its own frame rate.
    #[serde(default = "default_fps")]
    pub fps: f64,
    /// The picture size of its first frame (0 when it was not read).
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// The camera (and lens) it was shot with; clips with one number share one solved lens.
    #[serde(default)]
    pub camera: u32,
}

fn default_fps() -> f64 {
    24.0
}

/// One clip in the chain, from frame `start` to frame `end` of the clip (both included).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainEntry {
    /// The bin clip's name.
    pub clip: String,
    /// The in frame (0 is the clip's first).
    #[serde(default)]
    pub start: u32,
    /// The out frame, included; past the clip's end means its last frame.
    #[serde(default = "last")]
    pub end: u32,
    /// Continues the shot before it, so trackers carry on instead of starting over.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continues: bool,
}

fn last() -> u32 {
    u32::MAX
}

/// One stretch of the chain, resolved against the bin: what plays and where.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub name: String,
    pub path: String,
    pub kind: ClipKind,
    /// The clip frames played: `start..=end`.
    pub start: u32,
    pub end: u32,
    /// The chain frame this segment begins on.
    pub at: u64,
    pub camera: u32,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Trackers start over on its first frame.
    pub cut: bool,
}

impl Segment {
    /// Frames it plays (never zero).
    pub fn frames(&self) -> u64 {
        u64::from(self.end.saturating_sub(self.start)) + 1
    }
}

/// Where a chain frame comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Located {
    /// The segment (chain entry that resolved).
    pub entry: usize,
    /// The frame of that entry's clip.
    pub frame: u32,
    /// The first frame of a new shot.
    pub cut: bool,
}

/// The bin and the chain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Footage {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<FootageClip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<ChainEntry>,
}

/// A clip's name made usable: cleaned, never empty.
pub fn clip_name(name: &str) -> String {
    let n = clean_name(name.trim());
    if n.trim().is_empty() { "Clip".into() } else { n }
}

impl Footage {
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty() && self.chain.is_empty()
    }

    pub fn clip(&self, name: &str) -> Option<&FootageClip> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// `base` if no clip has that name, else `base 2`, `base 3`, …
    pub fn unique_name(&self, base: &str) -> String {
        let base = clip_name(base);
        if self.clip(&base).is_none() {
            return base;
        }
        (2..=MAX_CLIPS + 1).map(|n| format!("{base} {n}")).find(|n| self.clip(n).is_none()).unwrap_or(base)
    }

    /// The chain resolved against the bin, in order. Entries naming no clip, or a clip with no
    /// frames, are left out; in and out frames are held inside the clip; the whole stays within
    /// [`MAX_CHAIN_FRAMES`].
    pub fn segments(&self) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        let mut at = 0u64;
        for e in &self.chain {
            let Some(c) = self.clip(&e.clip) else { continue };
            if c.frames == 0 {
                continue;
            }
            let room = MAX_CHAIN_FRAMES.saturating_sub(at);
            if room == 0 {
                break;
            }
            let last = c.frames - 1;
            let start = e.start.min(last);
            let end = e.end.clamp(start, last);
            let mut s = Segment {
                name: c.name.clone(),
                path: c.path.clone(),
                kind: c.kind,
                start,
                end,
                at,
                camera: c.camera,
                width: c.width,
                height: c.height,
                fps: c.fps,
                cut: !e.continues || out.is_empty(),
            };
            if s.frames() > room {
                s.end = s.start.saturating_add(u32::try_from(room - 1).unwrap_or(0));
            }
            at += s.frames();
            out.push(s);
        }
        out
    }

    /// Frames in the whole chain.
    pub fn len(&self) -> u64 {
        self.segments().iter().map(Segment::frames).sum()
    }

    /// Where chain frame `frame` comes from, or `None` past the end.
    pub fn locate(segments: &[Segment], frame: u64) -> Option<Located> {
        let k = segments.partition_point(|s| s.at + s.frames() <= frame);
        let s = segments.get(k)?;
        let off = frame.checked_sub(s.at)?;
        Some(Located { entry: k, frame: s.start.checked_add(u32::try_from(off).ok()?)?, cut: s.cut && off == 0 })
    }

    /// What stops the chain from solving as it is, in words for the user: clips of one camera
    /// with different picture sizes, or chain entries that name no clip.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.chain {
            let p = match self.clip(&e.clip) {
                None => format!("the chain names “{}”, which is not in the bin", e.clip),
                Some(c) if c.frames == 0 => format!("“{}” has no frames", c.name),
                _ => continue,
            };
            if !out.contains(&p) {
                out.push(p);
            }
        }
        let mut first: Vec<(u32, &FootageClip)> = Vec::new();
        for s in self.segments() {
            let Some(c) = self.clip(&s.name) else { continue };
            if c.width == 0 || c.height == 0 {
                continue;
            }
            match first.iter().find(|(cam, _)| *cam == c.camera) {
                None => first.push((c.camera, c)),
                Some((_, f)) if (f.width, f.height) != (c.width, c.height) => {
                    let p = format!(
                        "“{}” is {}×{} but camera {} began at {}×{} with “{}”: give “{}” its own camera",
                        c.name,
                        c.width,
                        c.height,
                        c.camera + 1,
                        f.width,
                        f.height,
                        f.name,
                        c.name
                    );
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
                Some(_) => {}
            }
        }
        out
    }

    /// Every part held to its bounds: names cleaned and unique (the first stays), numbers in
    /// range, paths cut, chain entries without a name dropped.
    pub fn sanitized(mut self) -> Footage {
        let mut clips: Vec<FootageClip> = Vec::new();
        for c in std::mem::take(&mut self.clips).into_iter().take(MAX_CLIPS * 4) {
            let c = c.sanitized();
            if !c.path.is_empty() && !clips.iter().any(|k| k.name == c.name) && clips.len() < MAX_CLIPS {
                clips.push(c);
            }
        }
        self.clips = clips;
        self.chain.truncate(MAX_CHAIN);
        for e in &mut self.chain {
            e.clip = clean_name(&e.clip);
            if e.end < e.start {
                std::mem::swap(&mut e.start, &mut e.end);
            }
        }
        self.chain.retain(|e| !e.clip.is_empty());
        self
    }
}

impl FootageClip {
    /// The clip held to its bounds.
    pub fn sanitized(mut self) -> FootageClip {
        self.name = clip_name(&self.name);
        self.path = self.path.chars().filter(|c| !c.is_control()).take(MAX_PATH).collect::<String>().trim().to_string();
        self.frames = self.frames.min(MAX_CLIP_FRAMES);
        self.fps = if self.fps.is_finite() { self.fps.clamp(1.0, 240.0) } else { 24.0 };
        self.width = self.width.min(MAX_SIDE);
        self.height = self.height.min(MAX_SIDE);
        self.camera = self.camera.min(MAX_CAMERAS - 1);
        self
    }

    /// The clip's length in seconds at its own rate.
    pub fn seconds(&self) -> f64 {
        f64::from(self.frames) / self.fps.max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, frames: u32, w: u32, camera: u32) -> FootageClip {
        FootageClip { name: name.into(), path: format!("/f/{name}"), kind: ClipKind::Sequence, frames, fps: 24.0, width: w, height: w / 2, camera }
    }

    fn entry(clip: &str, start: u32, end: u32) -> ChainEntry {
        ChainEntry { clip: clip.into(), start, end, continues: false }
    }

    #[test]
    fn the_chain_plays_trimmed_clips_in_order_and_a_clip_can_come_back() {
        let f = Footage {
            clips: vec![clip("A", 10, 100, 0), clip("B", 5, 100, 0)],
            chain: vec![entry("A", 2, 4), entry("B", 0, 99), ChainEntry { continues: true, ..entry("A", 8, 8) }, entry("gone", 0, 1)],
        };
        let s = f.segments();
        assert_eq!(s.len(), 3, "an entry naming no clip is left out");
        assert_eq!(f.len(), 3 + 5 + 1, "an out frame past the end stops at the clip's last frame");
        let at = |k| Footage::locate(&s, k).map(|l| (s[l.entry].name.as_str(), l.frame, l.cut));
        assert_eq!(at(0), Some(("A", 2, true)));
        assert_eq!(at(2), Some(("A", 4, false)));
        assert_eq!(at(3), Some(("B", 0, true)), "a new entry starts a new shot");
        assert_eq!(at(8), Some(("A", 8, false)), "an entry that continues the shot is no cut");
        assert_eq!(at(9), None);
        assert_eq!(f.problems().len(), 1, "the missing clip is named");
    }

    #[test]
    fn clips_of_one_camera_must_share_a_picture_size() {
        let mut f = Footage { clips: vec![clip("A", 4, 1920, 0), clip("B", 4, 1280, 0)], chain: vec![entry("A", 0, 3), entry("B", 0, 3)] };
        let p = f.problems();
        assert_eq!(p.len(), 1);
        assert!(p[0].contains("“B”") && p[0].contains("own camera"), "{p:?}");
        f.clips[1].camera = 1;
        assert!(f.problems().is_empty(), "another camera may have another size");
    }

    #[test]
    fn hostile_footage_is_bounded() {
        let mut big = clip("x\u{7}", u32::MAX, u32::MAX, u32::MAX);
        big.fps = f64::NAN;
        big.path = "p".repeat(MAX_PATH * 2);
        let f = Footage {
            clips: (0..MAX_CLIPS * 2).map(|_| big.clone()).chain([clip("", 3, 10, 0)]).collect(),
            chain: (0..MAX_CHAIN * 2).map(|_| entry("x", 9, 2)).collect(),
        }
        .sanitized();
        assert_eq!(f.clips.len(), 2, "one clip per name");
        let c = &f.clips[0];
        assert_eq!((c.name.as_str(), c.frames, c.fps, c.camera), ("x", MAX_CLIP_FRAMES, 24.0, MAX_CAMERAS - 1));
        assert!(c.path.chars().count() <= MAX_PATH && c.width <= MAX_SIDE);
        assert!(f.chain.len() <= MAX_CHAIN && f.chain.iter().all(|e| e.start <= e.end));
        assert!(f.len() <= MAX_CHAIN_FRAMES);
        assert!(Footage::locate(&f.segments(), u64::MAX).is_none());
        assert_eq!(f.unique_name("x"), "x 2");
        assert_eq!(clip_name("  "), "Clip");
    }
}
