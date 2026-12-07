//! Every change to a splat scene is a [`Command`]: selecting, transforming, hiding, locking,
//! splitting, duplicating and the rest. The viewer's buttons, the MCP tools and scripts all send
//! the same commands to a [`Session`], which keeps the undo history (selection is view state
//! and is not an undo step).

use serde::{Deserialize, Serialize};
use weavecraft_splat_format::sh::ShRotation;
use weavecraft_splat_format::{Cloud, normalize};

use crate::SplatError;
use crate::data::{ColorAdjust, Property};
use crate::math::{self, M3, V3};
use crate::scene::{CameraPose, HIDDEN, LOCKED, MAX_CAMERAS, Object, SELECTED, Scene, clean_name};

/// How many undo steps a session keeps.
pub const MAX_UNDO: usize = 40;
/// The longest index list a command may carry.
const MAX_LIST: usize = 1 << 22;

/// Which splats a selection command picks out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// Every splat that is neither hidden nor locked.
    All,
    /// Clears the selection.
    None,
    /// Swaps selected and unselected.
    Invert,
    /// Centres inside a box (corners in any order).
    Box { min: V3, max: V3 },
    /// Centres inside a sphere.
    Sphere { center: V3, radius: f32 },
    /// Splats fainter than `below` (0..1): floaters.
    Opacity { below: f32 },
    /// Splats whose largest scale exceeds `above`.
    Size { above: f32 },
    /// These splats by index.
    Indices { list: Vec<usize> },
    /// Splats whose property lies in `min..=max` (a histogram's bins).
    Range { property: Property, min: f32, max: f32 },
    /// Splats whose base colour is within `tolerance` (0..1, distance in RGB) of `rgb`.
    Color { rgb: V3, tolerance: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The selection becomes exactly these splats.
    #[default]
    Replace,
    Add,
    Remove,
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Selects splats of one object.
    Select {
        object: usize,
        shape: Shape,
        #[serde(default)]
        mode: Mode,
    },
    /// Turns, scales and moves the selected splats about the selection's centre, turning each
    /// Gaussian and its view-dependent colour with it.
    Transform {
        object: usize,
        #[serde(default)]
        translate: V3,
        #[serde(default)]
        rotate_deg: V3,
        #[serde(default = "one")]
        scale: f32,
    },
    /// Deletes the selected splats.
    Delete {
        object: usize,
    },
    /// Hides the selected splats, or with `hidden: false` shows every hidden splat of the object.
    Hide {
        object: usize,
        #[serde(default = "yes")]
        hidden: bool,
    },
    /// Locks the selected splats, or with `locked: false` unlocks every locked splat of the object.
    Lock {
        object: usize,
        #[serde(default = "yes")]
        locked: bool,
    },
    /// Moves the selected splats into a new object.
    Split {
        object: usize,
        name: Option<String>,
    },
    /// Copies the selected splats (the whole object when none are selected) into a new object,
    /// moved by `offset`.
    Duplicate {
        object: usize,
        #[serde(default)]
        offset: V3,
    },
    RemoveObject {
        object: usize,
    },
    SetVisible {
        object: usize,
        visible: bool,
    },
    Rename {
        object: usize,
        name: String,
    },
    /// Multiplies the opacity of the selected splats (the whole object when none are selected).
    SetOpacity {
        object: usize,
        factor: f32,
    },
    AddCamera {
        name: String,
        pos: V3,
        rot: [f32; 4],
        fov_deg: f32,
    },
    /// Adds several cameras at once (an import), one undo step; as many as still fit.
    AddCameras {
        cameras: Vec<CameraPose>,
    },
    RemoveCamera {
        index: usize,
    },
    /// Pins a note to a point.
    AddNote {
        pos: V3,
        text: String,
    },
    RemoveNote {
        index: usize,
    },
    /// Scales the whole scene so the distance between `from` and `to` becomes `length` metres.
    SetScale {
        from: V3,
        to: V3,
        length: f32,
    },
    /// Turns and moves the whole scene so the plane through three points becomes the ground
    /// (+Y up), with the first point at the origin.
    LevelGround {
        points: [V3; 3],
    },
    /// Moves the whole scene so `pos` becomes the origin.
    SetOrigin {
        pos: V3,
    },
    /// Says where the scene's origin is on Earth (degrees, metres).
    SetLocation {
        lat: f64,
        lon: f64,
        alt: f64,
    },
    ClearLocation,
    /// Adjusts the colour of the selected splats (the whole object when none are selected):
    /// brightness and saturation factors, a hue turn in degrees and a tint per channel.
    AdjustColor {
        object: usize,
        #[serde(default = "one")]
        brightness: f32,
        #[serde(default = "one")]
        saturation: f32,
        #[serde(default)]
        hue_deg: f32,
        #[serde(default = "white")]
        tint: V3,
    },
    /// Keeps only the selected splats of the object: everything else is deleted.
    Crop {
        object: usize,
    },
    /// Deletes floaters: splats fainter than `faint`, and splats with fewer than `neighbours`
    /// others within `spacing` of them (scene units).
    RemoveFloaters {
        object: usize,
        #[serde(default = "faint")]
        faint: f32,
        spacing: f32,
        #[serde(default = "three")]
        neighbours: usize,
    },
    /// Moves every splat of object `from` into object `into` and removes `from`: merges two
    /// scenes opened side by side.
    Merge {
        from: usize,
        into: usize,
    },
}

fn faint() -> f32 {
    0.05
}

fn three() -> usize {
    3
}

fn white() -> V3 {
    [1.0; 3]
}

/// What a command did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    /// Splats selected, changed, removed or copied.
    pub changed: usize,
    /// The object a split or duplicate made.
    pub object: Option<usize>,
}

fn applied(changed: usize) -> Applied {
    Applied { changed, object: None }
}

