//! Non-destructive, time-aware editing.
//!
//! An [`EditList`] is a plain value (`Clone + PartialEq`), so undo is the caller's: keep the
//! previous list. [`bake`] applies it to a clip and returns a new clip; the source clip is never
//! changed.
//!
//! Order of application: the operations in [`EditList::ops`] run first, in list order, in
//! *source* clip time. Each selection is resolved against the clip as the previous operations left
//! it, at the selection's own time, and yields splat ids, so it follows the selected splats
//! through the whole clip. Then the trim (IN/OUT), the speed and the reverse are applied, and the
//! markers are moved with them.
//!
//! Hiding is a view state while editing; a baked clip is what is seen, so `bake` leaves hidden
//! splats out for the hidden range just as it does deleted ones. Use [`EditList::hidden_at`] to
//! grey them out in an editor instead.

use std::collections::BTreeSet;

use crate::audio::{AudioPosition, AudioTrack};
use crate::clip::{Clip, Key, Track};
use crate::error::{Result, invalid, limit};
use crate::gaussian::{Gaussian, IDENTITY_QUAT, SplatId, add3, dist2, normalize_quat, quat_mul, quat_rotate, scale3, sub3};
use crate::io::{SaveOptions, save_4dgs};
use crate::limits::{MAX_AUDIO_SAMPLES, MAX_EDIT_OPS, MAX_MARKERS};
use crate::playback::{MAX_SPEED, MIN_SPEED};

/// A half-open range of clip time, `start..end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeRange {
    /// First instant inside.
    pub start: f64,
    /// First instant after.
    pub end: f64,
}

/// Which splats an operation applies to.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    /// Every splat in the clip.
    All,
    /// Splats whose centre lies in the axis-aligned box at clip time `at`.
    Box {
        /// Lower corner.
        min: [f32; 3],
        /// Upper corner.
        max: [f32; 3],
        /// Clip time the box is evaluated at.
        at: f64,
    },
    /// Splats whose centre lies in the sphere at clip time `at`.
    Sphere {
        /// Centre.
        center: [f32; 3],
        /// Radius.
        radius: f32,
        /// Clip time the sphere is evaluated at.
        at: f64,
    },
    /// Exactly these splats.
    Ids(Vec<SplatId>),
}

impl Selection {
    /// The ids selected in `clip`. A region selection with non-finite parameters selects nothing.
    pub fn resolve(&self, clip: &Clip) -> BTreeSet<SplatId> {
        match self {
            Selection::All => clip.ids(),
            Selection::Ids(ids) => ids.iter().copied().collect(),
            Selection::Box { min, max, at } => {
                if !min.iter().chain(max.iter()).all(|v| v.is_finite()) {
                    return BTreeSet::new();
                }
                clip.sample(*at)
                    .into_iter()
                    .filter(|(_, g)| g.pos.iter().zip(min.iter()).zip(max.iter()).all(|((p, lo), hi)| p >= lo && p <= hi))
                    .map(|(id, _)| id)
                    .collect()
            }
            Selection::Sphere { center, radius, at } => {
                if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() {
                    return BTreeSet::new();
                }
                let r2 = radius * radius;
                clip.sample(*at).into_iter().filter(|(_, g)| dist2(g.pos, *center) <= r2).map(|(id, _)| id).collect()
            }
        }
    }
}

/// A rigid transform with uniform scale about a pivot:
/// `p' = pivot + rotation * (scale * (p - pivot)) + translation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Added after rotation and scale.
    pub translation: [f32; 3],
    /// Unit quaternion `w, x, y, z`.
    pub rotation: [f32; 4],
    /// Uniform scale factor.
    pub scale: f32,
    /// Point that rotation and scale are about.
    pub pivot: [f32; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Transform { translation: [0.0; 3], rotation: IDENTITY_QUAT, scale: 1.0, pivot: [0.0; 3] }
    }
}

impl Transform {
    /// A pure translation.
    pub fn translate(translation: [f32; 3]) -> Transform {
        Transform { translation, ..Transform::default() }
    }

