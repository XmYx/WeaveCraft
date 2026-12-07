//! 4D (dynamic) splat clips in the Splat View: build one from a folder of per-frame splat files,
//! open a `.4dgs` clip, edit it over time and save it again, simplify it and compare the result.
//!
//! The [`Editor`] keeps the source clip and a non-destructive `weavecraft_splat4d::EditList`
//! with its own undo history. The viewer shows the clip with the edit operations applied (in
//! source time, so ranges and selections line up with what is seen); the trim, speed and reverse
//! apply when the clip is saved. Selections are splat ids, so a selection made on one frame
//! follows the same splats through the whole clip.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use weavecraft_nodes::{Image, OrbitView, Splat, Splats, render_orbit};
use weavecraft_splat_format::{Cloud, SH_C0};
use weavecraft_splat4d::{BuildOptions, Clip, EditList, EditOp, Gaussian, SaveOptions, SimplifyOptions, SplatId, bake, build_clip, export_4dgs, simplify};

use crate::SplatError;
use crate::scene::Scene;

/// The most frames read from a folder.
pub const MAX_FRAMES: usize = 2000;
/// The most edit steps kept for undo.
const MAX_UNDO: usize = 100;

fn err(e: impl std::fmt::Display) -> SplatError {
    SplatError::Io(e.to_string())
}

/// The splat files of a folder (`.ply`, `.compressed.ply`, `.spz`, `.glb`), in name order.
pub fn frame_files(dir: &Path) -> Result<Vec<PathBuf>, SplatError> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| SplatError::Io(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && weavecraft_splat_format::Format::from_path(p).is_some())
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(SplatError::Invalid("the folder has no splat files"));
    }
    if files.len() > MAX_FRAMES {
        return Err(SplatError::Invalid("the folder has more frames than a clip may hold"));
    }
    Ok(files)
}

/// A splat file's splats as 4D gaussians (base colour, no view dependence).
fn gaussians(cloud: &Cloud) -> Vec<Gaussian> {
    (0..cloud.len())
        .filter_map(|i| {
            let (Some(&pos), Some(&scale), Some(&rot), Some(&opacity)) = (cloud.pos.get(i), cloud.scale.get(i), cloud.rot.get(i), cloud.opacity.get(i)) else {
                return None;
            };
            Gaussian { pos, scale, rot, color: cloud.base_color(i), opacity }.sanitized()
        })
        .collect()
}

/// Builds a clip from per-frame splat files at `fps`, matching splats from frame to frame
/// (nearest neighbour with colour), with births and deaths faded and motion smoothed.
/// `progress(done, total)` is called per file read; `false` stops.
pub fn build_from_folder(dir: &Path, fps: f64, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<Clip, SplatError> {
    let files = frame_files(dir)?;
    let mut frames = Vec::with_capacity(files.len());
    for (k, f) in files.iter().enumerate() {
        let cloud = weavecraft_splat_format::read_file(f).map_err(|e| SplatError::Io(format!("{}: {e}", f.display())))?;
        frames.push(gaussians(&cloud));
        if !progress(k + 1, files.len()) {
            return Err(SplatError::Invalid("stopped"));
        }
    }
    build_clip(&frames, fps.clamp(1.0, 240.0), &BuildOptions::default()).map_err(err)
}

/// One frame of `clip` at clip time `t` as a scene, and the id of each splat in it (in order),
/// leaving out `hidden`.
pub fn frame_scene(clip: &Clip, t: f64, hidden: &BTreeSet<SplatId>) -> (Scene, Vec<SplatId>) {
    let mut cloud = Cloud::new(0);
    let mut ids = Vec::new();
    for (id, g) in clip.sample(t) {
        if hidden.contains(&id) {
            continue;
        }
        let dc = g.color.map(|c| (c.clamp(0.0, 1.0) - 0.5) / SH_C0);
        cloud.push(g.pos, g.scale, g.rot, g.opacity.clamp(0.0, 1.0), dc, &[]);
        ids.push(id);
    }
    (Scene::from_cloud("4D clip", cloud), ids)
}

/// The CPU reference renderer from one orbit view, for clip comparisons.
pub struct OrbitRender {
    pub view: OrbitView,
    pub background: f32,
}

impl weavecraft_splat4d::Render for OrbitRender {
    fn render(&self, splats: &[Gaussian], width: usize, height: usize) -> Vec<[f32; 4]> {
        let items = splats.iter().map(|g| Splat { pos: g.pos, scale: g.scale, rot: g.rot, color: g.color, opacity: g.opacity }).collect();
        render_orbit(&Splats { items }, &self.view, width as u32, height as u32, self.background).px
    }
}

/// Which clip the viewer shows while comparing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    /// The edited clip.
    #[default]
    A,
    /// The simplified clip.
    B,
    /// How much A and B differ, pixel by pixel.
    Difference,
}

impl Show {
    pub const ALL: [Show; 3] = [Show::A, Show::B, Show::Difference];