impl Command {
    pub fn label(&self) -> &'static str {
        match self {
            Command::Select { .. } => "Select",
            Command::Transform { .. } => "Transform Splats",
            Command::Delete { .. } => "Delete Splats",
            Command::Hide { hidden: true, .. } => "Hide Splats",
            Command::Hide { .. } => "Show Splats",
            Command::Lock { locked: true, .. } => "Lock Splats",
            Command::Lock { .. } => "Unlock Splats",
            Command::Split { .. } => "Split Selection",
            Command::Duplicate { .. } => "Duplicate Selection",
            Command::RemoveObject { .. } => "Remove Object",
            Command::SetVisible { .. } => "Show or Hide Object",
            Command::Rename { .. } => "Rename Object",
            Command::SetOpacity { .. } => "Change Opacity",
            Command::AddCamera { .. } => "Add Camera",
            Command::AddCameras { .. } => "Import Cameras",
            Command::RemoveCamera { .. } => "Remove Camera",
            Command::AddNote { .. } => "Add Note",
            Command::RemoveNote { .. } => "Remove Note",
            Command::SetScale { .. } => "Set Scale",
            Command::LevelGround { .. } => "Level Ground",
            Command::SetOrigin { .. } => "Set Origin",
            Command::SetLocation { .. } => "Set Location",
            Command::ClearLocation => "Clear Location",
            Command::AdjustColor { .. } => "Adjust Colour",
            Command::Merge { .. } => "Merge Objects",
            Command::Crop { .. } => "Crop to Selection",
            Command::RemoveFloaters { .. } => "Remove Floaters",
        }
    }

    /// Whether the command is an undo step (selecting is not).
    pub fn is_edit(&self) -> bool {
        !matches!(self, Command::Select { .. })
    }

    /// Applies the command to `s`. A refused command leaves the scene as it was.
    pub fn apply(&self, s: &mut Scene) -> Result<Applied, SplatError> {
        match self {
            Command::Select { object, shape, mode } => {
                s.object(*object)?;
                if let Shape::Indices { list } = shape
                    && list.len() > MAX_LIST
                {
                    return Err(SplatError::Invalid("too many indices"));
                }
                Ok(applied(select(s.object_mut(*object)?, shape, *mode)))
            }
            Command::Transform { object, translate, rotate_deg, scale } => {
                if !(scale.is_finite() && (1e-4..=1e4).contains(scale)) {
                    return Err(SplatError::Invalid("scale must be between 0.0001 and 10000"));
                }
                if !(translate.iter().chain(rotate_deg).all(|v| v.is_finite())) {
                    return Err(SplatError::Invalid("transform values must be finite"));
                }
                let sel = s.object(*object)?.selected();
                if sel.is_empty() {
                    return Err(SplatError::Invalid("nothing is selected"));
                }
                let o = s.object_mut(*object)?;
                let centre = centre_of(o, &sel);
                similarity(o, &sel, centre, math::euler_deg(*rotate_deg), *scale, *translate);
                Ok(applied(sel.len()))
            }
            Command::Delete { object } => {
                let sel = s.object(*object)?.selected();
                if sel.is_empty() {
                    return Err(SplatError::Invalid("nothing is selected"));
                }
                let o = s.object_mut(*object)?;
                take_out(o, &sel);
                Ok(applied(sel.len()))
            }
            Command::Hide { object, hidden } => Ok(applied(flag_command(s.object_mut(*object)?, HIDDEN, *hidden))),
            Command::Lock { object, locked } => Ok(applied(flag_command(s.object_mut(*object)?, LOCKED, *locked))),
            Command::Split { object, name } => {
                let o = s.object(*object)?;
                let sel = o.selected();
                if sel.is_empty() {
                    return Err(SplatError::Invalid("nothing is selected"));
                }
                if s.objects.len() >= crate::scene::MAX_OBJECTS {
                    return Err(SplatError::Invalid("too many objects"));
                }
                let mut part = Object::new(name.clone().unwrap_or_else(|| format!("{} part", o.name)), o.cloud.select(&sel));
                part.visible = o.visible;
                take_out(s.object_mut(*object)?, &sel);
                let at = s.add_object(part)?;
                Ok(Applied { changed: sel.len(), object: Some(at) })
            }
            Command::Duplicate { object, offset } => {
                let o = s.object(*object)?;
                let mut idx = o.selected();
                if idx.is_empty() {
                    idx = o.shown().collect();
                }
                if idx.is_empty() {
                    return Err(SplatError::Invalid("there is nothing to copy"));
                }
                let mut cloud = o.cloud.select(&idx);
                for p in &mut cloud.pos {
                    *p = math::add(*p, math::fin3(*offset));
                }
                let mut copy = Object::new(format!("{} copy", o.name), cloud);
                copy.visible = o.visible;
                let at = s.add_object(copy)?;
                Ok(Applied { changed: idx.len(), object: Some(at) })
            }
            Command::Crop { object } => {
                let o = s.object(*object)?;
                if o.selected().is_empty() {
                    return Err(SplatError::Invalid("nothing is selected"));
                }
                let out: Vec<usize> = (0..o.len()).filter(|&i| !o.flag(i, SELECTED)).collect();
                take_out(s.object_mut(*object)?, &out);
                Ok(applied(out.len()))
            }
            Command::RemoveFloaters { object, faint, spacing, neighbours } => {
                if !(spacing.is_finite() && *spacing > 0.0) || !faint.is_finite() {
                    return Err(SplatError::Invalid("the spacing must be a positive number"));
                }
                let out = floaters(s.object(*object)?, *faint, *spacing, (*neighbours).min(64));
                if !out.is_empty() {
                    take_out(s.object_mut(*object)?, &out);
                }
                Ok(applied(out.len()))
            }
            Command::RemoveObject { object } => {
                s.object(*object)?;
                s.objects.remove(*object);
                Ok(applied(1))
            }
            Command::SetVisible { object, visible } => {
                s.object_mut(*object)?.visible = *visible;
                Ok(applied(1))
            }
            Command::Rename { object, name } => {
                s.object_mut(*object)?.name = clean_name(name);
                Ok(applied(1))
            }
            Command::SetOpacity { object, factor } => {
                if !(factor.is_finite() && (0.0..=100.0).contains(factor)) {
                    return Err(SplatError::Invalid("the factor must be between 0 and 100"));
                }
                let o = s.object_mut(*object)?;
                let mut idx = o.selected();
                if idx.is_empty() {
                    idx = (0..o.len()).filter(|i| o.live(*i)).collect();
                }
                for &i in &idx {
                    if let Some(a) = o.cloud.opacity.get_mut(i) {
                        *a = (*a * factor).clamp(0.0, 1.0);
                    }
                }
                Ok(applied(idx.len()))
            }
            Command::AddCamera { name, pos, rot, fov_deg } => {
                if s.cameras.len() >= MAX_CAMERAS {
                    return Err(SplatError::Invalid("too many cameras"));
                }
                let fov = if fov_deg.is_finite() { fov_deg.clamp(5.0, 150.0) } else { 50.0 };
                s.cameras.push(CameraPose { name: clean_name(name), pos: math::fin3(*pos), rot: normalize(*rot), fov_deg: fov });
                Ok(applied(1))
            }
            Command::AddCameras { cameras } => {
                let room = MAX_CAMERAS.saturating_sub(s.cameras.len());
                if room == 0 && !cameras.is_empty() {
                    return Err(SplatError::Invalid("too many cameras"));
                }
                for c in cameras.iter().take(room) {
                    let fov = if c.fov_deg.is_finite() { c.fov_deg.clamp(5.0, 150.0) } else { 50.0 };
                    s.cameras.push(CameraPose { name: clean_name(&c.name), pos: math::fin3(c.pos), rot: normalize(c.rot), fov_deg: fov });
                }
                Ok(applied(cameras.len().min(room)))
            }
            Command::RemoveCamera { index } => {
                if *index >= s.cameras.len() {
                    return Err(SplatError::Invalid("no such camera"));
                }
                s.cameras.remove(*index);
                Ok(applied(1))
            }
            Command::AddNote { pos, text } => {
                if s.annotations.len() >= crate::scene::MAX_NOTES {
                    return Err(SplatError::Invalid("too many notes"));
                }
                let text: String = text.chars().filter(|c| !c.is_control() || *c == '\n').take(500).collect();
                if text.trim().is_empty() {
                    return Err(SplatError::Invalid("a note needs some text"));
                }
                s.annotations.push(crate::scene::Annotation { pos: math::fin3(*pos), text });
                Ok(applied(1))
            }
            Command::RemoveNote { index } => {
                if *index >= s.annotations.len() {
                    return Err(SplatError::Invalid("no such note"));
                }
                s.annotations.remove(*index);
                Ok(applied(1))
            }
            Command::SetScale { from, to, length } => {
                let d = math::len(math::sub(*to, *from));
                if !(d.is_finite() && d > 1e-9) || !(length.is_finite() && *length > 0.0) {
                    return Err(SplatError::Invalid("pick two different points and give a length above zero"));
                }
                let k = length / d;
                if !(1e-6..=1e6).contains(&k) {
                    return Err(SplatError::Invalid("that scale is out of range"));
                }
                map_scene(s, math::IDENTITY, k, [0.0; 3]);
                s.in_metres = true;
                Ok(applied(s.splat_count()))
            }
            Command::LevelGround { points } => {
                let n = math::unit(math::cross(math::sub(points[1], points[0]), math::sub(points[2], points[0])))
                    .ok_or(SplatError::Invalid("the three points lie in a line"))?;
                let up = if n[1] < 0.0 { math::scale(n, -1.0) } else { n };
                let r = math::between(up, [0.0, 1.0, 0.0]);
                let t = math::scale(math::mul_vec(r, points[0]), -1.0);
                map_scene(s, r, 1.0, t);
                Ok(applied(s.splat_count()))
            }
            Command::SetOrigin { pos } => {
                if pos.iter().any(|v| !v.is_finite()) {
                    return Err(SplatError::Invalid("the point must be finite"));
                }
                map_scene(s, math::IDENTITY, 1.0, math::scale(*pos, -1.0));
                Ok(applied(s.splat_count()))
            }
            Command::SetLocation { lat, lon, alt } => {
                if !(lat.is_finite() && lon.is_finite() && alt.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0) {
                    return Err(SplatError::Invalid("latitude is within 90°, longitude within 180°"));
                }
                s.geo = Some(crate::scene::GeoAnchor { lat: *lat, lon: *lon, alt: *alt });
                Ok(applied(1))
            }
            Command::ClearLocation => {
                s.geo = None;
                Ok(applied(1))
            }
            Command::AdjustColor { object, brightness, saturation, hue_deg, tint } => {
                let ok = |v: f32, hi: f32| v.is_finite() && (0.0..=hi).contains(&v);
                if !(ok(*brightness, 16.0) && ok(*saturation, 16.0) && tint.iter().all(|t| ok(*t, 16.0)) && hue_deg.is_finite()) {
                    return Err(SplatError::Invalid("brightness, saturation and tint are factors from 0 to 16"));
                }
                let adjust = ColorAdjust { brightness: *brightness, saturation: *saturation, hue_deg: hue_deg.rem_euclid(360.0), tint: *tint };
                let o = s.object_mut(*object)?;
                let mut idx = o.selected();
                if idx.is_empty() {
                    idx = (0..o.len()).filter(|i| o.live(*i)).collect();
                }
                for &i in &idx {
                    adjust.apply_to(o, i);
                }
                Ok(applied(idx.len()))
            }
            Command::Merge { from, into } => {
                if from == into {
                    return Err(SplatError::Invalid("pick two different objects"));
                }
                let src = s.object(*from)?.clone();
                let dst = s.object(*into)?;
                if dst.len().saturating_add(src.len()) > weavecraft_splat_format::MAX_SPLATS {
                    return Err(SplatError::Invalid("the merged object would hold too many splats"));
                }
                let o = s.object_mut(*into)?;
                o.cloud.append(&src.cloud);
                o.flags.extend(src.flags.iter().map(|f| f & !SELECTED));
                o.fit();
                s.objects.remove(*from);
                let at = if from < into { into - 1 } else { *into };
                Ok(Applied { changed: src.len(), object: Some(at) })
            }
        }
    }
}