    /// The transformed splat, or `None` when the result is unusable (non-finite or out of range).
    pub fn apply(&self, g: &Gaussian) -> Option<Gaussian> {
        if !self.translation.iter().chain(self.pivot.iter()).all(|v| v.is_finite()) {
            return None;
        }
        let s = if self.scale.is_finite() { self.scale.abs().clamp(1.0e-6, 1.0e6) } else { 1.0 };
        let q = normalize_quat(self.rotation);
        let local = scale3(sub3(g.pos, self.pivot), s);
        let pos = add3(add3(self.pivot, quat_rotate(q, local)), self.translation);
        Gaussian { pos, scale: scale3(g.scale, s), rot: quat_mul(q, g.rot), ..*g }.sanitized()
    }
}

/// One operation on a selection.
#[derive(Clone, Debug, PartialEq)]
pub enum EditOp {
    /// Remove the splats, over the whole clip or only within `range`.
    Delete {
        /// Which splats.
        selection: Selection,
        /// `None` for the whole clip.
        range: Option<TimeRange>,
    },
    /// Hide the splats (see the module notes on how baking treats it).
    Hide {
        /// Which splats.
        selection: Selection,
        /// `None` for the whole clip.
        range: Option<TimeRange>,
    },
    /// Move, rotate and scale the splats, over the whole clip or only within `range`.
    Transform {
        /// Which splats.
        selection: Selection,
        /// `None` for the whole clip.
        range: Option<TimeRange>,
        /// The transform.
        transform: Transform,
    },
}

/// A named point in clip time.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    /// Clip time (source time in an edit list).
    pub t: f64,
    /// Label.
    pub label: String,
}

/// A non-destructive edit of one clip.
#[derive(Clone, Debug, PartialEq)]
pub struct EditList {
    /// IN point in source time; `None` is the clip start.
    pub trim_in: Option<f64>,
    /// OUT point in source time; `None` is the clip end.
    pub trim_out: Option<f64>,
    /// Retime factor, `0.25..=4` (2 plays twice as fast and halves the length).
    pub speed: f64,
    /// Play the (trimmed) clip backwards.
    pub reverse: bool,
    /// Selection operations, applied in order.
    pub ops: Vec<EditOp>,
    /// Markers in source time.
    pub markers: Vec<Marker>,
}

impl Default for EditList {
    fn default() -> Self {
        EditList { trim_in: None, trim_out: None, speed: 1.0, reverse: false, ops: Vec::new(), markers: Vec::new() }
    }
}

impl EditList {
    /// The ids hidden at source time `t` (resolving every hide against the clip as the earlier
    /// operations leave it). Meant for editor previews; costs one partial bake.
    pub fn hidden_at(&self, clip: &Clip, t: f64) -> Result<BTreeSet<SplatId>> {
        check_list(self)?;
        let mut current = clip.clone();
        let mut hidden = BTreeSet::new();
        for op in &self.ops {
            if let EditOp::Hide { selection, range } = op {
                let covers = range.is_none_or(|r| t >= r.start && t < r.end);
                if covers {
                    hidden.extend(selection.resolve(&current));
                }
            } else {
                current = apply_op(&current, op)?;
            }
        }
        Ok(hidden)
    }

    /// Markers moved into the baked clip's time (those outside the trim are dropped).
    pub fn baked_markers(&self, clip: &Clip) -> Result<Vec<Marker>> {
        let map = TimeMap::new(self, clip.duration)?;
        let mut out: Vec<Marker> =
            self.markers.iter().filter(|m| m.t >= map.t_in && m.t <= map.t_out).map(|m| Marker { t: map.map(m.t), label: m.label.clone() }).collect();
        out.sort_by(|a, b| a.t.total_cmp(&b.t));
        Ok(out)
    }
}

fn check_list(edits: &EditList) -> Result<()> {
    if edits.ops.len() > MAX_EDIT_OPS {
        return Err(limit(format!("{} edit operations, at most {MAX_EDIT_OPS}", edits.ops.len())));
    }
    if edits.markers.len() > MAX_MARKERS {
        return Err(limit(format!("{} markers, at most {MAX_MARKERS}", edits.markers.len())));
    }
    Ok(())
}

/// The source-to-result time mapping of trim, speed and reverse.
struct TimeMap {
    t_in: f64,
    t_out: f64,
    speed: f64,
    reverse: bool,
    length: f64,
}