    pub fn label(self) -> &'static str {
        match self {
            Show::A => "Edited (A)",
            Show::B => "Simplified (B)",
            Show::Difference => "Difference",
        }
    }
}

/// A clip open for editing.
pub struct Editor {
    pub source: Clip,
    pub edits: EditList,
    /// The source with the edit operations applied (not the trim, speed or reverse).
    pub preview: Clip,
    /// The simplified clip, to compare against.
    pub simplified: Option<Clip>,
    undo: Vec<EditList>,
    redo: Vec<EditList>,
}

/// The edit list's operations only: what the viewer shows in source time.
fn ops_only(e: &EditList) -> EditList {
    EditList { ops: e.ops.clone(), ..EditList::default() }
}

impl Editor {
    pub fn new(source: Clip) -> Result<Editor, SplatError> {
        source.validate().map_err(err)?;
        let preview = source.clone();
        Ok(Editor { source, edits: EditList::default(), preview, simplified: None, undo: Vec::new(), redo: Vec::new() })
    }

    /// Opens a `.4dgs` file.
    pub fn open(path: &Path) -> Result<Editor, SplatError> {
        Editor::new(weavecraft_nodes::clip4d::read_clip(path).map_err(SplatError::Io)?)
    }

    /// The source clip's length in seconds.
    pub fn duration(&self) -> f64 {
        self.source.duration
    }

    /// Changes the edit list, one undo step. A change that makes the list unusable (an empty
    /// trim, an operation that removes everything) is refused and leaves it as it was.
    pub fn edit(&mut self, change: impl FnOnce(&mut EditList)) -> Result<(), SplatError> {
        let mut next = self.edits.clone();
        change(&mut next);
        let preview = bake(&self.source, &ops_only(&next)).map_err(err)?;
        // the whole list must bake too (trim, speed, reverse)
        bake(&self.source, &next).map_err(err)?;
        self.undo.push(std::mem::replace(&mut self.edits, next));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.preview = preview;
        Ok(())
    }

    pub fn add_op(&mut self, op: EditOp) -> Result<(), SplatError> {
        self.edit(|e| e.ops.push(op))
    }