/// Moves everything in the scene — splats, notes and cameras: `p' = k·R·p + t`.
fn map_scene(s: &mut Scene, r: M3, k: f32, t: V3) {
    for i in 0..s.objects.len() {
        if let Ok(o) = s.object_mut(i) {
            let all: Vec<usize> = (0..o.len()).collect();
            similarity(o, &all, [0.0; 3], r, k, t);
        }
    }
    let q = math::mat_to_quat(r);
    let go = |p: V3| math::add(math::scale(math::mul_vec(r, p), k), t);
    for a in &mut s.annotations {
        a.pos = go(a.pos);
    }
    for c in &mut s.cameras {
        c.pos = go(c.pos);
        c.rot = normalize(math::quat_mul(q, c.rot));
    }
}

fn centre_of(o: &Object, idx: &[usize]) -> V3 {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in idx.iter().filter_map(|i| o.cloud.pos.get(*i)) {
        lo = std::array::from_fn(|k| lo[k].min(p[k]));
        hi = std::array::from_fn(|k| hi[k].max(p[k]));
    }
    std::array::from_fn(|k| if lo[k] <= hi[k] { 0.5 * (lo[k] + hi[k]) } else { 0.0 })
}

/// Turns, scales (uniformly) and moves splats `idx`: `p' = pivot + s·R·(p − pivot) + t`.
pub(crate) fn similarity(o: &mut Object, idx: &[usize], pivot: V3, r: M3, s: f32, t: V3) {
    let q = math::mat_to_quat(r);
    let turn = (o.cloud.sh_degree > 0 && r != math::IDENTITY).then(|| ShRotation::new(r, o.cloud.sh_degree));
    let stride = o.cloud.sh_stride();
    for &i in idx {
        if let Some(p) = o.cloud.pos.get_mut(i) {
            *p = math::add(math::add(pivot, math::scale(math::mul_vec(r, math::sub(*p, pivot)), s)), t);
        }
        if let Some(sc) = o.cloud.scale.get_mut(i) {
            *sc = sc.map(|v| (v * s).clamp(1e-6, 1e6));
        }
        if let Some(rot) = o.cloud.rot.get_mut(i) {
            *rot = normalize(math::quat_mul(q, *rot));
        }
        if let (Some(turn), Some(sh)) = (&turn, o.cloud.sh.get_mut(i * stride..(i + 1) * stride)) {
            turn.apply(sh);
        }
    }
}