impl TimeMap {
    fn new(edits: &EditList, duration: f64) -> Result<TimeMap> {
        let finite_or = |v: Option<f64>, default: f64| -> Result<f64> {
            match v {
                None => Ok(default),
                Some(x) if x.is_finite() => Ok(x),
                Some(_) => Err(invalid("trim points must be finite")),
            }
        };
        let t_in = finite_or(edits.trim_in, 0.0)?.clamp(0.0, duration);
        let t_out = finite_or(edits.trim_out, duration)?.clamp(0.0, duration);
        if t_out <= t_in {
            return Err(invalid("the trim selects nothing (OUT is not after IN)"));
        }
        let speed = if edits.speed.is_finite() { edits.speed.clamp(MIN_SPEED, MAX_SPEED) } else { return Err(invalid("speed must be finite")) };
        Ok(TimeMap { t_in, t_out, speed, reverse: edits.reverse, length: (t_out - t_in) / speed })
    }

    fn map(&self, t: f64) -> f64 {
        let forward = (t - self.t_in) / self.speed;
        if self.reverse { self.length - forward } else { forward }
    }
}

/// Apply an edit list to a clip, returning the edited clip.
pub fn bake(clip: &Clip, edits: &EditList) -> Result<Clip> {
    clip.validate()?;
    check_list(edits)?;
    let map = TimeMap::new(edits, clip.duration)?;
    let mut current = clip.clone();
    for op in &edits.ops {
        current = apply_op(&current, op)?;
    }
    let mut tracks = Vec::with_capacity(current.tracks.len());
    for track in &current.tracks {
        if let Some(t) = track.slice(map.t_in, map.t_out).and_then(|t| retime_track(&t, &map)) {
            tracks.push(t);
        }
    }
    let mut out = Clip::from_tracks(clip.fps, map.length, tracks)?;
    for track in &current.audio {
        if let Some(a) = retime_audio(track, &map)? {
            out.audio.push(a);
        }
    }
    out.validate()?;
    Ok(out)
}

/// Bake and encode as `.4dgs`.
pub fn export_4dgs(clip: &Clip, edits: &EditList, options: &SaveOptions) -> Result<Vec<u8>> {
    save_4dgs(&bake(clip, edits)?, options)
}

fn apply_op(clip: &Clip, op: &EditOp) -> Result<Clip> {
    let (selection, range) = match op {
        EditOp::Delete { selection, range } | EditOp::Hide { selection, range } | EditOp::Transform { selection, range, .. } => (selection, range),
    };
    if range.is_some_and(|r| r.start.is_nan() || r.end.is_nan()) {
        return Err(invalid("an edit range must not be NaN"));
    }
    let ids = selection.resolve(clip);
    let (lo, hi) = range.map_or((f64::NEG_INFINITY, f64::INFINITY), |r| (r.start, r.end));
    let mut tracks = Vec::with_capacity(clip.tracks.len());
    for track in &clip.tracks {
        let overlaps = track.start() < hi && track.end > lo;
        if !ids.contains(&track.id) || !overlaps || hi <= lo {
            tracks.push(track.clone());
            continue;
        }
        if let Some(before) = track.slice(f64::NEG_INFINITY, lo) {
            tracks.push(before);
        }
        if let (Some(mid), EditOp::Transform { transform, .. }) = (track.slice(lo, hi), op) {
            let mut keys = Vec::with_capacity(mid.keys.len());
            for key in &mid.keys {
                let g = transform.apply(&key.g).ok_or_else(|| invalid("the transform produces unusable splats"))?;
                keys.push(Key { t: key.t, g });
            }
            tracks.push(Track { keys, ..mid });
        }
        if let Some(after) = track.slice(hi, f64::INFINITY) {
            tracks.push(after);
        }
    }
    let mut out = Clip::from_tracks(clip.fps, clip.duration, tracks)?;
    out.audio.clone_from(&clip.audio);
    Ok(out)
}