    fn restore(&mut self, list: EditList) {
        if let Ok(p) = bake(&self.source, &ops_only(&list)) {
            self.preview = p;
        }
        self.edits = list;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        let now = std::mem::replace(&mut self.edits, prev.clone());
        self.redo.push(now);
        self.restore(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        let now = std::mem::replace(&mut self.edits, next.clone());
        self.undo.push(now);
        self.restore(next);
        true
    }

    /// The splats hidden at source time `t`.
    pub fn hidden_at(&self, t: f64) -> BTreeSet<SplatId> {
        self.edits.hidden_at(&self.source, t).unwrap_or_default()
    }

    /// The frame the viewer shows at source time `t`.
    pub fn frame(&self, show: Show, t: f64) -> (Scene, Vec<SplatId>) {
        match (show, &self.simplified) {
            (Show::B, Some(b)) => frame_scene(b, t, &BTreeSet::new()),
            _ => frame_scene(&self.preview, t, &self.hidden_at(t)),
        }
    }

    /// Saves the clip with every edit baked in (trim, speed and reverse too) as `.4dgs`.
    pub fn save(&self, path: &Path) -> Result<usize, SplatError> {
        let bytes = export_4dgs(&self.source, &self.edits, &SaveOptions::default()).map_err(err)?;
        craft_atomic::atomic_write(path, &bytes).map_err(|e| SplatError::Io(format!("{}: {e}", path.display())))?;
        Ok(bytes.len())
    }

    /// Simplifies the edited clip in sections to about `keep` of its splats; the result is B.
    pub fn simplify(&mut self, keep: f32, section_seconds: f64) -> Result<usize, SplatError> {
        let o = SimplifyOptions { target_ratio: keep.clamp(0.01, 1.0), section_seconds: section_seconds.clamp(0.1, 600.0), ..SimplifyOptions::default() };
        let b = simplify(&self.preview, &o, &mut |_, _| true).map_err(err)?;
        let n = b.tracks.len();
        self.simplified = Some(b);
        Ok(n)
    }

    /// The difference between A and B at source time `t` from `view` (brightened so small changes
    /// show), and how alike they look (SSIM, 1 is the same).
    pub fn compare(&self, t: f64, view: &OrbitView, w: u32, h: u32) -> Option<(Image, f64)> {
        let b = self.simplified.as_ref()?;
        let r = OrbitRender { view: *view, background: 0.0 };
        let c = weavecraft_splat4d::compare(&self.preview, b, t, &r, w as usize, h as usize).ok()?;
        let px = c.difference.pixels.iter().map(|p| [(p[0] * 4.0).min(1.0), (p[1] * 4.0).min(1.0), (p[2] * 4.0).min(1.0), 1.0]).collect();
        Some((Image { width: c.difference.width as u32, height: c.difference.height as u32, px }, c.ssim))
    }

    /// SSIM between A and B at `samples` times spread over the clip: (time, similarity).
    pub fn similarity(&self, view: &OrbitView, w: u32, h: u32, samples: usize) -> Option<Vec<(f64, f64)>> {
        let b = self.simplified.as_ref()?;
        let n = samples.clamp(2, 200);
        let times: Vec<f64> = (0..n).map(|k| self.source.duration * k as f64 / (n - 1) as f64).collect();
        let r = OrbitRender { view: *view, background: 0.0 };
        weavecraft_splat4d::similarity_over_time(&self.preview, b, &times, &r, w as usize, h as usize).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat4d::{Selection, TimeRange, Transform};

    /// Twenty splats in a row drifting along +x for a second.
    fn drifting() -> Clip {
        use weavecraft_splat4d::clip::{Key, Track};
        let tracks: Vec<Track> = (0..20u32)
            .map(|k| Track {
                id: SplatId(k),
                keys: (0..10)
                    .map(|f| Key {
                        t: f64::from(f) / 10.0,
                        g: Gaussian {
                            pos: [k as f32 * 0.2 + f as f32 * 0.01, 0.0, 0.0],
                            scale: [0.05; 3],
                            rot: [1.0, 0.0, 0.0, 0.0],
                            color: [0.6, 0.3, 0.1],
                            opacity: 0.9,
                        },
                    })
                    .collect(),
                end: 1.0,
            })
            .collect();
        Clip::from_tracks(10.0, 1.0, tracks).unwrap()
    }

    #[test]
    fn edits_over_time_follow_the_selected_splats_and_undo() {
        let mut e = Editor::new(drifting()).unwrap();
        let (frame, ids) = e.frame(Show::A, 0.1);
        assert_eq!(frame.splat_count(), 20);
        let picked: Vec<SplatId> = ids[..5].to_vec();
        let range = Some(TimeRange { start: 0.5, end: 1.0 });
        e.add_op(EditOp::Delete { selection: Selection::Ids(picked), range }).unwrap();
        assert_eq!(e.frame(Show::A, 0.2).0.splat_count(), 20, "before the range they are there");
        assert_eq!(e.frame(Show::A, 0.7).0.splat_count(), 15, "inside it they are gone");
        e.add_op(EditOp::Hide { selection: Selection::Ids(ids[5..7].to_vec()), range: None }).unwrap();
        assert_eq!(e.frame(Show::A, 0.2).0.splat_count(), 18);
        let moved = Transform::translate([0.0, 5.0, 0.0]);
        e.add_op(EditOp::Transform { selection: Selection::Ids(ids[10..12].to_vec()), range: None, transform: moved }).unwrap();
        assert!(e.frame(Show::A, 0.2).0.objects[0].cloud.pos.iter().any(|p| p[1] > 4.0));
        e.edit(|l| {
            l.trim_in = Some(0.2);
            l.reverse = true;
        })
        .unwrap();
        assert!(e.edit(|l| l.trim_out = Some(0.1)).is_err(), "an empty trim is refused");
        assert!(e.undo() && e.undo() && e.undo());
        assert_eq!(e.frame(Show::A, 0.2).0.splat_count(), 20);
        assert!(e.redo());
        let path = std::env::temp_dir().join(format!("weavecraft-splat-clip4d-{}.4dgs", std::process::id()));
        assert!(e.save(&path).unwrap() > 0);
        let back = Editor::open(&path).unwrap();
        assert!(back.duration() > 0.0);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_folder_of_frames_becomes_a_clip_and_simplifying_is_compared() {
        let dir = std::env::temp_dir().join(format!("weavecraft-splat-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..4 {
            let mut c = Cloud::new(0);
            for k in 0..30 {
                c.push([k as f32 * 0.1, f as f32 * 0.02, 0.0], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 0.8, [0.2, 0.1, 0.0], &[]);
            }
            weavecraft_splat_format::write_file(&c, &dir.join(format!("frame_{f:03}.spz"))).unwrap();
        }
        let clip = build_from_folder(&dir, 24.0, &mut |_, _| true).unwrap();
        assert!(clip.duration > 0.0 && !clip.tracks.is_empty());
        let mut e = Editor::new(clip).unwrap();
        e.simplify(0.3, 1.0).unwrap();
        let b = e.frame(Show::B, 0.05).0.splat_count();
        assert!(b > 0 && b < e.frame(Show::A, 0.05).0.splat_count(), "B has fewer splats");
        let view = crate::frame(e.frame(Show::A, 0.0).0.bounds(), 50.0);
        let (img, ssim) = e.compare(0.05, &view, 48, 32).unwrap();
        assert_eq!((img.width, img.height), (48, 32));
        assert!((0.0..=1.0).contains(&ssim));
        assert_eq!(e.similarity(&view, 48, 32, 3).unwrap().len(), 3);
        assert!(build_from_folder(&dir.join("none"), 24.0, &mut |_, _| true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