/// Removes splats `idx` from `o`.
fn take_out(o: &mut Object, idx: &[usize]) {
    let mut gone = vec![false; o.len()];
    for &i in idx {
        if let Some(g) = gone.get_mut(i) {
            *g = true;
        }
    }
    let keep: Vec<usize> = (0..o.len()).filter(|i| !gone.get(*i).copied().unwrap_or(false)).collect();
    let flags: Vec<u8> = keep.iter().map(|i| o.flags.get(*i).copied().unwrap_or(0) & !SELECTED).collect();
    o.cloud = o.cloud.select(&keep);
    o.flags = flags;
    o.fit();
}

/// Sets `f` on the selected splats (clearing their selection), or clears it everywhere.
fn flag_command(o: &mut Object, f: u8, on: bool) -> usize {
    if on {
        let sel = o.selected();
        for &i in &sel {
            o.set(i, f, true);
            o.set(i, SELECTED, false);
        }
        sel.len()
    } else {
        let n = o.count(f);
        for v in &mut o.flags {
            *v &= !f;
        }
        n
    }
}

/// The live splats of `o` that are floaters: fainter than `faint`, or with fewer than `neighbours`
/// other splats within `spacing`. Locked splats are kept.
pub fn floaters(o: &Object, faint: f32, spacing: f32, neighbours: usize) -> Vec<usize> {
    use std::collections::HashMap;
    let cell = |p: V3| -> [i64; 3] { p.map(|v| (f64::from(v) / f64::from(spacing)).floor().clamp(-1.0e15, 1.0e15) as i64) };
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for i in 0..o.len() {
        if let Some(p) = o.cloud.pos.get(i)
            && !o.flag(i, HIDDEN)
        {
            grid.entry(cell(*p)).or_default().push(i);
        }
    }
    let r2 = spacing * spacing;
    (0..o.len())
        .filter(|&i| o.live(i))
        .filter(|&i| {
            let (Some(&p), Some(&a)) = (o.cloud.pos.get(i), o.cloud.opacity.get(i)) else { return false };
            if a < faint {
                return true;
            }
            let c = cell(p);
            let mut near = 0;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &j in grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]).map_or(&[][..], Vec::as_slice) {
                            if j != i
                                && o.cloud.pos.get(j).is_some_and(|q| {
                                    let d = math::sub(*q, p);
                                    math::dot(d, d) <= r2
                                })
                            {
                                near += 1;
                                if near >= neighbours {
                                    return false;
                                }
                            }
                        }
                    }
                }
            }
            near < neighbours
        })
        .collect()
}

/// The centre of every selected splat in the scene, if any is selected.
pub fn selection_centre(scene: &Scene) -> Option<V3> {
    let (mut sum, mut n) = ([0.0f64; 3], 0usize);
    for o in &scene.objects {
        for i in o.selected() {
            if let Some(p) = o.cloud.pos.get(i) {
                for k in 0..3 {
                    sum[k] += f64::from(p[k]);
                }
                n += 1;
            }
        }
    }
    (n > 0).then(|| sum.map(|v| (v / n as f64) as f32))
}