fn retime_track(track: &Track, map: &TimeMap) -> Option<Track> {
    let mut keys: Vec<Key> = track.keys.iter().map(|k| Key { t: map.map(k.t), g: k.g }).collect();
    let mut end = map.map(track.end);
    if map.reverse {
        // The span held its last value until `end`; reversed, that hold comes first.
        let last = track.keys.last()?;
        if last.t < track.end {
            keys.push(Key { t: end, g: last.g });
        }
        keys.reverse();
        end = map.map(track.start());
    }
    let mut clean: Vec<Key> = Vec::with_capacity(keys.len());
    for key in keys {
        if clean.last().is_none_or(|l| key.t > l.t) {
            clean.push(key);
        }
    }
    let first = clean.first()?;
    if end <= first.t || !end.is_finite() {
        return None;
    }
    if clean.last().is_some_and(|l| l.t > end) {
        return None;
    }
    Some(Track { id: track.id, keys: clean, end })
}

fn retime_audio(track: &AudioTrack, map: &TimeMap) -> Result<Option<AudioTrack>> {
    let rate = f64::from(track.sample_rate);
    let a0 = map.t_in.max(track.start);
    let a1 = map.t_out.min(track.start + track.duration());
    if a1 <= a0 {
        return Ok(None);
    }
    let count = ((a1 - a0) / map.speed * rate).round();
    if !count.is_finite() || count < 1.0 {
        return Ok(None);
    }
    if count > MAX_AUDIO_SAMPLES as f64 {
        return Err(limit(format!("retimed audio needs more than {MAX_AUDIO_SAMPLES} samples")));
    }
    let count = count as usize;
    let mut samples: Vec<f32> = (0..count).map(|j| track.sample_at(a0 + j as f64 * map.speed / rate)).collect();
    let mut start = (a0 - map.t_in) / map.speed;
    if map.reverse {
        samples.reverse();
        start = map.length - (start + count as f64 / rate);
    }
    let start = start.max(0.0);
    let position = match &track.position {
        AudioPosition::Fixed(p) => AudioPosition::Fixed(*p),
        AudioPosition::Keyed(keys) => {
            let mut mapped: Vec<(f64, [f32; 3])> = keys.iter().map(|(t, p)| (map.map(*t), *p)).collect();
            if map.reverse {
                mapped.reverse();
            }
            mapped.dedup_by(|b, a| b.0 <= a.0);
            AudioPosition::Keyed(mapped)
        }
    };
    let mut out = AudioTrack::new(track.name.clone(), samples, track.sample_rate, start, track.gain, position)?;
    out.spatial = track.spatial;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::tests::{moving_clip, splat};
    use crate::io::load_4dgs;

    fn ids(v: &[(SplatId, Gaussian)]) -> Vec<u32> {
        v.iter().map(|(id, _)| id.0).collect()
    }

    #[test]
    fn selection_at_t0_follows_splats_to_t1() {
        let clip = moving_clip();
        // At t=0 splat 1 is at the origin; at t=1 it has moved to x=1, out of the box.
        let sel = Selection::Box { min: [-0.1, -0.1, -0.1], max: [0.1, 0.1, 0.1], at: 0.0 };
        let chosen = sel.resolve(&clip);
        assert_eq!(chosen.into_iter().collect::<Vec<_>>(), vec![SplatId(1)]);
        let edits = EditList { ops: vec![EditOp::Delete { selection: sel.clone(), range: None }], ..EditList::default() };
        let baked = bake(&clip, &edits).unwrap();
        assert_eq!(ids(&baked.sample(1.0)), vec![2]);
        // The same box evaluated at t=1 holds nothing.
        let later = Selection::Box { min: [-0.1, -0.1, -0.1], max: [0.1, 0.1, 0.1], at: 1.0 };
        assert!(later.resolve(&clip).is_empty());
        let sphere = Selection::Sphere { center: [1.0, 0.0, 0.0], radius: 0.2, at: 1.0 };
        assert_eq!(sphere.resolve(&clip).into_iter().collect::<Vec<_>>(), vec![SplatId(1)]);
    }

    #[test]
    fn delete_in_range_only_affects_that_range() {
        let clip = moving_clip();
        let range = TimeRange { start: 0.5, end: 1.0 };
        let edits = EditList { ops: vec![EditOp::Delete { selection: Selection::Ids(vec![SplatId(1)]), range: Some(range) }], ..EditList::default() };
        let baked = bake(&clip, &edits).unwrap();
        assert_eq!(ids(&baked.sample(0.25)), vec![1, 2]);
        assert_eq!(ids(&baked.sample(0.75)), vec![2]);
        assert_eq!(ids(&baked.sample(1.25)), vec![1, 2]);
        // Positions outside the range are untouched.
        let before = clip.sample(1.25);
        let after = baked.sample(1.25);
        assert!((before[0].1.pos[0] - after[0].1.pos[0]).abs() < 1e-6);
        // Hidden ids are reported for previews and left out of the bake.
        let hide = EditList { ops: vec![EditOp::Hide { selection: Selection::Ids(vec![SplatId(2)]), range: Some(range) }], ..EditList::default() };
        assert_eq!(hide.hidden_at(&clip, 0.75).unwrap().len(), 1);
        assert!(hide.hidden_at(&clip, 1.5).unwrap().is_empty());
    }

    #[test]
    fn transform_for_a_range() {
        let clip = moving_clip();
        let edits = EditList {
            ops: vec![EditOp::Transform {
                selection: Selection::All,
                range: Some(TimeRange { start: 1.0, end: 1.5 }),
                transform: Transform::translate([0.0, 0.0, 5.0]),
            }],
            ..EditList::default()
        };
        let baked = bake(&clip, &edits).unwrap();
        assert!(baked.sample(0.5).iter().all(|(_, g)| g.pos[2].abs() < 1e-6));
        assert!(baked.sample(1.25).iter().all(|(_, g)| (g.pos[2] - 5.0).abs() < 1e-6));
        assert!(baked.sample(1.75).iter().all(|(_, g)| g.pos[2].abs() < 1e-6));
    }

    #[test]
    fn trim_speed_reverse_and_markers() {
        let clip = moving_clip();
        let edits = EditList {
            trim_in: Some(0.5),
            trim_out: Some(1.5),
            speed: 2.0,
            reverse: true,
            markers: vec![Marker { t: 1.0, label: "mid".into() }, Marker { t: 0.1, label: "cut".into() }],
            ..EditList::default()
        };
        let baked = bake(&clip, &edits).unwrap();
        assert!((baked.duration - 0.5).abs() < 1e-12);
        // Baked t=0 is source t=1.5 (reversed), baked 0.25 is source 1.0.
        let s = baked.sample(0.0);
        assert!((s[0].1.pos[0] - 1.5).abs() < 1e-5);
        let s = baked.sample(0.25);
        assert!((s[0].1.pos[0] - 1.0).abs() < 1e-5);
        let markers = edits.baked_markers(&clip).unwrap();
        assert_eq!(markers.len(), 1);
        assert!((markers[0].t - 0.25).abs() < 1e-12);
        // The baked clip exports and reads back.
        let back = load_4dgs(&export_4dgs(&clip, &edits, &SaveOptions::default()).unwrap()).unwrap();
        assert_eq!(back.ids(), baked.ids());
    }

    #[test]
    fn reversed_audio_plays_backwards() {
        let mut clip = moving_clip();
        let samples: Vec<f32> = (0..200).map(|i| i as f32 / 200.0).collect();
        clip.audio.push(AudioTrack::new("ramp", samples, 100, 0.0, 1.0, AudioPosition::Fixed([0.0; 3])).unwrap());
        let baked = bake(&clip, &EditList { reverse: true, ..EditList::default() }).unwrap();
        let a = &baked.audio[0];
        assert!(a.sample_at(0.0) > a.sample_at(1.0));
    }

    #[test]
    fn hostile_edits_are_errors() {
        let clip = moving_clip();
        let bad_trim = EditList { trim_in: Some(1.5), trim_out: Some(0.5), ..EditList::default() };
        assert!(bake(&clip, &bad_trim).is_err());
        let nan_trim = EditList { trim_in: Some(f64::NAN), ..EditList::default() };
        assert!(bake(&clip, &nan_trim).is_err());
        let nan_range =
            EditList { ops: vec![EditOp::Delete { selection: Selection::All, range: Some(TimeRange { start: f64::NAN, end: 1.0 }) }], ..EditList::default() };
        assert!(bake(&clip, &nan_range).is_err());
        let nan_box = Selection::Box { min: [f32::NAN; 3], max: [1.0; 3], at: 0.0 };
        assert!(nan_box.resolve(&clip).is_empty());
        let huge = Transform { scale: f32::INFINITY, translation: [1.0e30, 0.0, 0.0], ..Transform::default() };
        assert!(huge.apply(&splat(0.0, 0.0, 0.0)).is_none());
    }
}