/// Applies a selection; returns how many splats are selected afterwards.
fn select(o: &mut Object, shape: &Shape, mode: Mode) -> usize {
    let n = o.len();
    let mut mode = mode;
    let mask: Vec<bool> = match shape {
        Shape::All => (0..n).map(|i| o.live(i)).collect(),
        Shape::None => {
            mode = Mode::Replace;
            vec![false; n]
        }
        Shape::Invert => {
            mode = Mode::Replace;
            (0..n).map(|i| o.live(i) && !o.flag(i, SELECTED)).collect()
        }
        Shape::Box { min, max } => {
            let (lo, hi): (V3, V3) = (std::array::from_fn(|k| min[k].min(max[k])), std::array::from_fn(|k| min[k].max(max[k])));
            (0..n).map(|i| o.live(i) && o.cloud.pos.get(i).is_some_and(|p| (0..3).all(|k| p[k] >= lo[k] && p[k] <= hi[k]))).collect()
        }
        Shape::Sphere { center, radius } => {
            let r2 = radius.max(0.0) * radius.max(0.0);
            (0..n)
                .map(|i| {
                    o.live(i)
                        && o.cloud.pos.get(i).is_some_and(|p| {
                            let d = math::sub(*p, *center);
                            math::dot(d, d) <= r2
                        })
                })
                .collect()
        }
        Shape::Opacity { below } => (0..n).map(|i| o.live(i) && o.cloud.opacity.get(i).is_some_and(|a| a < below)).collect(),
        Shape::Size { above } => (0..n).map(|i| o.live(i) && o.cloud.scale.get(i).is_some_and(|s| s.iter().fold(0.0f32, |m, v| m.max(*v)) > *above)).collect(),
        Shape::Range { property, min, max } => {
            let (lo, hi) = (min.min(*max), min.max(*max));
            (0..n).map(|i| o.live(i) && property.of(o, i).is_some_and(|v| v >= lo && v <= hi)).collect()
        }
        Shape::Color { rgb, tolerance } => {
            let t2 = tolerance.max(0.0) * tolerance.max(0.0);
            (0..n)
                .map(|i| {
                    o.live(i) && o.cloud.dc.get(i).is_some() && {
                        let d = math::sub(o.cloud.base_color(i), *rgb);
                        math::dot(d, d) <= t2
                    }
                })
                .collect()
        }
        Shape::Indices { list } => {
            let mut m = vec![false; n];
            for &i in list {
                if let Some(slot) = m.get_mut(i) {
                    *slot = o.live(i);
                }
            }
            m
        }
    };
    for (i, hit) in mask.iter().enumerate() {
        match mode {
            Mode::Replace => o.set(i, SELECTED, *hit),
            Mode::Add => {
                if *hit {
                    o.set(i, SELECTED, true);
                }
            }
            Mode::Remove => {
                if *hit {
                    o.set(i, SELECTED, false);
                }
            }
        }
    }
    o.count(SELECTED)
}

/// A scene and its undo history.
#[derive(Debug, Default)]
pub struct Session {
    pub scene: Scene,
    undo: Vec<(&'static str, Scene)>,
    redo: Vec<(&'static str, Scene)>,
}

impl Session {
    pub fn new(scene: Scene) -> Session {
        Session { scene, undo: Vec::new(), redo: Vec::new() }
    }

    /// Replaces the scene (a file was opened) and forgets the history.
    pub fn replace(&mut self, scene: Scene) {
        *self = Session::new(scene);
    }

    pub fn apply(&mut self, cmd: &Command) -> Result<Applied, SplatError> {
        if !cmd.is_edit() {
            return cmd.apply(&mut self.scene);
        }
        let mut next = self.scene.clone();
        let done = cmd.apply(&mut next)?;
        let before = std::mem::replace(&mut self.scene, next);
        self.undo.push((cmd.label(), before));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(done)
    }

    /// Adds `cloud` as a new object (one undo step, "Add Object"); returns its index. This is how
    /// trained, reconstructed or generated splats arrive in a scene.
    pub fn add_object(&mut self, name: &str, cloud: Cloud) -> Result<usize, SplatError> {
        let mut next = self.scene.clone();
        let at = next.add_object(Object::new(name, cloud))?;
        let before = std::mem::replace(&mut self.scene, next);
        self.undo.push(("Add Object", before));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(at)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Takes back the last edit; returns its label.
    pub fn undo(&mut self) -> Option<&'static str> {
        let (label, before) = self.undo.pop()?;
        let now = std::mem::replace(&mut self.scene, before);
        self.redo.push((label, now));
        Some(label)
    }

    pub fn redo(&mut self) -> Option<&'static str> {
        let (label, after) = self.redo.pop()?;
        let now = std::mem::replace(&mut self.scene, after);
        self.undo.push((label, now));
        Some(label)
    }

    /// The edits so far, oldest first.
    pub fn history(&self) -> Vec<&'static str> {
        self.undo.iter().map(|(l, _)| *l).collect()
    }
}

/// A cloud made from `scene`'s selection (for export of just that part).
pub fn selection_cloud(scene: &Scene) -> Cloud {
    let mut out = Cloud::new(scene.objects.iter().map(|o| o.cloud.sh_degree).max().unwrap_or(0));
    for o in &scene.objects {
        for i in o.selected() {
            out.push_from(&o.cloud, i);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::testing::grid;

    fn session() -> Session {
        Session::new(Scene::from_cloud("grid", grid(4)))
    }

    fn select_box(s: &mut Session, lo: V3, hi: V3) -> usize {
        s.apply(&Command::Select { object: 0, shape: Shape::Box { min: lo, max: hi }, mode: Mode::Replace }).unwrap().changed
    }

    #[test]
    fn selecting_by_shape_and_mode() {
        let mut s = session();
        assert_eq!(select_box(&mut s, [0.0; 3], [1.0, 1.0, 1.0]), 8);
        let add = s.apply(&Command::Select { object: 0, shape: Shape::Sphere { center: [3.0, 3.0, 3.0], radius: 0.5 }, mode: Mode::Add }).unwrap();
        assert_eq!(add.changed, 9);
        let rem = s.apply(&Command::Select { object: 0, shape: Shape::Box { min: [1.0, 1.0, 1.0], max: [0.0, 0.0, 0.0] }, mode: Mode::Remove }).unwrap();
        assert_eq!(rem.changed, 1);
        assert_eq!(s.apply(&Command::Select { object: 0, shape: Shape::Invert, mode: Mode::Replace }).unwrap().changed, 63);
        assert_eq!(s.apply(&Command::Select { object: 0, shape: Shape::None, mode: Mode::Replace }).unwrap().changed, 0);
        let few = s.apply(&Command::Select { object: 0, shape: Shape::Indices { list: vec![0, 5, 9999] }, mode: Mode::Replace }).unwrap();
        assert_eq!(few.changed, 2);
        assert_eq!(s.apply(&Command::Select { object: 0, shape: Shape::Opacity { below: 0.52 }, mode: Mode::Replace }).unwrap().changed, 1);
        assert_eq!(s.apply(&Command::Select { object: 0, shape: Shape::Size { above: 0.05 }, mode: Mode::Replace }).unwrap().changed, 64);
        assert!(s.apply(&Command::Select { object: 3, shape: Shape::All, mode: Mode::Replace }).is_err());
        assert!(!s.can_undo(), "selection is not an undo step");
    }

    #[test]
    fn crop_keeps_the_selection_and_floaters_go() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [1.0, 1.0, 1.0]);
        assert_eq!(s.apply(&Command::Crop { object: 0 }).unwrap().changed, 56);
        assert_eq!(s.scene.splat_count(), 8);
        s.undo();
        // one splat far away from the grid is a floater; the grid's own splats are not
        let mut far = grid(4);
        far.push([50.0; 3], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 0.9, [0.0; 3], &[0.0; 9]);
        let o = Object::new("t", far);
        assert_eq!(floaters(&o, 0.0, 1.5, 3), vec![64]);
        assert!(floaters(&o, 2.0, 1.5, 3).len() == 65, "everything is fainter than 2");
        assert!(s.apply(&Command::RemoveFloaters { object: 0, faint: 0.0, spacing: f32::NAN, neighbours: 3 }).is_err());
        let r = s.apply(&Command::RemoveFloaters { object: 0, faint: 0.0, spacing: 1.5, neighbours: 3 }).unwrap();
        assert_eq!(r.changed, 0, "a tidy grid has no floaters");
    }

    #[test]
    fn similar_colours_are_selected_together() {
        let mut s = session();
        let c = s.scene.objects[0].cloud.base_color(0);
        let all = s.apply(&Command::Select { object: 0, shape: Shape::Color { rgb: c, tolerance: 2.0 }, mode: Mode::Replace }).unwrap().changed;
        assert_eq!(all, 64);
        let some = s.apply(&Command::Select { object: 0, shape: Shape::Color { rgb: c, tolerance: 0.0 }, mode: Mode::Replace }).unwrap().changed;
        assert!(some >= 1 && some <= all);
        let centre = selection_centre(&s.scene).unwrap();
        assert!(centre.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn a_property_range_selects_like_a_histogram_bin() {
        let mut s = session();
        let r = s.apply(&Command::Select { object: 0, shape: Shape::Range { property: Property::X, min: 2.5, max: 9.0 }, mode: Mode::Replace }).unwrap();
        assert_eq!(r.changed, 16, "the x = 3 layer");
        let h = crate::data::histogram(&s.scene.objects[0], Property::Y, 4);
        let (lo, hi) = h.range(1);
        let r = s.apply(&Command::Select { object: 0, shape: Shape::Range { property: Property::Y, min: hi, max: lo }, mode: Mode::Replace }).unwrap();
        assert_eq!(r.changed as u32, h.counts[1], "a bin selects what it counts (bounds in any order)");
        let json = r#"{"cmd":"select","object":0,"shape":{"kind":"range","property":"brightness","min":0,"max":1}}"#;
        assert!(serde_json::from_str::<Command>(json).is_ok());
    }

    #[test]
    fn colour_adjustments_touch_the_selection_and_undo() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [0.0; 3]);
        let before = s.scene.objects[0].cloud.clone();
        let r = s.apply(&Command::AdjustColor { object: 0, brightness: 0.5, saturation: 1.0, hue_deg: 0.0, tint: [1.0; 3] }).unwrap();
        assert_eq!(r.changed, 1);
        let c = &s.scene.objects[0].cloud;
        assert!(c.base_color(0)[0] < before.base_color(0)[0]);
        assert_eq!(c.dc[1..], before.dc[1..], "only the selection changes");
        assert!(s.apply(&Command::AdjustColor { object: 0, brightness: f32::NAN, saturation: 1.0, hue_deg: 0.0, tint: [1.0; 3] }).is_err());
        assert!(s.apply(&Command::AdjustColor { object: 0, brightness: 1.0, saturation: 1.0, hue_deg: 0.0, tint: [99.0; 3] }).is_err());
        s.undo();
        assert_eq!(s.scene.objects[0].cloud, before);
        // with nothing selected the whole object changes
        s.apply(&Command::Select { object: 0, shape: Shape::None, mode: Mode::Replace }).unwrap();
        assert_eq!(s.apply(&Command::AdjustColor { object: 0, brightness: 1.0, saturation: 0.0, hue_deg: 0.0, tint: [1.0; 3] }).unwrap().changed, 64);
    }

    #[test]
    fn merging_moves_every_splat_into_one_object() {
        let mut s = session();
        s.add_object("second", grid(2)).unwrap();
        let r = s.apply(&Command::Merge { from: 0, into: 1 }).unwrap();
        assert_eq!(s.scene.objects.len(), 1);
        assert_eq!(r.object, Some(0));
        assert_eq!(s.scene.objects[0].len(), 72);
        assert_eq!(s.scene.objects[0].name, "second");
        assert!(s.apply(&Command::Merge { from: 0, into: 0 }).is_err());
        assert!(s.apply(&Command::Merge { from: 0, into: 5 }).is_err());
        s.undo();
        assert_eq!(s.scene.objects.len(), 2);
    }

    #[test]
    fn transforms_touch_only_the_selected_and_turn_their_colour() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [0.0; 3]);
        let before = s.scene.objects[0].cloud.clone();
        s.apply(&Command::Transform { object: 0, translate: [10.0, 0.0, 0.0], rotate_deg: [0.0, 90.0, 0.0], scale: 2.0 }).unwrap();
        let c = &s.scene.objects[0].cloud;
        assert_eq!(c.pos[0], [10.0, 0.0, 0.0], "a single splat turns about itself");
        assert!((c.scale[0][0] - 0.2).abs() < 1e-6);
        assert_ne!(c.rot[0], before.rot[0]);
        assert_ne!(c.sh_of(0), before.sh_of(0), "the view-dependent colour turned with it");
        assert_eq!(c.pos[1..], before.pos[1..]);
        assert_eq!(c.sh_of(7), before.sh_of(7));
        // a box of eight turns about its centre
        select_box(&mut s, [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]);
        s.apply(&Command::Transform { object: 0, translate: [0.0; 3], rotate_deg: [0.0, 0.0, 180.0], scale: 1.0 }).unwrap();
        let moved = &s.scene.objects[0].cloud;
        let at = before.pos.iter().position(|p| *p == [1.0, 1.0, 1.0]).unwrap();
        assert!(math::len(math::sub(moved.pos[at], [2.0, 2.0, 1.0])) < 1e-4, "{:?}", moved.pos[at]);
        assert!(s.apply(&Command::Transform { object: 0, translate: [f32::NAN, 0.0, 0.0], rotate_deg: [0.0; 3], scale: 1.0 }).is_err());
        assert!(s.apply(&Command::Transform { object: 0, translate: [0.0; 3], rotate_deg: [0.0; 3], scale: 0.0 }).is_err());
    }

    #[test]
    fn hidden_and_locked_splats_are_left_alone() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [1.0, 0.0, 0.0]);
        assert_eq!(s.apply(&Command::Hide { object: 0, hidden: true }).unwrap().changed, 2);
        assert_eq!(select_box(&mut s, [0.0; 3], [3.0, 0.0, 0.0]), 2, "the two hidden ones cannot be selected");
        s.apply(&Command::Lock { object: 0, locked: true }).unwrap();
        assert!(s.apply(&Command::Transform { object: 0, translate: [1.0, 0.0, 0.0], rotate_deg: [0.0; 3], scale: 1.0 }).is_err(), "locked splats do not move");
        assert_eq!(s.scene.to_cloud().len(), 62);
        assert_eq!(s.apply(&Command::Hide { object: 0, hidden: false }).unwrap().changed, 2);
        assert_eq!(s.apply(&Command::Lock { object: 0, locked: false }).unwrap().changed, 2);
        assert_eq!(s.scene.to_cloud().len(), 64);
    }

    #[test]
    fn split_and_duplicate_make_new_objects() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [1.0, 1.0, 1.0]);
        let dup = s.apply(&Command::Duplicate { object: 0, offset: [0.0, 5.0, 0.0] }).unwrap();
        assert_eq!((dup.changed, dup.object), (8, Some(1)));
        assert_eq!(s.scene.objects[0].len(), 64);
        assert_eq!(s.scene.objects[1].cloud.pos[0][1] - s.scene.objects[0].cloud.pos[0][1], 5.0);
        let split = s.apply(&Command::Split { object: 0, name: Some("Corner".into()) }).unwrap();
        assert_eq!(split.object, Some(2));
        assert_eq!((s.scene.objects[0].len(), s.scene.objects[2].len()), (56, 8));
        assert_eq!(s.scene.objects[2].name, "Corner");
        assert_eq!(s.scene.objects[0].count(SELECTED), 0);
        // with nothing selected, duplicate copies the whole object
        let all = s.apply(&Command::Duplicate { object: 0, offset: [0.0; 3] }).unwrap();
        assert_eq!(all.changed, 56);
        assert!(s.apply(&Command::Split { object: 0, name: None }).is_err());
    }

    #[test]
    fn delete_opacity_cameras_and_objects() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [1.0, 0.0, 0.0]);
        s.apply(&Command::SetOpacity { object: 0, factor: 0.5 }).unwrap();
        assert!((s.scene.objects[0].cloud.opacity[0] - 0.25).abs() < 1e-6);
        assert_eq!(s.apply(&Command::Delete { object: 0 }).unwrap().changed, 2);
        assert_eq!(s.scene.objects[0].len(), 62);
        s.apply(&Command::AddCamera { name: "A".into(), pos: [0.0, 1.0, 2.0], rot: [1.0, 0.0, 0.0, 0.0], fov_deg: f32::NAN }).unwrap();
        assert_eq!(s.scene.cameras[0].fov_deg, 50.0);
        assert!(s.apply(&Command::RemoveCamera { index: 4 }).is_err());
        s.apply(&Command::Rename { object: 0, name: "  Room\n".into() }).unwrap();
        s.apply(&Command::SetVisible { object: 0, visible: false }).unwrap();
        assert_eq!((s.scene.objects[0].name.as_str(), s.scene.to_cloud().len()), ("Room", 0));
        s.apply(&Command::RemoveObject { object: 0 }).unwrap();
        assert!(s.scene.objects.is_empty());
    }

    #[test]
    fn undo_and_redo_walk_the_history() {
        let mut s = session();
        select_box(&mut s, [0.0; 3], [0.0; 3]);
        s.apply(&Command::Transform { object: 0, translate: [0.0, 0.0, 9.0], rotate_deg: [0.0; 3], scale: 1.0 }).unwrap();
        s.apply(&Command::Delete { object: 0 }).unwrap();
        assert_eq!(s.history(), vec!["Transform Splats", "Delete Splats"]);
        assert_eq!(s.scene.objects[0].len(), 63);
        assert_eq!(s.undo(), Some("Delete Splats"));
        assert_eq!(s.scene.objects[0].len(), 64);
        assert_eq!(s.undo(), Some("Transform Splats"));
        assert_eq!(s.scene.objects[0].cloud.pos[0], [0.0; 3]);
        assert_eq!(s.undo(), None);
        assert_eq!(s.redo(), Some("Transform Splats"));
        assert_eq!(s.scene.objects[0].cloud.pos[0], [0.0, 0.0, 9.0]);
        s.apply(&Command::Rename { object: 0, name: "x".into() }).unwrap();
        assert!(!s.can_redo(), "a new edit drops the redo steps");
        for _ in 0..(MAX_UNDO + 5) {
            s.apply(&Command::Rename { object: 0, name: "y".into() }).unwrap();
        }
        assert_eq!(s.history().len(), MAX_UNDO);
    }

    #[test]
    fn added_objects_are_an_undo_step() {
        let mut s = session();
        let at = s.add_object("Trained", grid(2)).unwrap();
        assert_eq!((at, s.scene.objects.len()), (1, 2));
        assert_eq!(s.undo(), Some("Add Object"));
        assert_eq!(s.scene.objects.len(), 1);
    }

    #[test]
    fn scale_ground_and_origin_place_the_scene_in_the_world() {
        let mut s = session();
        s.apply(&Command::AddNote { pos: [3.0, 0.0, 0.0], text: "Door".into() }).unwrap();
        s.apply(&Command::AddCamera { name: "A".into(), pos: [0.0, 0.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0], fov_deg: 50.0 }).unwrap();
        // a known 1.5 unit step is really 3 m: everything doubles
        s.apply(&Command::SetScale { from: [0.0; 3], to: [1.5, 0.0, 0.0], length: 3.0 }).unwrap();
        assert!(s.scene.in_metres);
        assert_eq!(s.scene.objects[0].cloud.pos[63], [6.0, 6.0, 6.0]);
        assert!((s.scene.objects[0].cloud.scale[0][0] - 0.2).abs() < 1e-6);
        assert_eq!((s.scene.annotations[0].pos, s.scene.cameras[0].pos), ([6.0, 0.0, 0.0], [0.0, 0.0, 6.0]));
        assert!(s.apply(&Command::SetScale { from: [1.0; 3], to: [1.0; 3], length: 1.0 }).is_err());
        assert!(s.apply(&Command::SetScale { from: [0.0; 3], to: [1.0; 3], length: -1.0 }).is_err());
        // a tilted floor made level: tip the scene, then level it from three points that were on the floor
        let mut tilted = session();
        tilted.apply(&Command::Select { object: 0, shape: Shape::All, mode: Mode::Replace }).unwrap();
        tilted.apply(&Command::Transform { object: 0, translate: [0.0, 5.0, 0.0], rotate_deg: [30.0, 0.0, 12.0], scale: 1.0 }).unwrap();
        let on_floor: Vec<V3> = [0usize, 3 * 16, 3].iter().map(|i| tilted.scene.objects[0].cloud.pos[*i]).collect();
        tilted.apply(&Command::LevelGround { points: [on_floor[0], on_floor[1], on_floor[2]] }).unwrap();
        let pos = &tilted.scene.objects[0].cloud.pos;
        assert!(pos[0].iter().all(|v| v.abs() < 1e-4), "the first point is the origin: {:?}", pos[0]);
        assert!(pos[3 * 16][1].abs() < 1e-3 && pos[3][1].abs() < 1e-3, "the floor is level: {:?} {:?}", pos[3 * 16], pos[3]);
        assert!(tilted.apply(&Command::LevelGround { points: [[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]] }).is_err());
        // origin and location
        tilted.apply(&Command::SetOrigin { pos: [1.0, 0.0, 0.0] }).unwrap();
        assert!((pos_x(&tilted) + 1.0).abs() < 1e-3);
        tilted.apply(&Command::SetLocation { lat: 47.5, lon: 19.0, alt: 100.0 }).unwrap();
        assert!(tilted.scene.geo.is_some());
        assert!(tilted.apply(&Command::SetLocation { lat: 99.0, lon: 0.0, alt: 0.0 }).is_err());
        tilted.apply(&Command::ClearLocation).unwrap();
        assert!(tilted.scene.geo.is_none());
        // notes
        assert!(s.apply(&Command::AddNote { pos: [0.0; 3], text: " \n".into() }).is_err());
        assert!(s.apply(&Command::RemoveNote { index: 3 }).is_err());
        s.apply(&Command::RemoveNote { index: 0 }).unwrap();
        assert!(s.scene.annotations.is_empty());
        assert_eq!(s.undo(), Some("Remove Note"));
    }

    fn pos_x(s: &Session) -> f32 {
        s.scene.objects[0].cloud.pos[0][0]
    }

    #[test]
    fn commands_read_from_json() {
        let c: Command = serde_json::from_str(r#"{"cmd":"select","object":0,"shape":{"kind":"box","min":[0,0,0],"max":[1,1,1]}}"#).unwrap();
        assert!(matches!(c, Command::Select { mode: Mode::Replace, .. }));
        let c: Command = serde_json::from_str(r#"{"cmd":"transform","object":1,"translate":[0,1,0]}"#).unwrap();
        assert_eq!(c, Command::Transform { object: 1, translate: [0.0, 1.0, 0.0], rotate_deg: [0.0; 3], scale: 1.0 });
        let c: Command = serde_json::from_str(r#"{"cmd":"hide","object":0}"#).unwrap();
        assert_eq!(c, Command::Hide { object: 0, hidden: true });
        assert!(serde_json::from_str::<Command>(r#"{"cmd":"explode"}"#).is_err());
    }
}
