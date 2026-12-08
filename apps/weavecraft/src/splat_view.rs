//! The Splat workspace: a viewer with an orbit camera over a splat scene, and the Selection panel
//! beside it.
//!
//! Mouse in the viewer: drag to orbit, right or middle drag to pan, wheel to zoom, double-click
//! to frame the scene. With the Select tool a click picks the splat under the pointer (Shift adds,
//! Ctrl removes) and a drag draws a box around the splats to select. Keys: F frames, A selects
//! all, I inverts, D clears the measurement or the selection, H hides the selection, L locks it, Delete removes it, and Undo
//! and Redo take back and redo scene edits. Every edit is a `weavecraft_splat::Command`, the same
//! commands the MCP tools send.
//!
//! The picture comes from the CPU reference renderer, at most 720 pixels on its long side and
//! only when something it shows has changed; the wgpu renderer replaces it later.

use std::path::Path;

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_splat::{Command, Mode, OrbitView, Segment, Session, Shape, ViewSettings};

use crate::app::WeaveApp;

/// The longest side of the picture the viewer draws on the processor, in pixels.
const MAX_PICTURE: f32 = 720.0;
/// The longest side of the picture the viewer draws on the graphics card, in pixels.
const MAX_GPU_PICTURE: f32 = 1920.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// Drag to orbit.
    #[default]
    Orbit,
    /// Click or box-select splats.
    Select,
    /// Click points to measure distances and angles.
    Measure,
    /// Click to pin a note.
    Note,
}

impl Tool {
    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Tool::Orbit => "Orbit Tool",
            Tool::Select => "Select Tool",
            Tool::Measure => "Measure Tool",
            Tool::Note => "Note Tool",
        }
    }
}

/// How the Select tool picks splats. A plain click always picks the splat under the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectKind {
    /// Drag a box.
    #[default]
    Box,
    /// Drag a free-hand outline.
    Lasso,
    /// Click corners; double-click or Close Polygon selects inside.
    Polygon,
    /// Paint over splats.
    Brush,
    /// Click a splat: everything within the radius of it.
    Sphere,
    /// Click a splat: everything of a similar colour.
    Colour,
}

impl SelectKind {
    pub const ALL: [SelectKind; 6] = [SelectKind::Box, SelectKind::Lasso, SelectKind::Polygon, SelectKind::Brush, SelectKind::Sphere, SelectKind::Colour];

    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            SelectKind::Box => "Box Select",
            SelectKind::Lasso => "Lasso Select",
            SelectKind::Polygon => "Polygon Select",
            SelectKind::Brush => "Brush Select",
            SelectKind::Sphere => "Sphere Select",
            SelectKind::Colour => "Colour Select",
        }
    }
}

/// How Export Web Viewer writes the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WebForm {
    /// One HTML file with everything inside: works from disk.
    #[default]
    OneFile,
    /// The page plus level-of-detail files beside it, fetched coarse to fine: for a web server.
    Streamed,
    /// One zip of the page and its level files.
    Zip,
}

impl WebForm {
    pub const ALL: [WebForm; 3] = [WebForm::OneFile, WebForm::Streamed, WebForm::Zip];

    pub fn label(self) -> &'static str {
        match self {
            WebForm::OneFile => "One HTML file",
            WebForm::Streamed => "Page and level files (web server)",
            WebForm::Zip => "Zip of page and level files",
        }
    }
}

/// The transform handles drawn at the selection's centre with the Select tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gizmo {
    #[default]
    Off,
    Move,
    Turn,
    Scale,
}

impl Gizmo {
    pub const ALL: [Gizmo; 4] = [Gizmo::Off, Gizmo::Move, Gizmo::Turn, Gizmo::Scale];

    pub fn label(self) -> &'static str {
        match self {
            Gizmo::Off => "No Handles",
            Gizmo::Move => "Move Handles",
            Gizmo::Turn => "Turn Handles",
            Gizmo::Scale => "Scale Handles",
        }
    }
}

/// A handle drag in progress: the axis and the transform it would apply.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandleDrag {
    pub axis: usize,
    pub translate: [f32; 3],
    pub rotate_deg: [f32; 3],
    pub scale: f32,
}

/// A 4D clip in the Splat View: the editor, where in it the viewer is, and the section's settings.
pub struct ClipUi {
    pub editor: weavecraft_splat::clip4d::Editor,
    /// Source-clip time shown, in seconds.
    pub time: f64,
    pub playing: bool,
    pub show: weavecraft_splat::clip4d::Show,
    /// The id of each splat in the shown frame.
    pub ids: Vec<weavecraft_splat4d::SplatId>,
    /// Bumped by every edit, undo, redo and simplify, so the frame is rebuilt.
    pub generation: u64,
    shown: Option<(f64, weavecraft_splat::clip4d::Show, u64)>,
    /// The time range edits apply to (seconds); the whole clip when both are 0.
    pub range: [f64; 2],
    pub move_by: [f32; 3],
    pub speed: f64,
    pub keep: f32,
    pub section_seconds: f64,
    /// Similarity of A and B over time.
    pub similarity: Option<Vec<(f64, f64)>>,
    pub save_path: String,
}

impl ClipUi {
    fn new(editor: weavecraft_splat::clip4d::Editor, save_path: String) -> ClipUi {
        ClipUi {
            editor,
            time: 0.0,
            playing: false,
            show: weavecraft_splat::clip4d::Show::A,
            ids: Vec::new(),
            generation: 0,
            shown: None,
            range: [0.0, 0.0],
            move_by: [0.0; 3],
            speed: 1.0,
            keep: 0.5,
            section_seconds: 2.0,
            similarity: None,
            save_path,
        }
    }
}

/// Where a render job is, shared with its thread.
#[derive(Default)]
pub struct RenderProgress {
    pub done: usize,
    pub total: usize,
    pub stop: bool,
    pub result: Option<Result<weavecraft_splat::render::Rendered, String>>,
}

/// The Render section: what to write and how, and the job running now.
pub struct RenderUi {
    pub output: weavecraft_splat::render::Output,
    pub path_motion: bool,
    pub turn_deg: f32,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub fps: u32,
    pub aperture: f32,
    pub focus: f32,
    pub shutter_deg: f32,
    pub samples: u32,
    pub path: String,
    pub job: Option<std::sync::Arc<std::sync::Mutex<RenderProgress>>>,
}

impl Default for RenderUi {
    fn default() -> Self {
        RenderUi {
            output: weavecraft_splat::render::Output::Still,
            path_motion: false,
            turn_deg: 360.0,
            width: 1280,
            height: 720,
            frames: 120,
            fps: 30,
            aperture: 0.0,
            focus: 0.0,
            shutter_deg: 0.0,
            samples: 16,
            path: "render.png".to_string(),
            job: None,
        }
    }
}

fn lock_progress(m: &std::sync::Mutex<RenderProgress>) -> std::sync::MutexGuard<'_, RenderProgress> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the picture on the texture was drawn from.
#[derive(Clone, PartialEq)]
struct Shown {
    revision: u64,
    view: OrbitView,
    settings: ViewSettings,
    size: [u32; 2],
    accent: [u8; 3],
}

pub struct SplatUi {
    pub session: Session,
    pub settings: ViewSettings,
    pub view: OrbitView,
    pub tool: Tool,
    /// Bumped by every change to the scene or its selection, so the picture is redrawn.
    pub revision: u64,
    /// The object the panel's commands work on.
    pub active: usize,
    pub open_path: String,
    pub export_path: String,
    pub selected_only: bool,
    pub faint: f32,
    pub large: f32,
    pub translate: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: f32,
    /// The points picked with the Measure tool.
    pub measure: Vec<[f32; 3]>,
    pub note_text: String,
    pub known_length: f32,
    pub geo: [f64; 3],
    pub collision_path: String,
    pub web_path: String,
    /// The web viewer's form: one file, a page with level files, or a zip of both.
    pub web_form: WebForm,
    pub cell: f32,
    pub agent_height: f32,
    /// The active object's new name, typed in the Objects section.
    pub rename: String,
    /// The object the active one merges into.
    pub merge_into: usize,
    /// A second splat file to add as an object.
    pub add_path: String,
    /// The COLMAP text folder Import Cameras reads.
    pub cameras_path: String,
    /// Adjust Colour: brightness and saturation factors, hue turn (degrees), tint per channel.
    pub brightness: f32,
    pub saturation: f32,
    pub hue_deg: f32,
    pub tint: [f32; 3],
    pub select_kind: SelectKind,
    /// The lasso or polygon outline so far, in screen points.
    pub outline: Vec<Pos2>,
    /// The brush radius in screen points.
    pub brush: f32,
    /// Sphere Select's radius, in scene units.
    pub sphere_radius: f32,
    /// Colour Select's tolerance (distance in RGB, 0..1).
    pub tolerance: f32,
    pub gizmo: Gizmo,
    pub handle: Option<HandleDrag>,
    /// Close Polygon was pressed: the viewer selects inside the outline on its next frame.
    pub close_polygon: bool,
    /// Remove Floaters: the neighbourhood size (scene units) and how many neighbours a splat needs.
    pub floater_spacing: f32,
    pub floater_neighbours: usize,
    /// The Splat Data section: property, bins and the value range to select.
    pub data_property: weavecraft_splat::data::Property,
    pub data_bins: usize,
    pub data_range: [f32; 2],
    data_drag: Option<f32>,
    /// The Render section's settings and its running job.
    pub render: RenderUi,
    /// Playing the camera path in the viewer: how far along it is (0..1).
    pub path_play: Option<f32>,
    /// The 4D clip open for editing, and the file or folder the section opens or builds from.
    pub clip: Option<ClipUi>,
    pub clip_path: String,
    pub clip_fps: f64,
    /// The graphics-card viewer, and how the last frame was drawn (`None`: on the processor).
    pub gpu: weavecraft_splat::gpu::GpuView,
    pub drawn: Option<weavecraft_splat::gpu::Drawn>,
    /// The histogram bar the keyboard is on.
    data_bin: usize,
    texture: Option<egui::TextureHandle>,
    shown: Option<Shown>,
    marquee: Option<Pos2>,
}

impl Default for SplatUi {
    fn default() -> Self {
        SplatUi {
            session: Session::default(),
            settings: ViewSettings::default(),
            view: OrbitView::default(),
            tool: Tool::Orbit,
            revision: 0,
            active: 0,
            open_path: String::new(),
            export_path: "export.spz".to_string(),
            selected_only: false,
            faint: 0.1,
            large: 0.5,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: 1.0,
            measure: Vec::new(),
            note_text: "Note".to_string(),
            known_length: 1.0,
            geo: [0.0; 3],
            collision_path: "collision.wcvx".to_string(),
            web_path: "viewer.html".to_string(),
            web_form: WebForm::OneFile,
            cell: 0.1,
            agent_height: 1.7,
            rename: String::new(),
            merge_into: 0,
            add_path: String::new(),
            cameras_path: String::new(),
            brightness: 1.0,
            saturation: 1.0,
            hue_deg: 0.0,
            tint: [1.0; 3],
            select_kind: SelectKind::Box,
            outline: Vec::new(),
            brush: 24.0,
            sphere_radius: 0.5,
            tolerance: 0.1,
            gizmo: Gizmo::Off,
            handle: None,
            close_polygon: false,
            floater_spacing: 0.2,
            floater_neighbours: 3,
            data_property: weavecraft_splat::data::Property::Opacity,
            data_bins: 48,
            data_range: [0.0, 0.0],
            data_drag: None,
            render: RenderUi::default(),
            path_play: None,
            clip: None,
            clip_path: String::new(),
            clip_fps: 24.0,
            gpu: weavecraft_splat::gpu::GpuView::default(),
            drawn: None,
            data_bin: 0,
            texture: None,
            shown: None,
            marquee: None,
        }
    }
}

impl SplatUi {
    pub fn has_scene(&self) -> bool {
        self.session.scene.splat_count() > 0
    }

    pub fn can_undo(&self) -> bool {
        self.session.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.session.can_redo()
    }

    /// Shows `scene`, framed.
    pub fn set_scene(&mut self, scene: weavecraft_splat::Scene) {
        self.view = weavecraft_splat::frame(scene.bounds(), self.settings.fov_deg);
        self.session.replace(scene);
        self.active = 0;
        self.measure.clear();
        self.revision += 1;
    }

    pub fn frame(&mut self) {
        self.view = weavecraft_splat::frame(self.session.scene.bounds(), self.settings.fov_deg);
        self.revision += 1;
    }

    /// Opens a PLY, compressed PLY, SPZ or glTF (.glb) file.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let scene = weavecraft_splat::open(path).map_err(|e| e.to_string())?;
        self.set_scene(scene);
        Ok(())
    }

    /// Adds the splats of another PLY, compressed PLY, SPZ or glTF (.glb) file as a new object (one undo step,
    /// "Add Object"), so two scenes can be lined up and merged. Returns the new object.
    pub fn add_file(&mut self, path: &Path) -> Result<usize, String> {
        let scene = weavecraft_splat::open(path).map_err(|e| e.to_string())?;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Scene").to_string();
        let at = self.session.add_object(&name, scene.to_cloud()).map_err(|e| e.to_string())?;
        self.active = at;
        self.revision += 1;
        Ok(at)
    }

    pub fn load_sample(&mut self) {
        self.set_scene(weavecraft_splat::demo::scene());
    }

    /// Applies a command; the picture is redrawn either way. Returns what it did, or why not.
    pub fn run(&mut self, cmd: &Command) -> Result<weavecraft_splat::Applied, String> {
        self.revision += 1;
        self.session.apply(cmd).map_err(|e| e.to_string())
    }

    pub fn undo(&mut self) -> Option<&'static str> {
        self.revision += 1;
        self.session.undo()
    }

    pub fn redo(&mut self) -> Option<&'static str> {
        self.revision += 1;
        self.session.redo()
    }
}

// --- the scene kept with the document ---

/// The scene's description in the document's data folder.
const KEPT_JSON: &str = "splat-scene.json";
/// What every splat and flag file of the kept scene starts with.
const KEPT_PREFIX: &str = "splat-scene-";
/// The version of [`KEPT_JSON`] written.
const KEPT_VERSION: u32 = 1;
/// The largest scene description read.
const MAX_KEPT_JSON: u64 = 64 << 20;
/// The most splats a kept scene brings back, over all its objects.
const MAX_KEPT_SPLATS: usize = 1 << 25;
/// The largest splat file of a kept scene read.
const MAX_KEPT_FILE: u64 = 4 << 30;
/// The longest note kept.
const MAX_NOTE_CHARS: usize = 4000;

#[derive(serde::Serialize, serde::Deserialize)]
struct KeptScene {
    version: u32,
    #[serde(default)]
    objects: Vec<KeptObject>,
    #[serde(default)]
    annotations: Vec<weavecraft_splat::Annotation>,
    #[serde(default)]
    cameras: Vec<weavecraft_splat::CameraPose>,
    #[serde(default)]
    geo: Option<weavecraft_splat::GeoAnchor>,
    #[serde(default)]
    in_metres: bool,
    #[serde(default)]
    active: usize,
    #[serde(default)]
    view: Option<KeptView>,
    /// The viewer's settings; kept loose, so settings this build cannot read are only skipped.
    #[serde(default)]
    settings: Option<serde_json::Value>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct KeptObject {
    name: String,
    visible: bool,
    /// How many splats the object holds (its splat and flag files must agree).
    splats: usize,
    #[serde(default)]
    sh_degree: u8,
    /// Its splats as PLY (every splat, hidden ones too), or none when it is empty.
    #[serde(default)]
    file: Option<String>,
    /// One byte per splat: hidden, locked, selected.
    #[serde(default)]
    flags: Option<String>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct KeptView {
    orbit: f32,
    tilt: f32,
    target: [f32; 3],
    distance: f32,
    fov_deg: f32,
}

/// The built-in sample scene as it was loaded, with nothing changed.
fn untouched_sample(scene: &weavecraft_splat::Scene) -> bool {
    if !scene.annotations.is_empty() || !scene.cameras.is_empty() || scene.geo.is_some() || scene.in_metres || scene.objects.len() != 1 {
        return false;
    }
    let sample = weavecraft_splat::demo::scene();
    match (scene.objects.first(), sample.objects.first()) {
        (Some(a), Some(b)) => **a == **b,
        _ => false,
    }
}

/// A file name the kept scene may refer to: one of its own, inside the folder.
fn kept_name(name: &str) -> bool {
    name.starts_with(KEPT_PREFIX)
        && name.len() <= 128
        && !name.contains("..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
}

/// Removes the kept scene's files from `dir`, except those named in `keep`.
fn remove_kept_files(dir: &Path, keep: &[String]) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let ours = name.starts_with(KEPT_PREFIX) && (name.ends_with(".ply") || name.ends_with(".flags"));
        if ours && !keep.iter().any(|k| k == name) {
            // a file that will not go is only wasted space: the description no longer names it
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn finite3(v: [f32; 3]) -> [f32; 3] {
    v.map(|x| if x.is_finite() { x } else { 0.0 })
}

impl SplatUi {
    /// Keeps the working scene in the document's data folder `dir`: every object's splats as a
    /// PLY file (hidden splats too), its hidden, locked and selected flags, and `splat-scene.json`
    /// with the object names and visibility, notes, cameras, location, units, the active object,
    /// the viewer's camera and settings. The edit history is not kept.
    ///
    /// With no scene, or the built-in sample scene unchanged, nothing is written and files an
    /// earlier save left are removed; the folder is created only when something is written. The
    /// description is written last and atomically, naming files of this save only, so a failed
    /// save leaves the previous one whole.
    pub fn save_kept(&self, dir: &Path) -> Result<(), String> {
        let scene = &self.session.scene;
        if scene.splat_count() == 0 || untouched_sample(scene) {
            if dir.is_dir() {
                let path = dir.join(KEPT_JSON);
                if let Err(e) = std::fs::remove_file(&path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(format!("{}: {e}", path.display()));
                }
                remove_kept_files(dir, &[]);
            }
            return Ok(());
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        // names unique to this save, so the previous description's files stay whole until it is replaced
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut written = Vec::new();
        let mut objects = Vec::with_capacity(scene.objects.len());
        for (i, o) in scene.objects.iter().enumerate() {
            let (file, flags) = if o.is_empty() {
                (None, None)
            } else {
                let file = format!("{KEPT_PREFIX}{stamp:x}-{i}.ply");
                let flags = format!("{KEPT_PREFIX}{stamp:x}-{i}.flags");
                let all = weavecraft_splat::Scene::from_cloud(&o.name, o.cloud.clone());
                weavecraft_splat::export(&all, &dir.join(&file)).map_err(|e| format!("{}: {e}", dir.join(&file).display()))?;
                written.push(file.clone());
                let bytes: Vec<u8> = o.flags.iter().map(|f| f & (weavecraft_splat::HIDDEN | weavecraft_splat::LOCKED | weavecraft_splat::SELECTED)).collect();
                craft_atomic::atomic_write(&dir.join(&flags), &bytes).map_err(|e| format!("{}: {e}", dir.join(&flags).display()))?;
                written.push(flags.clone());
                (Some(file), Some(flags))
            };
            objects.push(KeptObject { name: o.name.clone(), visible: o.visible, splats: o.len(), sh_degree: o.cloud.sh_degree, file, flags });
        }
        let v = self.view;
        let kept = KeptScene {
            version: KEPT_VERSION,
            objects,
            annotations: scene.annotations.clone(),
            cameras: scene.cameras.clone(),
            geo: scene.geo,
            in_metres: scene.in_metres,
            active: self.active,
            view: Some(KeptView { orbit: v.orbit, tilt: v.tilt, target: v.target, distance: v.distance, fov_deg: v.fov_deg }),
            settings: serde_json::to_value(&self.settings).ok(),
        };
        let json = serde_json::to_vec_pretty(&kept).map_err(|e| e.to_string())?;
        let path = dir.join(KEPT_JSON);
        craft_atomic::atomic_write(&path, &json).map_err(|e| format!("{}: {e}", path.display()))?;
        remove_kept_files(dir, &written);
        Ok(())
    }

    /// Brings back the scene [`SplatUi::save_kept`] kept in `dir`, replacing the working scene
    /// (with an empty edit history). `Ok(false)` when nothing is kept there; an error, and the
    /// working scene untouched, when the description or a file it names is damaged or too big.
    pub fn load_kept(&mut self, dir: &Path) -> Result<bool, String> {
        let path = dir.join(KEPT_JSON);
        let len = match std::fs::metadata(&path) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if len > MAX_KEPT_JSON {
            return Err(format!("{} is larger than {} MB", path.display(), MAX_KEPT_JSON >> 20));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let kept: KeptScene = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        if kept.version == 0 || kept.version > KEPT_VERSION {
            return Err(format!("{}: version {} is not one this build reads", path.display(), kept.version));
        }
        if kept.objects.len() > weavecraft_splat::scene::MAX_OBJECTS {
            return Err(format!("{}: too many objects", path.display()));
        }
        let mut scene = weavecraft_splat::Scene::default();
        let mut total = 0usize;
        for o in &kept.objects {
            total = total.checked_add(o.splats).filter(|t| *t <= MAX_KEPT_SPLATS).ok_or_else(|| format!("{}: too many splats", path.display()))?;
            let name = weavecraft_splat::scene::clean_name(&o.name);
            let object = match (&o.file, &o.flags) {
                (Some(file), Some(flags)) if o.splats > 0 => {
                    if !kept_name(file) || !kept_name(flags) {
                        return Err(format!("{}: a file name is not one of the scene's", path.display()));
                    }
                    let splat_path = dir.join(file);
                    let size = std::fs::metadata(&splat_path).map_err(|e| format!("{}: {e}", splat_path.display()))?.len();
                    if size > MAX_KEPT_FILE {
                        return Err(format!("{} is larger than {} MB", splat_path.display(), MAX_KEPT_FILE >> 20));
                    }
                    let opened = weavecraft_splat::open(&splat_path).map_err(|e| format!("{}: {e}", splat_path.display()))?;
                    let cloud = opened.objects.into_iter().next().map(|a| std::sync::Arc::try_unwrap(a).map_or_else(|a| a.cloud.clone(), |o| o.cloud));
                    let cloud = cloud.ok_or_else(|| format!("{}: no splats", splat_path.display()))?;
                    if cloud.len() != o.splats {
                        return Err(format!("{}: {} splats where {} were kept", splat_path.display(), cloud.len(), o.splats));
                    }
                    let flag_path = dir.join(flags);
                    let flag_len = std::fs::metadata(&flag_path).map_err(|e| format!("{}: {e}", flag_path.display()))?.len();
                    if flag_len != o.splats as u64 {
                        return Err(format!("{}: the flags do not match the splats", flag_path.display()));
                    }
                    let mask = weavecraft_splat::HIDDEN | weavecraft_splat::LOCKED | weavecraft_splat::SELECTED;
                    let flags: Vec<u8> =
                        std::fs::read(&flag_path).map_err(|e| format!("{}: {e}", flag_path.display()))?.into_iter().map(|f| f & mask).collect();
                    if flags.len() != cloud.len() {
                        return Err(format!("{}: the flags do not match the splats", flag_path.display()));
                    }
                    weavecraft_splat::Object { name, cloud, flags, visible: o.visible }
                }
                (None, None) if o.splats == 0 => {
                    let mut object = weavecraft_splat::Object::new(name, weavecraft_splat::Cloud::new(o.sh_degree));
                    object.visible = o.visible;
                    object
                }
                _ => return Err(format!("{}: object {} names no splat file", path.display(), o.name)),
            };
            scene.add_object(object).map_err(|e| e.to_string())?;
        }
        if scene.objects.is_empty() {
            return Ok(false);
        }
        scene.annotations = kept
            .annotations
            .into_iter()
            .take(weavecraft_splat::scene::MAX_NOTES)
            .map(|a| weavecraft_splat::Annotation { pos: finite3(a.pos), text: a.text.chars().take(MAX_NOTE_CHARS).collect() })
            .collect();
        scene.cameras = kept
            .cameras
            .into_iter()
            .take(weavecraft_splat::scene::MAX_CAMERAS)
            .map(|c| {
                let rot = c.rot.map(|x| if x.is_finite() { x } else { 0.0 });
                let n = rot.iter().map(|x| x * x).sum::<f32>().sqrt();
                let rot = if n > 1e-12 && n.is_finite() { rot.map(|x| x / n) } else { [1.0, 0.0, 0.0, 0.0] };
                let fov_deg = if c.fov_deg.is_finite() { c.fov_deg.clamp(1.0, 179.0) } else { 50.0 };
                weavecraft_splat::CameraPose { name: weavecraft_splat::scene::clean_name(&c.name), pos: finite3(c.pos), rot, fov_deg }
            })
            .collect();
        scene.geo = kept.geo.filter(|g| g.lat.is_finite() && g.lon.is_finite() && g.alt.is_finite() && g.lat.abs() <= 90.0 && g.lon.abs() <= 360.0);
        scene.in_metres = kept.in_metres;
        let count = scene.objects.len();
        self.set_scene(scene);
        if let Some(settings) = kept.settings.and_then(|v| serde_json::from_value::<ViewSettings>(v).ok()) {
            self.settings = settings.sanitized();
        }
        if let Some(v) = kept.view {
            self.view = OrbitView { orbit: v.orbit, tilt: v.tilt, target: v.target, distance: v.distance, fov_deg: v.fov_deg }.sanitized();
        }
        self.active = kept.active.min(count.saturating_sub(1));
        self.revision += 1;
        Ok(true)
    }
}

/// An orbit drag of `d` pixels: a full turn is about 600 pixels.
pub fn orbit_by(v: &mut OrbitView, d: egui::Vec2) {
    v.orbit -= d.x * 0.01;
    v.tilt = (v.tilt + d.y * 0.01).clamp(-1.5, 1.5);
}

/// Dollying by `scroll` points: each 100 is about a fifth closer.
pub fn zoom_by(v: &mut OrbitView, scroll: f32) {
    v.distance = (v.distance * (-scroll * 0.002).exp()).clamp(1e-3, 1.0e6);
}

fn rgb(c: Color32) -> [f32; 3] {
    [f32::from(c.r()) / 255.0, f32::from(c.g()) / 255.0, f32::from(c.b()) / 255.0]
}

/// Runs a command for the app: the status bar says what happened or why not.
fn run(app: &mut WeaveApp, cmd: Command) -> bool {
    let label = cmd.label();
    match app.splat.run(&cmd) {
        Ok(a) => {
            app.status = match cmd {
                Command::Select { .. } => tlf!("{count} splats selected", count = app.splat.session.scene.selected_count()),
                _ => tlf!("{step}: {count} splats", step = tl!(label), count = a.changed),
            };
            true
        }
        Err(e) => {
            app.status = tlf!("{step} refused: {error}", step = tl!(label), error = e);
            false
        }
    }
}

pub(crate) fn selected(app: &WeaveApp) -> usize {
    app.splat.session.scene.selected_count()
}

/// Selects `lists` (splat indices per object), replacing, adding or removing.
fn select_lists(app: &mut WeaveApp, lists: Vec<Vec<usize>>, mode: Mode) {
    for (object, list) in lists.into_iter().enumerate() {
        if mode != Mode::Replace && list.is_empty() {
            continue;
        }
        run(app, Command::Select { object, shape: Shape::Indices { list }, mode });
    }
}

pub(crate) fn select_all_objects(app: &mut WeaveApp, shape: Shape) {
    for object in 0..app.splat.session.scene.objects.len() {
        run(app, Command::Select { object, shape: shape.clone(), mode: Mode::Replace });
    }
}

/// The splats whose centres fall inside `r` (picture pixels), per object.
fn inside(app: &WeaveApp, r: Rect, w: u32, h: u32) -> Vec<Vec<usize>> {
    inside_where(app, w, h, |p| r.contains(p))
}

/// The drawn splats whose centres, projected to picture pixels, pass `keep`, per object.
fn inside_where(app: &WeaveApp, w: u32, h: u32, keep: impl Fn(Pos2) -> bool) -> Vec<Vec<usize>> {
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    app.splat
        .session
        .scene
        .objects
        .iter()
        .map(|o| {
            if !o.visible {
                return Vec::new();
            }
            o.shown().filter(|i| o.live(*i) && o.cloud.pos.get(*i).and_then(|p| view.project(w, h, *p)).is_some_and(|([x, y], _)| keep(pos2(x, y)))).collect()
        })
        .collect()
}

fn mode_of(m: egui::Modifiers) -> Mode {
    if m.shift {
        Mode::Add
    } else if m.command {
        Mode::Remove
    } else {
        Mode::Replace
    }
}

/// Picture pixels per screen point for a viewport of `rect`: the graphics card draws a larger
/// picture than the processor.
pub(crate) fn picture_scale(app: &WeaveApp, rect: Rect) -> f32 {
    let on_gpu = app.splat.settings.use_gpu && app.splat.gpu.failure().is_none();
    let most = if on_gpu { MAX_GPU_PICTURE } else { MAX_PICTURE };
    (most / rect.width().max(rect.height()).max(1.0)).min(1.0)
}

/// The viewer: the toolbar over the picture, or the empty state.
pub fn view(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    // a file dropped on the window opens
    let dropped = ui.ctx().input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
    if let Some(path) = dropped {
        app.status = match app.splat.open(&path) {
            Ok(()) => tlf!("Opened {file}", file = path.display()),
            Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
        };
    }
    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| toolbar(app, ui));
    // an opened clip fills the empty scene with its first frame
    advance_clip(app, ui);
    if !app.splat.has_scene() {
        empty_state(app, ui);
        return;
    }
    if let Some(t) = app.splat.path_play {
        let d = app.splat.session.scene.bounds().map_or(1.0, |(lo, hi)| 0.25 * weavecraft_splat::math::len(weavecraft_splat::math::sub(hi, lo)));
        match weavecraft_splat::render::path_view(&app.splat.session.scene.cameras, t, d) {
            Some(v) if t <= 1.0 => {
                app.splat.view = v;
                app.splat.settings.fov_deg = v.fov_deg;
                // the whole path in the render's length (frames at its rate)
                let secs = (app.splat.render.frames as f32 / app.splat.render.fps.max(1) as f32).max(0.5);
                let dt = ui.input(|i| i.stable_dt).min(0.1);
                app.splat.path_play = Some(t + dt / secs);
                ui.ctx().request_repaint();
            }
            _ => app.splat.path_play = None,
        }
    }
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Splat viewport")));
    ui.painter().rect_filled(rect, 0.0, Color32::from_gray((app.splat.settings.background * 255.0) as u8));
    let k = picture_scale(app, rect);
    let (w, h) = (((rect.width() * k) as u32).max(8), ((rect.height() * k) as u32).max(8));
    input(app, ui, &resp, rect, k, w, h);
    let moving = resp.dragged() || ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO);
    if std::mem::take(&mut app.splat.close_polygon) {
        close_outline(app, rect, k, w, h, Mode::Replace);
    }
    viewport_menu(app, ui, &resp);
    draw(app, ui, rect, k, w, h, moving);
    let device = match (&app.splat.drawn, app.splat.settings.use_gpu) {
        (Some(d), _) => {
            let mode = if d.mode == weavecraft_splat_gpu::Mode::Stochastic { tl!("stochastic") } else { tl!("sorted") };
            if d.streamed {
                tlf!("graphics card, {mode}, streaming {count} splats", mode = mode, count = d.splats)
            } else {
                tlf!("graphics card, {mode}", mode = mode)
            }
        }
        (None, true) => tlf!("processor ({reason})", reason = app.splat.gpu.failure().unwrap_or(tl!("no graphics card"))),
        (None, false) => tl!("processor").to_string(),
    };
    let text =
        tlf!("{count} splats · {selected} selected · {device}", count = app.splat.session.scene.splat_count(), selected = selected(app), device = device);
    ui.painter().text(rect.left_bottom() + vec2(10.0, -8.0), egui::Align2::LEFT_BOTTOM, text, egui::TextStyle::Small.resolve(ui.style()), pal.weak);
}

/// Plays the 4D clip and puts the frame at its time in the viewer, keeping the selected splats
/// selected (by id, so they stay selected as the clip moves).
pub(crate) fn advance_clip(app: &mut WeaveApp, ui: &Ui) {
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    let Some(c) = app.splat.clip.as_mut() else { return };
    if c.playing {
        let len = c.editor.duration().max(1.0e-3);
        c.time = (c.time + f64::from(dt)) % len;
        ui.ctx().request_repaint();
    }
    let want = (c.time, c.show, c.generation);
    if c.shown == Some(want) {
        return;
    }
    let keep: std::collections::BTreeSet<weavecraft_splat4d::SplatId> =
        app.splat.session.scene.objects.first().map(|o| o.selected().into_iter().filter_map(|i| c.ids.get(i).copied()).collect()).unwrap_or_default();
    let (scene, ids) = c.editor.frame(c.show, c.time);
    c.ids = ids;
    c.shown = Some(want);
    let list: Vec<usize> = c.ids.iter().enumerate().filter(|(_, id)| keep.contains(id)).map(|(i, _)| i).collect();
    let first = app.splat.session.scene.splat_count() == 0;
    app.splat.session.replace(scene);
    if first {
        app.splat.frame();
    }
    app.splat.revision += 1;
    if !list.is_empty() {
        let _ = app.splat.session.apply(&Command::Select { object: 0, shape: Shape::Indices { list }, mode: Mode::Replace });
    }
}

/// The viewport's context menu (a right click that does not drag, or the Menu key): the tools,
/// framing and the overlays.
fn viewport_menu(app: &mut WeaveApp, ui: &mut Ui, resp: &egui::Response) {
    let mut tool = app.splat.tool;
    let mut s = app.splat.settings.clone();
    let mut frame = false;
    crate::context_menu::attach(ui, resp, |ui| {
        for t in [Tool::Orbit, Tool::Select, Tool::Measure, Tool::Note] {
            if ui.radio(tool == t, tl!(t.label())).clicked() {
                tool = t;
                ui.close();
            }
        }
        ui.separator();
        if ui.button(tl!("Frame All")).clicked() {
            frame = true;
            ui.close();
        }
        ui.separator();
        ui.checkbox(&mut s.show_grid, tl!("Grid"));
        ui.checkbox(&mut s.show_bounds, tl!("Bounding box"));
        ui.checkbox(&mut s.show_cameras, tl!("Camera poses"));
        ui.checkbox(&mut s.show_selection, tl!("Tint selection"));
    });
    app.splat.tool = tool;
    if s != app.splat.settings {
        app.splat.settings = s;
    }
    if frame {
        app.splat.frame();
    }
}

fn toolbar(app: &mut WeaveApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        let mut tool = app.splat.tool;
        for (t, salt, glyph, tip) in [
            (Tool::Orbit, "splat-orbit", "compass", tl!("Drag to orbit, right-drag to pan, scroll to zoom")),
            (Tool::Select, "splat-select", "marquee_rect", tl!("Click to pick a splat, drag to box-select; Shift adds, Ctrl removes")),
            (Tool::Measure, "splat-measure", "ruler", tl!("Click points to measure the distance between them, and the angle at three")),
            (Tool::Note, "splat-note", "note", tl!("Click to pin the note text to a point")),
        ] {
            let label = tl!(t.label());
            if crate::toolbar::icon_toggle(ui, salt, glyph, label, &format!("{label}\n{tip}"), tool == t) {
                tool = t;
            }
        }
        app.splat.tool = tool;
        ui.separator();
        let why = (!app.splat.has_scene()).then(|| tl!("Open a splat scene first"));
        if crate::toolbar::icon_button_if(ui, "splat-frame", "maximize_2", tl!("Frame All"), &format!("{} (F)", tl!("Frame All")), why) {
            app.splat.frame();
        }
        // stays open while settings are changed; a click outside closes it
        let config = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::menu::MenuButton::new(tl!("Display")).config(config).ui(ui, |ui| display_menu(app, ui));
        if app.splat.tool == Tool::Select {
            ui.separator();
            select_controls(app, ui);
        }
    });
}

/// The Select tool's kind, its size or tolerance, and the transform handles.
fn select_controls(app: &mut WeaveApp, ui: &mut Ui) {
    let s = &mut app.splat;
    let before = s.select_kind;
    egui::ComboBox::from_label(tl!("Selection kind")).selected_text(tl!(s.select_kind.label())).show_ui(ui, |ui| {
        for k in SelectKind::ALL {
            ui.selectable_value(&mut s.select_kind, k, tl!(k.label()));
        }
    });
    if s.select_kind != before {
        s.outline.clear();
    }
    let labelled = |ui: &mut Ui, label: &str, w: egui::DragValue<'_>| {
        let l = ui.label(label).id;
        ui.add(w).labelled_by(l);
    };
    match s.select_kind {
        SelectKind::Brush => labelled(ui, tl!("Brush size"), egui::DragValue::new(&mut s.brush).range(2.0..=300.0)),
        SelectKind::Sphere => labelled(ui, tl!("Radius"), egui::DragValue::new(&mut s.sphere_radius).range(0.001..=1.0e4).speed(0.01)),
        SelectKind::Colour => labelled(ui, tl!("Tolerance"), egui::DragValue::new(&mut s.tolerance).range(0.0..=1.0).speed(0.005)),
        SelectKind::Polygon => {
            s.close_polygon |= ui
                .add_enabled(s.outline.len() >= 3, egui::Button::new(tl!("Close Polygon")))
                .on_hover_text(tl!("Select inside the corners clicked so far (or double-click)"))
                .clicked();
        }
        _ => {}
    }
    let s = &mut app.splat;
    egui::ComboBox::from_label(tl!("Handles")).selected_text(tl!(s.gizmo.label())).show_ui(ui, |ui| {
        for g in Gizmo::ALL {
            ui.selectable_value(&mut s.gizmo, g, tl!(g.label()));
        }
    });
}

fn display_menu(app: &mut WeaveApp, ui: &mut Ui) {
    let mut s = app.splat.settings.clone();
    let mut changed = false;
    let bands = [tl!("Colour only"), tl!("Up to band 1"), tl!("Up to band 2"), tl!("Up to band 3")];
    egui::ComboBox::from_label(tl!("Spherical harmonics")).selected_text(bands[usize::from(s.sh_degree.min(3))].to_string()).show_ui(ui, |ui| {
        for (d, name) in bands.iter().enumerate() {
            changed |= ui.selectable_value(&mut s.sh_degree, d as u8, name.to_string()).changed();
        }
    });
    egui::ComboBox::from_label(tl!("Tone mapping")).selected_text(tl!(s.tone.label())).show_ui(ui, |ui| {
        for t in weavecraft_splat::ToneMap::ALL {
            changed |= ui.selectable_value(&mut s.tone, t, tl!(t.label())).changed();
        }
    });
    changed |= ui.add(egui::Slider::new(&mut s.exposure, -4.0..=4.0).text(tl!("Exposure (stops)"))).changed();
    changed |= ui.add(egui::Slider::new(&mut s.fov_deg, 10.0..=120.0).text(tl!("Field of view (°)"))).changed();
    changed |= ui.add(egui::Slider::new(&mut s.background, 0.0..=1.0).text(tl!("Background"))).changed();
    egui::ComboBox::from_label(tl!("Draw splats as")).selected_text(tl!(s.look.label())).show_ui(ui, |ui| {
        for l in weavecraft_splat::Look::ALL {
            changed |= ui.selectable_value(&mut s.look, l, tl!(l.label())).changed();
        }
    });
    ui.separator();
    changed |= ui.checkbox(&mut s.show_grid, tl!("Grid")).changed();
    egui::ComboBox::from_label(tl!("Grid plane")).selected_text(tl!(s.grid_plane.label())).show_ui(ui, |ui| {
        for p in weavecraft_splat::GridPlane::ALL {
            changed |= ui.selectable_value(&mut s.grid_plane, p, tl!(p.label())).changed();
        }
    });
    changed |= ui.checkbox(&mut s.show_bounds, tl!("Bounding box")).changed();
    changed |= ui.checkbox(&mut s.show_cameras, tl!("Camera poses")).changed();
    changed |= ui.checkbox(&mut s.show_selection, tl!("Tint selection")).changed();
    ui.separator();
    changed |= ui.checkbox(&mut s.use_gpu, tl!("Draw on the graphics card")).changed();
    ui.add_enabled_ui(s.use_gpu, |ui| {
        egui::ComboBox::from_label(tl!("Transparency")).selected_text(tl!(s.transparency.label())).show_ui(ui, |ui| {
            for t in weavecraft_splat::Transparency::ALL {
                changed |= ui.selectable_value(&mut s.transparency, t, tl!(t.label())).changed();
            }
        });
        changed |= ui.checkbox(&mut s.antialias, tl!("Anti-aliased splats")).changed();
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Graphics card budget (splats)")).id;
            changed |= ui
                .add(egui::DragValue::new(&mut s.gpu_budget).range(100_000..=weavecraft_splat::view::MAX_GPU_SPLATS).speed(10_000.0))
                .labelled_by(l)
                .on_hover_text(tl!("Larger scenes stream: cells near the view in full, far ones coarser"))
                .changed();
        });
    });
    if changed {
        app.splat.settings = s;
    }
}

fn empty_state(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Open a splat scene to look around it.")).strong().color(pal.text));
        ui.label(egui::RichText::new(tl!("Drop a .ply, .compressed.ply, .spz or .glb file on the window, or type its path.")).color(pal.weak));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let label = ui.label(tl!("File path")).id;
            let edit = ui.add(egui::TextEdit::singleline(&mut app.splat.open_path).desired_width(360.0)).labelled_by(label);
            crate::browse::button(ui, "splat-open", crate::browse::Pick::Open, &mut app.splat.open_path);
            let go = ui.add_enabled(!app.splat.open_path.trim().is_empty(), egui::Button::new(tl!("Open Splat File"))).clicked();
            if go || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !app.splat.open_path.trim().is_empty()) {
                let path = std::path::PathBuf::from(app.splat.open_path.trim());
                app.status = match app.splat.open(&path) {
                    Ok(()) => tlf!("Opened {file}", file = path.display()),
                    Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
                };
            }
        });
        ui.add_space(4.0);
        if ui.button(tl!("Use Sample Scene")).on_hover_text(tl!("A small made-up scene to try the viewer")).clicked() {
            app.splat.load_sample();
            app.status = tl!("Sample scene").to_string();
        }
    });
}

/// Mouse and keys over the picture.
fn input(app: &mut WeaveApp, ui: &mut Ui, resp: &egui::Response, rect: Rect, k: f32, w: u32, h: u32) {
    let to_px = |p: Pos2| pos2((p.x - rect.left()) * k, (p.y - rect.top()) * k);
    let (mods, scroll) = ui.input(|i| (i.modifiers, i.smooth_scroll_delta.y));
    if resp.hovered() && scroll != 0.0 {
        zoom_by(&mut app.splat.view, scroll);
    }
    let pan = resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle);
    let primary = resp.dragged_by(egui::PointerButton::Primary);
    let selecting = app.splat.tool == Tool::Select && !mods.alt;
    let kind = app.splat.select_kind;
    // a drag starts where the button went down, not where the pointer was when it counted as a drag
    let origin = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
    if pan {
        let d = resp.drag_delta() * k;
        app.splat.view.pan(d.x, d.y, h);
    } else if primary && resp.drag_started() && selecting && start_handle(app, rect, k, w, h, origin) {
        // a handle took the drag
    } else if primary && app.splat.handle.is_some() {
        drag_handle(app, rect, k, w, h, resp.drag_delta());
    } else if primary && !selecting {
        orbit_by(&mut app.splat.view, resp.drag_delta());
    } else if primary && resp.drag_started() {
        match kind {
            SelectKind::Lasso => app.splat.outline = origin.into_iter().chain(resp.interact_pointer_pos()).collect(),
            SelectKind::Brush => {
                if mode_of(mods) == Mode::Replace {
                    select_all_objects(app, Shape::None);
                }
            }
            SelectKind::Polygon | SelectKind::Sphere | SelectKind::Colour => {}
            SelectKind::Box => app.splat.marquee = origin,
        }
    } else if primary && let Some(p) = resp.interact_pointer_pos() {
        match kind {
            SelectKind::Lasso => {
                if app.splat.outline.last().is_none_or(|q| q.distance(p) > 3.0) && app.splat.outline.len() < 2000 {
                    app.splat.outline.push(p);
                }
            }
            SelectKind::Brush => {
                let (c, r) = (to_px(p), app.splat.brush * k);
                let lists = inside_where(app, w, h, |q| q.distance(c) <= r);
                let mode = if mods.command { Mode::Remove } else { Mode::Add };
                select_lists(app, lists, mode);
            }
            _ => {}
        }
    }
    if resp.drag_stopped() {
        if let Some(d) = app.splat.handle.take() {
            apply_handle(app, d);
        } else if let (Some(start), Some(end)) = (app.splat.marquee.take(), resp.interact_pointer_pos()) {
            let lists = inside(app, Rect::from_two_pos(to_px(start), to_px(end)), w, h);
            select_lists(app, lists, mode_of(mods));
        } else if kind == SelectKind::Lasso && app.splat.outline.len() >= 3 {
            close_outline(app, rect, k, w, h, mode_of(mods));
        }
    }
    if resp.double_clicked() {
        if selecting && kind == SelectKind::Polygon && app.splat.outline.len() >= 3 {
            close_outline(app, rect, k, w, h, mode_of(mods));
        } else {
            app.splat.frame();
        }
    } else if resp.clicked_by(egui::PointerButton::Primary)
        && selecting
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        let px = to_px(p);
        let hit = weavecraft_splat::pick(&app.splat.session.scene, &app.splat.settings, &view, w, h, [px.x, px.y]);
        match (kind, hit) {
            (SelectKind::Polygon, _) => {
                if app.splat.outline.len() < 200 {
                    app.splat.outline.push(p);
                }
            }
            (SelectKind::Sphere, Some(hit)) => {
                let radius = app.splat.sphere_radius;
                pick_shape(app, Shape::Sphere { center: hit.pos, radius }, mode_of(mods));
            }
            (SelectKind::Colour, Some(hit)) => {
                let rgb = app.splat.session.scene.objects.get(hit.object).map_or([0.5; 3], |o| o.cloud.base_color(hit.index));
                let tolerance = app.splat.tolerance;
                pick_shape(app, Shape::Color { rgb, tolerance }, mode_of(mods));
            }
            (SelectKind::Sphere | SelectKind::Colour, None) => app.status = tl!("Nothing there to pick: click on a splat").to_string(),
            _ => {
                let mut lists = vec![Vec::new(); app.splat.session.scene.objects.len()];
                if let Some(hit) = hit
                    && let Some(l) = lists.get_mut(hit.object)
                {
                    l.push(hit.index);
                }
                select_lists(app, lists, mode_of(mods));
            }
        }
    }
    if resp.clicked_by(egui::PointerButton::Primary)
        && matches!(app.splat.tool, Tool::Measure | Tool::Note)
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        let px = to_px(p);
        if let Some(hit) = weavecraft_splat::pick(&app.splat.session.scene, &app.splat.settings, &view, w, h, [px.x, px.y]) {
            if app.splat.tool == Tool::Measure {
                if app.splat.measure.len() >= 8 {
                    app.splat.measure.clear();
                }
                app.splat.measure.push(hit.pos);
                app.splat.revision += 1;
                app.status = measurement_text(app);
            } else {
                let text = app.splat.note_text.clone();
                run(app, Command::AddNote { pos: hit.pos, text });
                save_notes_hint(app);
            }
        } else {
            app.status = tl!("Nothing there to pick: click on a splat").to_string();
        }
    }
}

/// Selects `shape` in every visible object.
fn pick_shape(app: &mut WeaveApp, shape: Shape, mode: Mode) {
    for object in 0..app.splat.session.scene.objects.len() {
        if app.splat.session.scene.objects.get(object).is_some_and(|o| o.visible) {
            run(app, Command::Select { object, shape: shape.clone(), mode });
        } else if mode == Mode::Replace {
            run(app, Command::Select { object, shape: Shape::None, mode });
        }
    }
}

/// Selects the splats inside the lasso or polygon outline and starts a new one.
pub(crate) fn close_outline(app: &mut WeaveApp, rect: Rect, k: f32, w: u32, h: u32, mode: Mode) {
    let poly: Vec<[f32; 2]> = std::mem::take(&mut app.splat.outline).iter().map(|p| [(p.x - rect.left()) * k, (p.y - rect.top()) * k]).collect();
    if poly.len() < 3 {
        return;
    }
    let lists = inside_where(app, w, h, |q| weavecraft_splat::view::in_polygon([q.x, q.y], &poly));
    select_lists(app, lists, mode);
}

/// The handles' centre and the screen ends of the X, Y and Z handles, when there is a selection.
pub(crate) fn handles(app: &WeaveApp, rect: Rect, k: f32, w: u32, h: u32) -> Option<(Pos2, [Pos2; 3], f32)> {
    if app.splat.gizmo == Gizmo::Off || app.splat.tool != Tool::Select {
        return None;
    }
    let c = weavecraft_splat::selection_centre(&app.splat.session.scene)?;
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    let len = view.distance * 0.15;
    let to_screen = |p: [f32; 3]| view.project(w, h, p).map(|([x, y], _)| pos2(rect.left() + x / k, rect.top() + y / k));
    let centre = to_screen(c)?;
    let ends = [0, 1, 2].map(|a| {
        let mut p = c;
        p[a] += len;
        to_screen(p).unwrap_or(centre)
    });
    Some((centre, ends, len))
}

/// Starts a handle drag when `at` is on one of the handles.
fn start_handle(app: &mut WeaveApp, rect: Rect, k: f32, w: u32, h: u32, at: Option<Pos2>) -> bool {
    let (Some(at), Some((centre, ends, _))) = (at, handles(app, rect, k, w, h)) else { return false };
    let near = |a: Pos2, b: Pos2| {
        let ab = b - a;
        let t = ((at - a).dot(ab) / ab.length_sq().max(1.0)).clamp(0.0, 1.0);
        (a + ab * t).distance(at)
    };
    let best = (0..3).map(|a| (a, near(centre, ends[a]))).min_by(|x, y| x.1.total_cmp(&y.1));
    match best {
        Some((axis, d)) if d <= 8.0 => {
            app.splat.handle = Some(HandleDrag { axis, scale: 1.0, ..HandleDrag::default() });
            true
        }
        _ => false,
    }
}

/// Grows the pending handle transform by a drag of `d` points.
fn drag_handle(app: &mut WeaveApp, rect: Rect, k: f32, w: u32, h: u32, d: egui::Vec2) {
    let Some((centre, ends, len)) = handles(app, rect, k, w, h) else { return };
    let Some(mut drag) = app.splat.handle else { return };
    let axis = drag.axis.min(2);
    let dir = ends[axis] - centre;
    let px_len = dir.length().max(1.0);
    let along = d.dot(dir / px_len);
    match app.splat.gizmo {
        Gizmo::Move => drag.translate[axis] += along / px_len * len,
        Gizmo::Turn => drag.rotate_deg[axis] += d.x * 0.5,
        Gizmo::Scale => drag.scale = (drag.scale * (along * 0.01).exp()).clamp(1.0e-3, 1.0e3),
        Gizmo::Off => {}
    }
    app.splat.handle = Some(drag);
    app.status = handle_text(app.splat.gizmo, &drag);
}

fn handle_text(g: Gizmo, d: &HandleDrag) -> String {
    let axis = ["X", "Y", "Z"].get(d.axis).copied().unwrap_or("X");
    match g {
        Gizmo::Turn => tlf!("Turn {axis} by {deg}°", axis = axis, deg = format!("{:.1}", d.rotate_deg.get(d.axis).copied().unwrap_or(0.0))),
        Gizmo::Scale => tlf!("Scale by {factor}", factor = format!("{:.3}", d.scale)),
        _ => tlf!("Move {axis} by {amount}", axis = axis, amount = format!("{:.3}", d.translate.get(d.axis).copied().unwrap_or(0.0))),
    }
}

/// Applies a finished handle drag: one Transform step per object with a selection.
fn apply_handle(app: &mut WeaveApp, d: HandleDrag) {
    if d.translate == [0.0; 3] && d.rotate_deg == [0.0; 3] && (d.scale - 1.0).abs() < 1.0e-6 {
        return;
    }
    each_selected(app, |object| Command::Transform { object, translate: d.translate, rotate_deg: d.rotate_deg, scale: d.scale });
}

/// The measurement so far, as a sentence for the status bar.
fn measurement_text(app: &WeaveApp) -> String {
    let m = &app.splat.measure;
    let metres = app.splat.session.scene.in_metres;
    let total = weavecraft_splat::measure::format_length(weavecraft_splat::measure::path_length(m), metres);
    match m.as_slice() {
        [_] => tl!("Click a second point").to_string(),
        [a, b, c] => match weavecraft_splat::measure::angle_deg(*a, *b, *c) {
            Some(deg) => tlf!("Length {length}, angle {angle}°", length = total, angle = format!("{deg:.1}")),
            None => tlf!("Length {length}", length = total),
        },
        _ => tlf!("Length {length}", length = total),
    }
}

fn save_notes_hint(app: &mut WeaveApp) {
    app.status = tl!("Note added; it is saved beside the file when you export").to_string();
}

/// Select None (D in the viewer, `actions.rs`): drops the measurement, or when there is none the
/// selection. (The UI runtime keeps Escape for itself.)
pub(crate) fn clear(app: &mut WeaveApp) {
    if app.splat.measure.is_empty() {
        select_all_objects(app, Shape::None);
    } else {
        app.splat.measure.clear();
        app.splat.revision += 1;
    }
}

/// Runs `make` on every object that has a selection.
fn each_selected(app: &mut WeaveApp, make: impl Fn(usize) -> Command) {
    let with: Vec<usize> = app.splat.session.scene.objects.iter().enumerate().filter(|(_, o)| !o.selected().is_empty()).map(|(i, _)| i).collect();
    // from the last object down, so a split or duplicate never shifts one still to come
    for i in with.into_iter().rev() {
        run(app, make(i));
    }
}

pub(crate) fn hide_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Hide { object, hidden: true });
}

pub(crate) fn lock_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Lock { object, locked: true });
}

pub(crate) fn delete_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Delete { object });
}

/// Draws the picture and the overlays.
fn draw(app: &mut WeaveApp, ui: &mut Ui, rect: Rect, k: f32, w: u32, h: u32, moving: bool) {
    let pal = app.theme.palette(app.light);
    let accent = [pal.accent.r(), pal.accent.g(), pal.accent.b()];
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    let now = Shown { revision: app.splat.revision, view, settings: app.splat.settings.clone(), size: [w, h], accent };
    if app.splat.shown.as_ref() != Some(&now) || app.splat.texture.is_none() {
        let at = weavecraft_splat::gpu::Moment { revision: app.splat.revision, moving, highlight: rgb(pal.accent) };
        let gpu = if app.splat.settings.use_gpu { app.splat.gpu.draw(&app.splat.session.scene, &app.splat.settings, &view, [w, h], at).ok() } else { None };
        app.splat.drawn = gpu.as_ref().map(|(_, d)| *d);
        let diff = match &app.splat.clip {
            Some(c) if c.show == weavecraft_splat::clip4d::Show::Difference => c.editor.compare(c.time, &view, w, h).map(|(img, _)| img),
            _ => None,
        };
        if diff.is_some() {
            app.splat.drawn = None;
        }
        let img = match diff.or_else(|| gpu.map(|(img, _)| img)) {
            Some(img) => img,
            None => weavecraft_splat::render(&app.splat.session.scene, &app.splat.settings, &view, w, h, rgb(pal.accent)),
        };
        let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8());
        match app.splat.texture.as_mut() {
            Some(t) => t.set(color, egui::TextureOptions::LINEAR),
            None => app.splat.texture = Some(ui.ctx().load_texture("weavecraft-splat-view", color, egui::TextureOptions::LINEAR)),
        }
        app.splat.shown = Some(now);
    }
    let painter = ui.painter_at(rect);
    if let Some(t) = &app.splat.texture {
        painter.image(t.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    let scene = &app.splat.session.scene;
    let s = &app.splat.settings;
    let bounds = scene.bounds();
    let to_screen = |p: [f32; 3]| view.project(w, h, p).map(|([x, y], _)| pos2(rect.left() + x / k, rect.top() + y / k));
    let lines = |segs: Vec<Segment>, stroke: Stroke| {
        for (a, b) in segs {
            if let (Some(a), Some(b)) = (to_screen(a), to_screen(b)) {
                painter.line_segment([a, b], stroke);
            }
        }
    };
    if s.look == weavecraft_splat::Look::Rings {
        let stroke = Stroke::new(1.0, pal.text.gamma_multiply(0.7));
        for ring in weavecraft_splat::ring_loops(scene) {
            let pts: Vec<Pos2> = ring.iter().filter_map(|p| to_screen(*p)).collect();
            if pts.len() == ring.len() {
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
    }
    if s.show_grid {
        lines(weavecraft_splat::grid_segments(bounds, s.grid_plane), Stroke::new(1.0, pal.line.gamma_multiply(0.8)));
    }
    if s.show_bounds
        && let Some((lo, hi)) = bounds
    {
        lines(weavecraft_splat::bounds_segments(lo, hi), Stroke::new(1.0, pal.weak));
    }
    if s.show_cameras {
        let size = weavecraft_splat::camera_size(bounds);
        for c in &scene.cameras {
            lines(weavecraft_splat::camera_segments(c, size), Stroke::new(1.5, pal.accent));
        }
    }
    let font = egui::TextStyle::Small.resolve(ui.style());
    for n in &scene.annotations {
        if let Some(p) = to_screen(n.pos) {
            painter.circle_filled(p, 4.0, pal.accent);
            painter.circle_stroke(p, 4.0, Stroke::new(1.0, pal.text));
            painter.text(p + vec2(7.0, -2.0), egui::Align2::LEFT_BOTTOM, &n.text, font.clone(), pal.text);
        }
    }
    let m = &app.splat.measure;
    let metres = scene.in_metres;
    for pair in m.windows(2) {
        if let (Some(a), Some(b)) = (to_screen(pair[0]), to_screen(pair[1])) {
            painter.line_segment([a, b], Stroke::new(2.0, pal.accent));
            let text = weavecraft_splat::measure::format_length(weavecraft_splat::measure::distance(pair[0], pair[1]), metres);
            painter.text(a.lerp(b, 0.5) + vec2(0.0, -6.0), egui::Align2::CENTER_BOTTOM, text, font.clone(), pal.text);
        }
    }
    for p in m.iter().filter_map(|p| to_screen(*p)) {
        painter.circle_filled(p, 4.0, pal.accent);
    }
    if app.splat.outline.len() >= 2 {
        let mut pts = app.splat.outline.clone();
        if let Some(now) = ui.input(|i| i.pointer.hover_pos()).filter(|_| app.splat.select_kind == SelectKind::Polygon) {
            pts.push(now);
        }
        painter.add(egui::Shape::line(pts, Stroke::new(1.5, pal.accent)));
    }
    for p in &app.splat.outline {
        painter.circle_filled(*p, 3.0, pal.accent);
    }
    if app.splat.tool == Tool::Select
        && app.splat.select_kind == SelectKind::Brush
        && let Some(now) = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p))
    {
        painter.circle_stroke(now, app.splat.brush, Stroke::new(1.0, pal.accent));
    }
    if let Some((centre, ends, _)) = handles(app, rect, k, w, h) {
        let colours = [pal.bad, pal.warn, pal.accent];
        let active = app.splat.handle.map(|d| d.axis);
        for (a, (end, name)) in ends.iter().zip(["X", "Y", "Z"]).enumerate() {
            let width = if active == Some(a) { 4.0 } else { 2.5 };
            painter.line_segment([centre, *end], Stroke::new(width, colours[a]));
            match app.splat.gizmo {
                Gizmo::Scale => painter.rect_filled(Rect::from_center_size(*end, vec2(9.0, 9.0)), 0.0, colours[a]),
                Gizmo::Turn => painter.circle_stroke(*end, 6.0, Stroke::new(2.0, colours[a])),
                _ => painter.circle_filled(*end, 5.0, colours[a]),
            };
            painter.text(*end + vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, name, font.clone(), pal.text);
        }
        painter.circle_filled(centre, 3.0, pal.text);
    }
    if let (Some(start), Some(now)) = (app.splat.marquee, ui.input(|i| i.pointer.hover_pos())) {
        let r = Rect::from_two_pos(start, now);
        painter.rect_filled(r, 0.0, pal.accent.gamma_multiply(0.15));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
}

/// The Selection panel: the scene's objects, selecting, editing the selection, transforming and
/// exporting.
pub fn selection_panel(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if !app.splat.has_scene() {
        ui.label(egui::RichText::new(tl!("Open a splat scene to select and edit it.")).color(pal.weak));
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        objects(app, ui);
        ui.add_space(6.0);
        egui::CollapsingHeader::new(tl!("Select")).default_open(true).show(ui, |ui| select_section(app, ui));
        egui::CollapsingHeader::new(tl!("Splat Data")).default_open(false).show(ui, |ui| data_section(app, ui));
        egui::CollapsingHeader::new(tl!("Edit Selection")).default_open(true).show(ui, |ui| edit_section(app, ui));
        egui::CollapsingHeader::new(tl!("Transform")).default_open(false).show(ui, |ui| transform_section(app, ui));
        egui::CollapsingHeader::new(tl!("Adjust Colour")).default_open(false).show(ui, |ui| colour_section(app, ui));
        egui::CollapsingHeader::new(tl!("Measure and Notes")).default_open(false).show(ui, |ui| measure_section(app, ui));
        egui::CollapsingHeader::new(tl!("Place in the World")).default_open(false).show(ui, |ui| world_section(app, ui));
        egui::CollapsingHeader::new(tl!("Render")).default_open(false).show(ui, |ui| render_section(app, ui));
        egui::CollapsingHeader::new(tl!("4D Clip")).default_open(false).show(ui, |ui| clip_section(app, ui));
        egui::CollapsingHeader::new(tl!("Export")).default_open(false).show(ui, |ui| export_section(app, ui));
    });
}

fn objects(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(tl!("Objects")).strong().color(pal.text));
    let n = app.splat.session.scene.objects.len();
    app.splat.active = app.splat.active.min(n.saturating_sub(1));
    let mut cmds = Vec::new();
    for i in 0..n {
        let Some(o) = app.splat.session.scene.objects.get(i) else { continue };
        let (name, len, visible, hidden, locked) = (o.name.clone(), o.len(), o.visible, o.count(weavecraft_splat::HIDDEN), o.count(weavecraft_splat::LOCKED));
        ui.horizontal(|ui| {
            let mut v = visible;
            if ui.checkbox(&mut v, tlf!("Show {name}", name = name)).changed() {
                cmds.push(Command::SetVisible { object: i, visible: v });
            }
            let extra = [(hidden > 0).then(|| tlf!("{count} hidden", count = hidden)), (locked > 0).then(|| tlf!("{count} locked", count = locked))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ");
            let text = if extra.is_empty() { tlf!("{count} splats", count = len) } else { format!("{} · {extra}", tlf!("{count} splats", count = len)) };
            if ui.selectable_label(app.splat.active == i, text).on_hover_text(tlf!("Work on {name}", name = name)).clicked() {
                app.splat.active = i;
            }
        });
    }
    for c in cmds {
        run(app, c);
    }
    object_tools(app, ui);
}

/// Rename, merge and remove the active object, and add another file as an object.
fn object_tools(app: &mut WeaveApp, ui: &mut Ui) {
    let n = app.splat.session.scene.objects.len();
    let active = app.splat.active;
    let name = app.splat.session.scene.objects.get(active).map(|o| o.name.clone()).unwrap_or_default();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Object name")).id;
        ui.add(egui::TextEdit::singleline(&mut app.splat.rename).hint_text(name.clone()).desired_width(140.0)).labelled_by(l);
        let new = app.splat.rename.trim().to_string();
        if ui.add_enabled(!new.is_empty(), egui::Button::new(tl!("Rename Object"))).clicked() && run(app, Command::Rename { object: active, name: new }) {
            app.splat.rename.clear();
        }
    });
    if n > 1 {
        if app.splat.merge_into >= n || app.splat.merge_into == active {
            app.splat.merge_into = usize::from(active == 0);
        }
        let target = app.splat.session.scene.objects.get(app.splat.merge_into).map(|o| o.name.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            egui::ComboBox::from_label(tl!("Merge into")).selected_text(target).show_ui(ui, |ui| {
                for (i, o) in app.splat.session.scene.objects.iter().enumerate() {
                    if i != active {
                        ui.selectable_value(&mut app.splat.merge_into, i, o.name.clone());
                    }
                }
            });
            if ui.button(tl!("Merge Objects")).on_hover_text(tlf!("Move every splat of {name} into the chosen object", name = name)).clicked() {
                let into = app.splat.merge_into;
                if run(app, Command::Merge { from: active, into }) {
                    app.splat.active = if into > active { into - 1 } else { into };
                }
            }
        });
        if ui.button(tl!("Remove Object")).on_hover_text(tlf!("Take {name} out of the scene", name = name)).clicked()
            && run(app, Command::RemoveObject { object: active })
        {
            app.splat.active = active.saturating_sub(1);
        }
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Add file")).id;
        ui.add(egui::TextEdit::singleline(&mut app.splat.add_path).hint_text(tl!("Another .ply, .compressed.ply, .spz or .glb")).desired_width(180.0))
            .labelled_by(l);
        crate::browse::button(ui, "splat-add", crate::browse::Pick::Open, &mut app.splat.add_path);
        let path = app.splat.add_path.trim().to_string();
        if ui.add_enabled(!path.is_empty(), egui::Button::new(tl!("Add as Object"))).clicked() {
            let path = std::path::PathBuf::from(path);
            app.status = match app.splat.add_file(&path) {
                Ok(_) => tlf!("Added {file} as an object", file = path.display()),
                Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
            };
        }
    });
}

/// Brightness, saturation, hue and tint for the selection (the active object when nothing is
/// selected), applied as one Adjust Colour step.
fn colour_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let any = selected(app) > 0;
    ui.label(
        egui::RichText::new(if any { tl!("Changes the selected splats.") } else { tl!("Nothing is selected: changes the whole active object.") })
            .color(pal.weak),
    );
    let s = &mut app.splat;
    ui.add(egui::Slider::new(&mut s.brightness, 0.0..=4.0).text(tl!("Brightness")));
    ui.add(egui::Slider::new(&mut s.saturation, 0.0..=4.0).text(tl!("Saturation")));
    ui.add(egui::Slider::new(&mut s.hue_deg, -180.0..=180.0).text(tl!("Hue turn (°)")));
    for (k, name) in [tl!("Tint red"), tl!("Tint green"), tl!("Tint blue")].into_iter().enumerate() {
        ui.add(egui::Slider::new(&mut s.tint[k], 0.0..=2.0).text(name));
    }
    ui.horizontal(|ui| {
        if ui.button(tl!("Apply Colour")).clicked() {
            let (brightness, saturation, hue_deg, tint) = (app.splat.brightness, app.splat.saturation, app.splat.hue_deg, app.splat.tint);
            let make = |object| Command::AdjustColor { object, brightness, saturation, hue_deg, tint };
            if any {
                each_selected(app, make);
            } else {
                let object = app.splat.active;
                run(app, make(object));
            }
        }
        if ui.button(tl!("Reset Sliders")).clicked() {
            app.splat.brightness = 1.0;
            app.splat.saturation = 1.0;
            app.splat.hue_deg = 0.0;
            app.splat.tint = [1.0; 3];
        }
    });
}

fn select_section(app: &mut WeaveApp, ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Select All")).on_hover_text("A").clicked() {
            select_all_objects(app, Shape::All);
        }
        if ui.button(tl!("Select None")).on_hover_text("D").clicked() {
            select_all_objects(app, Shape::None);
        }
        if ui.button(tl!("Invert Selection")).on_hover_text("I").clicked() {
            select_all_objects(app, Shape::Invert);
        }
    });
    ui.add(egui::Slider::new(&mut app.splat.faint, 0.0..=1.0).text(tl!("Fainter than")));
    if ui.button(tl!("Select Faint Splats")).on_hover_text(tl!("Floaters: splats more transparent than the slider")).clicked() {
        select_all_objects(app, Shape::Opacity { below: app.splat.faint });
    }
    ui.add(egui::Slider::new(&mut app.splat.large, 0.01..=5.0).logarithmic(true).text(tl!("Larger than")));
    if ui.button(tl!("Select Large Splats")).on_hover_text(tl!("Splats whose biggest axis is longer than the slider")).clicked() {
        select_all_objects(app, Shape::Size { above: app.splat.large });
    }
}

/// A histogram of one property over the active object's splats; a click on a bar or a drag across
/// bars selects their splats (Shift adds, Ctrl removes), as do From, To and Select Range.
fn data_section(app: &mut WeaveApp, ui: &mut Ui) {
    use weavecraft_splat::data::{Property, histogram};
    let pal = app.theme.palette(app.light);
    let active = app.splat.active;
    let s = &mut app.splat;
    egui::ComboBox::from_label(tl!("Property")).selected_text(tl!(s.data_property.label())).show_ui(ui, |ui| {
        for p in Property::ALL {
            ui.selectable_value(&mut s.data_property, p, tl!(p.label()));
        }
    });
    ui.add(egui::Slider::new(&mut s.data_bins, 8..=128).text(tl!("Bins")));
    let (property, bins) = (s.data_property, s.data_bins);
    let Some(o) = app.splat.session.scene.objects.get(active) else { return };
    let name = o.name.clone();
    let hist = histogram(o, property, bins);
    let s = &mut app.splat;
    let total: u32 = hist.counts.iter().sum();
    ui.label(
        egui::RichText::new(tlf!(
            "{name}: {count} splats from {min} to {max}",
            name = name,
            count = total,
            min = format!("{:.3}", hist.min),
            max = format!("{:.3}", hist.max)
        ))
        .color(pal.weak),
    );
    let width = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 90.0), Sense::click_and_drag());
    let n = hist.counts.len().max(1);
    s.data_bin = s.data_bin.min(n - 1);
    let cursor = s.data_bin;
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Histogram"));
        info.value = Some(cursor as f64);
        info
    });
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, pal.sunken);
    let top = hist.counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    let bar = rect.width() / n as f32;
    let value_at = |x: f32| hist.min + (hist.max - hist.min) * ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    let [lo, hi] = [s.data_range[0].min(s.data_range[1]), s.data_range[0].max(s.data_range[1])];
    for (k, c) in hist.counts.iter().enumerate() {
        // a log scale keeps small bins visible next to big ones
        let f = ((*c as f32).ln_1p() / top.ln_1p()).clamp(0.0, 1.0);
        let x = rect.left() + bar * k as f32;
        let (a, b) = hist.range(k);
        let inside = hi > lo && b > lo && a < hi;
        let r = Rect::from_min_max(pos2(x + 0.5, rect.bottom() - f * rect.height()), pos2(x + bar - 0.5, rect.bottom()));
        painter.rect_filled(r, 0.0, if inside { pal.accent } else { pal.weak });
        if k == cursor && resp.has_focus() {
            painter.rect_stroke(
                Rect::from_min_max(pos2(x, rect.top()), pos2(x + bar, rect.bottom())),
                0.0,
                Stroke::new(2.0, pal.text),
                egui::StrokeKind::Inside,
            );
        }
    }
    let mods = ui.input(|i| i.modifiers);
    // a drag starts where the button went down; one that stays inside a bar picks that bar
    if resp.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos())
    {
        s.data_drag = Some(p.x);
    }
    let bin_at = |x: f32| (((x - rect.left()) / bar).max(0.0) as usize).min(n - 1);
    let mut pick = None;
    if let (Some(start), Some(p)) = (s.data_drag, resp.interact_pointer_pos())
        && resp.dragged()
    {
        s.data_range = [value_at(start), value_at(p.x)];
    }
    let clicked_at = if resp.drag_stopped()
        && let Some(start) = s.data_drag.take()
    {
        let end = resp.interact_pointer_pos().map_or(start, |p| p.x);
        if (end - start).abs() < bar * 0.5 {
            Some(bin_at(start))
        } else {
            pick = Some((s.data_range[0], s.data_range[1]));
            None
        }
    } else if resp.clicked() {
        // a click from assistive technology has no pointer: it picks the keyboard's bar
        Some(resp.interact_pointer_pos().map_or(cursor, |p| bin_at(p.x)))
    } else if resp.has_focus() {
        // keys: Left and Right (Home, End) move along the bars, Space or Enter picks one; Tab
        // still moves on
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        let (left, right, home, end, go) = ui.input(|i| {
            (
                i.num_presses(egui::Key::ArrowLeft),
                i.num_presses(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::End),
                i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter),
            )
        });
        let mut k = if home {
            0
        } else if end {
            n - 1
        } else {
            cursor
        };
        k = k.saturating_sub(left).saturating_add(right).min(n - 1);
        s.data_bin = k;
        go.then_some(k)
    } else {
        None
    };
    if let Some(k) = clicked_at {
        s.data_bin = k;
        // widened a hair so values the histogram counted on a bar's edge are picked with it
        let eps = (hist.max - hist.min).abs() * 1.0e-5 + f32::EPSILON;
        let (a, b) = hist.range(k);
        let (a, b) = (a - eps, b + eps);
        s.data_range = [a, b];
        pick = Some((a, b));
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("From")).id;
        ui.add(egui::DragValue::new(&mut s.data_range[0]).speed(0.01)).labelled_by(l);
        let l = ui.label(tl!("To")).id;
        ui.add(egui::DragValue::new(&mut s.data_range[1]).speed(0.01)).labelled_by(l);
        if ui.button(tl!("Select Range")).clicked() {
            pick = Some((s.data_range[0], s.data_range[1]));
        }
    });
    if let Some((min, max)) = pick {
        let property = app.splat.data_property;
        run(app, Command::Select { object: active, shape: Shape::Range { property, min, max }, mode: mode_of(mods) });
    }
}

fn edit_section(app: &mut WeaveApp, ui: &mut Ui) {
    let any = selected(app) > 0;
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(any, egui::Button::new(tl!("Hide Selection"))).on_hover_text("H").clicked() {
            hide_selected(app);
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Lock Selection"))).on_hover_text("L").clicked() {
            lock_selected(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Show All Hidden")).clicked() {
            for object in 0..app.splat.session.scene.objects.len() {
                run(app, Command::Hide { object, hidden: false });
            }
        }
        if ui.button(tl!("Unlock All")).clicked() {
            for object in 0..app.splat.session.scene.objects.len() {
                run(app, Command::Lock { object, locked: false });
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(any, egui::Button::new(tl!("Split Selection"))).on_hover_text(tl!("Move the selection into its own object")).clicked() {
            each_selected(app, |object| Command::Split { object, name: None });
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Duplicate Selection"))).on_hover_text(tl!("Copy the selection into a new object")).clicked() {
            each_selected(app, |object| Command::Duplicate { object, offset: [0.0; 3] });
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Delete Selection"))).on_hover_text("Delete").clicked() {
            delete_selected(app);
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Crop to Selection"))).on_hover_text(tl!("Keep only the selected splats")).clicked() {
            each_selected(app, |object| Command::Crop { object });
        }
    });
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Neighbourhood")).id;
        ui.add(egui::DragValue::new(&mut app.splat.floater_spacing).range(0.001..=1000.0).speed(0.01)).labelled_by(l);
        let l = ui.label(tl!("Neighbours needed")).id;
        ui.add(egui::DragValue::new(&mut app.splat.floater_neighbours).range(1..=64)).labelled_by(l);
    });
    if ui
        .button(tl!("Remove Floaters"))
        .on_hover_text(tl!("Delete splats fainter than Fainter than, and splats with too few neighbours in the neighbourhood; one undo step per object"))
        .clicked()
    {
        let (faint, spacing, neighbours) = (app.splat.faint, app.splat.floater_spacing, app.splat.floater_neighbours);
        for object in (0..app.splat.session.scene.objects.len()).rev() {
            run(app, Command::RemoveFloaters { object, faint, spacing, neighbours });
        }
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(app.splat.can_undo(), egui::Button::new(tl!("Undo Edit"))).clicked() {
            app.undo();
        }
        if ui.add_enabled(app.splat.can_redo(), egui::Button::new(tl!("Redo Edit"))).clicked() {
            app.redo();
        }
    });
}

fn transform_section(app: &mut WeaveApp, ui: &mut Ui) {
    let any = selected(app) > 0;
    let s = &mut app.splat;
    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
        ui.horizontal(|ui| {
            let l = ui.label(tlf!("Move {axis}", axis = name)).id;
            ui.add(egui::DragValue::new(&mut s.translate[axis]).speed(0.02)).labelled_by(l);
            let l = ui.label(tlf!("Rotate {axis} (°)", axis = name)).id;
            ui.add(egui::DragValue::new(&mut s.rotate[axis]).speed(0.5)).labelled_by(l);
        });
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Scale")).id;
        ui.add(egui::DragValue::new(&mut s.scale).speed(0.01).range(0.001..=1000.0)).labelled_by(l);
    });
    if ui.add_enabled(any, egui::Button::new(tl!("Apply Transform"))).on_hover_text(tl!("Turn, scale and move the selection about its centre")).clicked() {
        let (t, r, sc) = (app.splat.translate, app.splat.rotate, app.splat.scale);
        each_selected(app, |object| Command::Transform { object, translate: t, rotate_deg: r, scale: sc });
        app.splat.translate = [0.0; 3];
        app.splat.rotate = [0.0; 3];
        app.splat.scale = 1.0;
    }
}

fn measure_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(tl!("With the Measure tool, click points in the scene.")).color(pal.weak));
    if app.splat.measure.is_empty() {
        ui.label(egui::RichText::new(tl!("No points picked.")).color(pal.weak));
    } else {
        ui.label(measurement_text(app));
    }
    if ui.add_enabled(!app.splat.measure.is_empty(), egui::Button::new(tl!("Clear Measurement"))).on_hover_text("D").clicked() {
        app.splat.measure.clear();
        app.splat.revision += 1;
    }
    ui.separator();
    let l = ui.label(tl!("Note text")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.note_text).desired_width(f32::INFINITY)).labelled_by(l);
    ui.label(egui::RichText::new(tl!("With the Note tool, click a point to pin the note.")).color(pal.weak));
    let mut remove = None;
    for (i, n) in app.splat.session.scene.annotations.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(&n.text);
            if ui.small_button(tlf!("Remove note {n}", n = i + 1)).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(index) = remove {
        run(app, Command::RemoveNote { index });
    }
    if ui
        .button(tl!("Add Camera at View"))
        .on_hover_text(tl!("Keep the current view as a camera pose; poses show in the scene and in the web viewer's tour"))
        .clicked()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        // the camera looks along +Z, turned by the orbit and tilt
        let q = {
            let (so, co) = (view.orbit * 0.5).sin_cos();
            let (st, ct) = (view.tilt * 0.5).sin_cos();
            // R = Ry(orbit) * Rx(tilt), then the camera is the inverse (world from view)
            let qy = [co, 0.0, so, 0.0];
            let qx = [ct, st, 0.0, 0.0];
            let r = weavecraft_splat::math::quat_mul(qy, qx);
            [r[0], -r[1], -r[2], -r[3]]
        };
        let name = tlf!("Camera {n}", n = app.splat.session.scene.cameras.len() + 1);
        run(app, Command::AddCamera { name, pos: view.eye(), rot: q, fov_deg: view.fov_deg });
    }
    cameras_section(app, ui);
}

/// The scene's cameras, with Import Cameras from a photogrammetry model or a Track solve.
fn cameras_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.separator();
    ui.label(egui::RichText::new(tlf!("{count} cameras", count = app.splat.session.scene.cameras.len())).color(pal.text));
    let mut remove = None;
    for (i, c) in app.splat.session.scene.cameras.iter().enumerate().take(50) {
        ui.horizontal(|ui| {
            ui.label(&c.name);
            if ui.small_button(tlf!("Remove camera {n}", n = i + 1)).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(index) = remove {
        run(app, Command::RemoveCamera { index });
    }
    let l = ui.label(tl!("Camera model folder")).id;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 80.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut app.splat.cameras_path).hint_text(tl!("A folder with cameras.txt and images.txt")).desired_width(w))
            .labelled_by(l);
        crate::browse::button(ui, "splat-cameras", crate::browse::Pick::Folder, &mut app.splat.cameras_path);
    });
    let folder = app.splat.cameras_path.trim().to_string();
    if ui
        .add_enabled(!folder.is_empty(), egui::Button::new(tl!("Import Cameras")))
        .on_hover_text(tl!("Adds the camera of every photo in a COLMAP text model, as photogrammetry tools and Track solves write it"))
        .clicked()
    {
        let folder = std::path::PathBuf::from(folder);
        match weavecraft_splat::import::colmap_cameras(&folder) {
            Ok((cmd, skipped)) => {
                if run(app, cmd) {
                    let count = app.splat.session.scene.cameras.len();
                    app.status = if skipped > 0 {
                        tlf!("Imported cameras: the scene has {count}; {skipped} unreadable lines skipped", count = count, skipped = skipped)
                    } else {
                        tlf!("Imported cameras: the scene has {count}", count = count)
                    };
                }
            }
            Err(e) => app.status = tlf!("Cameras not imported: {error}", error = e),
        }
    }
}

fn world_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let metres = app.splat.session.scene.in_metres;
    ui.label(egui::RichText::new(if metres { tl!("The scene is in metres.") } else { tl!("The scene is in its own units.") }).color(pal.weak));
    let points = app.splat.measure.clone();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Known length (m)")).id;
        ui.add(egui::DragValue::new(&mut app.splat.known_length).speed(0.01).range(0.001..=100_000.0)).labelled_by(l);
    });
    if ui
        .add_enabled(points.len() >= 2, egui::Button::new(tl!("Set Scale from First Two Points")))
        .on_hover_text(tl!("Measure something of known size, then give its length"))
        .clicked()
        && let [a, b, ..] = points.as_slice()
    {
        let length = app.splat.known_length;
        if run(app, Command::SetScale { from: *a, to: *b, length }) {
            app.splat.measure.clear();
        }
    }
    if ui
        .add_enabled(points.len() >= 3, egui::Button::new(tl!("Level Ground from First Three Points")))
        .on_hover_text(tl!("Pick three points on the floor"))
        .clicked()
        && let [a, b, c, ..] = points.as_slice()
    {
        if run(app, Command::LevelGround { points: [*a, *b, *c] }) {
            app.splat.measure.clear();
        }
        app.splat.frame();
    }
    if ui.add_enabled(!points.is_empty(), egui::Button::new(tl!("Set Origin to Last Point"))).clicked()
        && let Some(p) = points.last()
    {
        if run(app, Command::SetOrigin { pos: *p }) {
            app.splat.measure.clear();
        }
        app.splat.frame();
    }
    ui.separator();
    ui.label(egui::RichText::new(tl!("Where the origin is on Earth")).color(pal.weak));
    for (k, name) in [tl!("Latitude (°)"), tl!("Longitude (°)"), tl!("Height (m)")].into_iter().enumerate() {
        ui.horizontal(|ui| {
            let l = ui.label(name).id;
            ui.add(egui::DragValue::new(&mut app.splat.geo[k]).speed(0.0001)).labelled_by(l);
        });
    }
    ui.horizontal(|ui| {
        if ui.button(tl!("Set Location")).clicked() {
            let [lat, lon, alt] = app.splat.geo;
            run(app, Command::SetLocation { lat, lon, alt });
        }
        if ui.add_enabled(app.splat.session.scene.geo.is_some(), egui::Button::new(tl!("Clear Location"))).clicked() {
            run(app, Command::ClearLocation);
        }
    });
    if let (Some(anchor), Some(p)) = (app.splat.session.scene.geo, points.last()) {
        let (lat, lon, alt) = weavecraft_splat::measure::geo_from_scene(&anchor, *p);
        ui.label(tlf!("Last point: {lat}, {lon}, {alt} m", lat = format!("{lat:.6}"), lon = format!("{lon:.6}"), alt = format!("{alt:.1}")));
    }
}

/// The ids of the selected splats in the shown 4D frame.
fn clip_selection(app: &WeaveApp) -> Vec<weavecraft_splat4d::SplatId> {
    let Some(c) = &app.splat.clip else { return Vec::new() };
    app.splat.session.scene.objects.first().map(|o| o.selected().into_iter().filter_map(|i| c.ids.get(i).copied()).collect()).unwrap_or_default()
}

/// Runs a 4D edit; the status bar says what happened or why not.
fn clip_edit(app: &mut WeaveApp, what: &str, change: impl FnOnce(&mut weavecraft_splat4d::EditList)) {
    let Some(c) = app.splat.clip.as_mut() else { return };
    app.status = match c.editor.edit(change) {
        Ok(()) => {
            c.generation += 1;
            tlf!("{step} in the 4D clip", step = tl!(what))
        }
        Err(e) => tlf!("{step} refused: {error}", step = tl!(what), error = e),
    };
}

/// Adds 4D Splat Clip → Render Splats and 4D Clip Audio → Audio Out to the graph for `file`.
fn add_clip_to_graph(app: &mut WeaveApp, file: &str) {
    use weavecraft_engine::Command as G;
    use weavecraft_graph::{Edge, Socket};
    let add = |app: &mut WeaveApp, kind: &str| {
        app.add_node(kind);
        app.selected
    };
    let (Some(clip), Some(render)) = (add(app, "splat.clip4d"), add(app, "splat.render")) else {
        app.status = tl!("Could not add the clip's nodes").to_string();
        return;
    };
    app.apply(G::SetText { id: clip, key: "file".into(), value: Some(file.to_string()) });
    app.apply(G::Connect { edge: Edge { from: Socket { node: clip, port: 0 }, to: Socket { node: render, port: 0 } } });
    if let (Some(audio), Some(left), Some(right)) = (add(app, "audio.clip4d"), add(app, "audio.out"), add(app, "audio.out")) {
        app.apply(G::SetText { id: audio, key: "file".into(), value: Some(file.to_string()) });
        app.apply(G::Connect { edge: Edge { from: Socket { node: audio, port: 0 }, to: Socket { node: left, port: 0 } } });
        app.apply(G::Connect { edge: Edge { from: Socket { node: audio, port: 1 }, to: Socket { node: right, port: 0 } } });
    }
    app.status = tlf!("Added {file} to the graph: it plays with the transport", file = file);
}

fn clip_section(app: &mut WeaveApp, ui: &mut Ui) {
    clip_controls(app, ui);
    // the viewer picks up an opened clip or an edit on the next frame: make sure there is one
    if let Some(c) = &app.splat.clip
        && c.shown != Some((c.time, c.show, c.generation))
    {
        ui.ctx().request_repaint();
    }
}

/// A change to a 4D clip's time edits (trim, speed, reverse), applied as one step.
type ListEdit = Box<dyn FnOnce(&mut weavecraft_splat4d::EditList)>;

fn clip_controls(app: &mut WeaveApp, ui: &mut Ui) {
    use weavecraft_splat::clip4d::{Editor, Show};
    use weavecraft_splat4d::{EditOp, Selection, TimeRange, Transform};
    let pal = app.theme.palette(app.light);
    if app.splat.clip.is_none() {
        ui.label(
            egui::RichText::new(tl!("A 4D clip is splats that move over time: open a .4dgs clip, or build one from a folder of per-frame splat files."))
                .color(pal.weak),
        );
        let l = ui.label(tl!("Clip file or frame folder")).id;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 80.0).max(60.0);
            ui.add(egui::TextEdit::singleline(&mut app.splat.clip_path).desired_width(w)).labelled_by(l);
            crate::browse::button(ui, "splat-clip", crate::browse::Pick::Open, &mut app.splat.clip_path);
        });
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Frames per second")).id;
            ui.add(egui::DragValue::new(&mut app.splat.clip_fps).range(1.0..=240.0)).labelled_by(l);
        });
        let path = std::path::PathBuf::from(app.splat.clip_path.trim());
        let ready = !app.splat.clip_path.trim().is_empty();
        let mut opened = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new(tl!("Open 4D Clip"))).clicked() {
                opened = Some(Editor::open(&path));
            }
            if ui
                .add_enabled(ready, egui::Button::new(tl!("Build from Frame Folder")))
                .on_hover_text(tl!("Matches each splat from frame to frame, fades births and deaths and smooths the motion"))
                .clicked()
            {
                let fps = app.splat.clip_fps;
                opened = Some(weavecraft_splat::clip4d::build_from_folder(&path, fps, &mut |_, _| true).and_then(Editor::new));
            }
        });
        match opened {
            Some(Ok(editor)) => {
                let save = path.with_extension("4dgs");
                let save = if path.is_dir() { path.join("clip.4dgs") } else { save };
                app.status =
                    tlf!("4D clip: {count} splats over {seconds} s", count = editor.source.tracks.len(), seconds = format!("{:.2}", editor.duration()));
                app.splat.session.replace(weavecraft_splat::Scene::default());
                app.splat.clip = Some(ClipUi::new(editor, save.display().to_string()));
            }
            Some(Err(e)) => app.status = tlf!("Could not open {file}: {error}", file = path.display(), error = e),
            None => {}
        }
        return;
    }
    let selected_ids = clip_selection(app);
    let Some(c) = app.splat.clip.as_mut() else { return };
    let len = c.editor.duration();
    ui.add(egui::Slider::new(&mut c.time, 0.0..=len).text(tl!("Time (s)")));
    ui.horizontal(|ui| {
        if ui.button(if c.playing { tl!("Pause Clip") } else { tl!("Play Clip") }).clicked() {
            c.playing = !c.playing;
        }
        let has_b = c.editor.simplified.is_some();
        egui::ComboBox::from_label(tl!("Show")).selected_text(tl!(c.show.label())).show_ui(ui, |ui| {
            for s in Show::ALL {
                ui.add_enabled_ui(s == Show::A || has_b, |ui| {
                    ui.selectable_value(&mut c.show, s, tl!(s.label()));
                });
            }
        });
    });
    ui.separator();
    ui.label(
        egui::RichText::new(tlf!("Edits apply to the selected splats ({count}) through the whole clip, within the range.", count = selected_ids.len()))
            .color(pal.weak),
    );
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Range from (s)")).id;
        ui.add(egui::DragValue::new(&mut c.range[0]).range(0.0..=len).speed(0.01)).labelled_by(l);
        let l = ui.label(tl!("to (s)")).id;
        ui.add(egui::DragValue::new(&mut c.range[1]).range(0.0..=len).speed(0.01)).labelled_by(l);
        if ui.button(tl!("Whole Clip")).clicked() {
            c.range = [0.0, 0.0];
        }
    });
    let range = (c.range[1] > c.range[0]).then_some(TimeRange { start: c.range[0], end: c.range[1] });
    let any = !selected_ids.is_empty();
    let mut op = None;
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(any, egui::Button::new(tl!("Delete in Range"))).clicked() {
            op = Some(("Delete in Range", EditOp::Delete { selection: Selection::Ids(selected_ids.clone()), range }));
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Hide in Range"))).clicked() {
            op = Some(("Hide in Range", EditOp::Hide { selection: Selection::Ids(selected_ids.clone()), range }));
        }
    });
    ui.horizontal(|ui| {
        for (k, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let l = ui.label(tlf!("Move {axis}", axis = name)).id;
            ui.add(egui::DragValue::new(&mut c.move_by[k]).speed(0.01)).labelled_by(l);
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Move in Range"))).clicked() {
            op = Some((
                "Move in Range",
                EditOp::Transform { selection: Selection::Ids(selected_ids.clone()), range, transform: Transform::translate(c.move_by) },
            ));
        }
    });
    let (time, speed) = (c.time, c.speed);
    let mut trim: Option<(&str, ListEdit)> = None;
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Set In Here")).clicked() {
            trim = Some(("Set In", Box::new(move |l| l.trim_in = Some(time))));
        }
        if ui.button(tl!("Set Out Here")).clicked() {
            trim = Some(("Set Out", Box::new(move |l| l.trim_out = Some(time))));
        }
        let mut reverse = c.editor.edits.reverse;
        if ui.checkbox(&mut reverse, tl!("Reverse")).changed() {
            trim = Some(("Reverse", Box::new(move |l| l.reverse = reverse)));
        }
    });
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Speed")).id;
        ui.add(egui::DragValue::new(&mut c.speed).range(0.05..=20.0).speed(0.01)).labelled_by(l);
        if ui.button(tl!("Set Speed")).clicked() {
            trim = Some(("Set Speed", Box::new(move |l| l.speed = speed)));
        }
    });
    let e = &c.editor.edits;
    ui.label(
        egui::RichText::new(tlf!(
            "In {from} s, out {to} s, speed {speed}{reverse}; {ops} edits",
            from = format!("{:.2}", e.trim_in.unwrap_or(0.0)),
            to = format!("{:.2}", e.trim_out.unwrap_or(len)),
            speed = format!("{:.2}", e.speed),
            reverse = if e.reverse { tl!(", reversed") } else { "" },
            ops = e.ops.len()
        ))
        .color(pal.weak),
    );
    let (can_undo, can_redo) = (c.editor.can_undo(), c.editor.can_redo());
    let mut undo = 0;
    ui.horizontal(|ui| {
        if ui.add_enabled(can_undo, egui::Button::new(tl!("Undo 4D Edit"))).clicked() {
            undo = -1;
        }
        if ui.add_enabled(can_redo, egui::Button::new(tl!("Redo 4D Edit"))).clicked() {
            undo = 1;
        }
    });
    ui.separator();
    ui.add(egui::Slider::new(&mut c.keep, 0.05..=1.0).text(tl!("Keep (share of splats)")));
    ui.add(egui::Slider::new(&mut c.section_seconds, 0.25..=30.0).text(tl!("Section length (s)")));
    let mut simplify = false;
    let mut similarity = false;
    ui.horizontal(|ui| {
        simplify = ui.button(tl!("Simplify")).on_hover_text(tl!("Simplifies the clip in sections, keeping splat ids; the result is B, to compare")).clicked();
        similarity = ui.add_enabled(c.editor.simplified.is_some(), egui::Button::new(tl!("Compare Over Time"))).clicked();
    });
    if let Some(list) = &c.similarity
        && !list.is_empty()
    {
        let mean = list.iter().map(|(_, s)| s).sum::<f64>() / list.len() as f64;
        let (at, low) = list.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0.0, 1.0));
        ui.label(tlf!("Similarity: mean {mean}, lowest {low} at {at} s", mean = format!("{mean:.3}"), low = format!("{low:.3}"), at = format!("{at:.2}")));
    }
    ui.separator();
    let l = ui.label(tl!("Save clip to")).id;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 80.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut c.save_path).desired_width(w)).labelled_by(l);
        crate::browse::button(ui, "splat-clip-save", crate::browse::Pick::Save, &mut c.save_path);
    });
    let mut save = false;
    let mut to_graph = false;
    let mut close = false;
    ui.horizontal_wrapped(|ui| {
        save = ui.button(tl!("Save 4D Clip")).on_hover_text(tl!("Writes the clip with every edit, trim, speed and reverse baked in (.4dgs)")).clicked();
        to_graph =
            ui.button(tl!("Save and Add to Graph")).on_hover_text(tl!("Saves, then adds nodes that play the clip and its sound with the transport")).clicked();
        close = ui.button(tl!("Close 4D Clip")).clicked();
    });
    // act on what was pressed, now that the section's borrows are done
    if let Some((what, op)) = op {
        clip_edit(app, what, |l| l.ops.push(op));
    }
    if let Some((what, change)) = trim {
        clip_edit(app, what, change);
    }
    let Some(c) = app.splat.clip.as_mut() else { return };
    if undo != 0 {
        let done = if undo < 0 { c.editor.undo() } else { c.editor.redo() };
        if done {
            c.generation += 1;
        }
    }
    if simplify {
        let (keep, section) = (c.keep, c.section_seconds);
        app.status = match c.editor.simplify(keep, section) {
            Ok(n) => {
                c.generation += 1;
                c.show = Show::B;
                tlf!("Simplified to {count} splats: B", count = n)
            }
            Err(e) => tlf!("Not simplified: {error}", error = e),
        };
    }
    if similarity {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        c.similarity = c.editor.similarity(&view, 160, 100, 24);
    }
    if save || to_graph {
        let path = std::path::PathBuf::from(c.save_path.trim());
        match c.editor.save(&path) {
            Ok(bytes) => {
                app.status = tlf!("Wrote {file} ({kb} KB)", file = path.display(), kb = bytes / 1024);
                if to_graph {
                    add_clip_to_graph(app, &path.display().to_string());
                }
            }
            Err(e) => app.status = tlf!("Not saved: {error}", error = e),
        }
    }
    if close {
        app.splat.clip = None;
        app.splat.load_sample();
    }
}

/// The job the Render section's settings describe, from the current view.
pub(crate) fn render_job(app: &WeaveApp) -> weavecraft_splat::render::Job {
    use weavecraft_splat::render::{Job, Motion};
    let r = &app.splat.render;
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    let mut settings = app.splat.settings.clone();
    settings.show_selection = false;
    settings.max_splats = weavecraft_nodes::value::MAX_SPLATS;
    let lens = weavecraft_splat::still::Lens {
        aperture: r.aperture.max(0.0),
        focus: r.focus,
        shutter_orbit: r.shutter_deg.clamp(-360.0, 360.0).to_radians(),
        samples: r.samples.clamp(1, weavecraft_splat::still::MAX_SAMPLES),
    };
    Job {
        output: r.output,
        motion: if r.path_motion { Motion::CameraPath } else { Motion::Turn { degrees: r.turn_deg } },
        view,
        settings,
        width: r.width,
        height: r.height,
        frames: r.frames,
        fps: r.fps,
        lens,
        path: std::path::PathBuf::from(r.path.trim()),
    }
}

/// Starts the render job on a thread of its own.
pub(crate) fn start_render(app: &mut WeaveApp) {
    let job = render_job(app);
    let scene = app.splat.session.scene.clone();
    let shared = std::sync::Arc::new(std::sync::Mutex::new(RenderProgress::default()));
    let mine = std::sync::Arc::clone(&shared);
    let spawned = std::thread::Builder::new().name("splat-render".into()).spawn(move || {
        let r = weavecraft_splat::render::run(&scene, &job, &mut |done, total| {
            let mut p = lock_progress(&mine);
            p.done = done;
            p.total = total;
            !p.stop
        });
        lock_progress(&mine).result = Some(r);
    });
    match spawned {
        Ok(_) => {
            app.splat.render.job = Some(shared);
            app.status = tl!("Rendering…").to_string();
        }
        Err(e) => app.status = tlf!("Could not start the render: {error}", error = e),
    }
}

fn render_section(app: &mut WeaveApp, ui: &mut Ui) {
    use weavecraft_splat::render::Output;
    let pal = app.theme.palette(app.light);
    let cameras = app.splat.session.scene.cameras.len();
    let last_point = app.splat.measure.last().copied();
    let eye = {
        let mut v = app.splat.view.sanitized();
        v.fov_deg = app.splat.settings.fov_deg;
        v.eye()
    };
    let running = app.splat.render.job.is_some();
    let r = &mut app.splat.render;
    ui.add_enabled_ui(!running, |ui| {
        egui::ComboBox::from_label(tl!("Write")).selected_text(tl!(r.output.label())).show_ui(ui, |ui| {
            for o in Output::ALL {
                ui.selectable_value(&mut r.output, o, tl!(o.label()));
            }
        });
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Width")).id;
            ui.add(egui::DragValue::new(&mut r.width).range(16..=weavecraft_splat::render::MAX_SIDE)).labelled_by(l);
            if r.output != Output::Panorama {
                let l = ui.label(tl!("Height")).id;
                ui.add(egui::DragValue::new(&mut r.height).range(16..=weavecraft_splat::render::MAX_SIDE)).labelled_by(l);
            }
        });
        if r.output.moves() {
            ui.horizontal(|ui| {
                let l = ui.label(tl!("Frames")).id;
                ui.add(egui::DragValue::new(&mut r.frames).range(1..=weavecraft_splat::render::MAX_FRAMES)).labelled_by(l);
                let l = ui.label(tl!("Frames per second")).id;
                ui.add(egui::DragValue::new(&mut r.fps).range(1..=240)).labelled_by(l);
            });
            ui.horizontal(|ui| {
                ui.radio_value(&mut r.path_motion, false, tl!("Turn about the view"));
                let l = ui.label(tl!("Degrees")).id;
                ui.add_enabled(!r.path_motion, egui::DragValue::new(&mut r.turn_deg).range(-3600.0..=3600.0)).labelled_by(l);
            });
            if ui
                .add_enabled(cameras >= 2, egui::RadioButton::new(r.path_motion, tl!("Fly through the cameras")))
                .on_disabled_hover_text(tl!("Needs two cameras or more: Add Camera at View or Import Cameras"))
                .clicked()
            {
                r.path_motion = true;
            }
            if cameras < 2 {
                r.path_motion = false;
            }
        }
        if r.output != Output::Panorama {
            ui.label(egui::RichText::new(tl!("Lens: an aperture blurs what is off the focus distance; a shutter blurs the turn.")).color(pal.weak));
            ui.horizontal(|ui| {
                let l = ui.label(tl!("Aperture")).id;
                ui.add(egui::DragValue::new(&mut r.aperture).range(0.0..=100.0).speed(0.005)).labelled_by(l);
                let l = ui.label(tl!("Focus distance")).id;
                ui.add(egui::DragValue::new(&mut r.focus).range(0.0..=1.0e5).speed(0.05)).labelled_by(l);
            });
            if ui
                .add_enabled(last_point.is_some(), egui::Button::new(tl!("Focus on Last Point")))
                .on_disabled_hover_text(tl!("Pick a point with the Measure tool first"))
                .clicked()
                && let Some(p) = last_point
            {
                r.focus = weavecraft_splat::math::len(weavecraft_splat::math::sub(p, eye));
            }
            ui.horizontal(|ui| {
                let l = ui.label(tl!("Shutter (°)")).id;
                ui.add(egui::DragValue::new(&mut r.shutter_deg).range(-360.0..=360.0)).labelled_by(l);
                let l = ui.label(tl!("Samples")).id;
                ui.add(egui::DragValue::new(&mut r.samples).range(1..=weavecraft_splat::still::MAX_SAMPLES)).labelled_by(l);
            });
        }
        let l = ui.label(tl!("Render to")).id;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 80.0).max(60.0);
            ui.add(egui::TextEdit::singleline(&mut r.path).desired_width(w)).labelled_by(l);
            crate::browse::button(ui, "splat-render", crate::browse::Pick::Save, &mut r.path);
        });
    });
    let mut finished = None;
    if let Some(job) = &r.job {
        let mut p = lock_progress(job);
        if let Some(res) = p.result.take() {
            finished = Some(res);
        } else {
            let frac = p.done as f32 / p.total.max(1) as f32;
            ui.add(egui::ProgressBar::new(frac).text(tlf!("{done} of {total} frames", done = p.done, total = p.total.max(1))));
            if ui.button(tl!("Stop Render")).clicked() {
                p.stop = true;
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    } else {
        let ready = !r.path.trim().is_empty();
        if ui
            .add_enabled(ready, egui::Button::new(tl!("Start Render")))
            .on_hover_text(tl!("Renders from the current view on the processor, away from the interface"))
            .clicked()
        {
            start_render(app);
        }
        let can_play = cameras >= 2;
        let label = if app.splat.path_play.is_some() { tl!("Stop Camera Path") } else { tl!("Play Camera Path") };
        if ui.add_enabled(can_play, egui::Button::new(label)).on_disabled_hover_text(tl!("Needs two cameras or more")).clicked() {
            app.splat.path_play = if app.splat.path_play.is_some() { None } else { Some(0.0) };
        }
    }
    if let Some(res) = finished {
        app.splat.render.job = None;
        app.status = match res {
            Ok(done) => match done.files.as_slice() {
                [one] => tlf!("Rendered {frames} frames to {file}", frames = done.frames, file = one.display()),
                [first, ..] => tlf!("Rendered {frames} pictures, from {file}", frames = done.frames, file = first.display()),
                [] => tl!("Nothing was rendered").to_string(),
            },
            Err(e) => tlf!("Render stopped: {error}", error = e),
        };
        // this frame still showed the progress bar: draw Start Render and Play Camera Path again now
        ui.ctx().request_repaint();
    }
}

fn export_section(app: &mut WeaveApp, ui: &mut Ui) {
    let l = ui.label(tl!("Write to")).id;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 80.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut app.splat.export_path).desired_width(w)).labelled_by(l);
        crate::browse::button(ui, "splat-export", crate::browse::Pick::Save, &mut app.splat.export_path);
    });
    ui.checkbox(&mut app.splat.selected_only, tl!("Selected splats only"));
    ui.label(
        egui::RichText::new(tl!("The file name picks the format: .ply, .compressed.ply, .spz, or .glb (glTF for game engines)."))
            .color(app.theme.palette(app.light).weak),
    );
    if ui.add_enabled(!app.splat.export_path.trim().is_empty(), egui::Button::new(tl!("Export Scene"))).clicked() {
        let path = std::path::PathBuf::from(app.splat.export_path.trim());
        let scene = &app.splat.session.scene;
        let r = if app.splat.selected_only { weavecraft_splat::export_selection(scene, &path) } else { weavecraft_splat::export(scene, &path) };
        app.status = match r {
            Ok(f) => tlf!("Wrote {file} as {format}", file = path.display(), format = f.label()),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
    ui.separator();
    let l = ui.label(tl!("Collision file")).id;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 80.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut app.splat.collision_path).desired_width(w)).labelled_by(l);
        crate::browse::button(ui, "splat-collision", crate::browse::Pick::Save, &mut app.splat.collision_path);
    });
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Cell size")).id;
        ui.add(egui::DragValue::new(&mut app.splat.cell).speed(0.01).range(0.01..=10.0)).labelled_by(l);
        let l = ui.label(tl!("Head room")).id;
        ui.add(egui::DragValue::new(&mut app.splat.agent_height).speed(0.05).range(0.1..=10.0)).labelled_by(l);
    });
    if ui
        .add_enabled(!app.splat.collision_path.trim().is_empty(), egui::Button::new(tl!("Export Collision Voxels")))
        .on_hover_text(tl!("Solid cells and the columns a person can walk on"))
        .clicked()
    {
        let path = std::path::PathBuf::from(app.splat.collision_path.trim());
        let o = weavecraft_splat::voxel::Options { cell: app.splat.cell, agent_height: app.splat.agent_height, ..Default::default() };
        app.status = match weavecraft_splat::voxel::export(&app.splat.session.scene, &o, &path) {
            Ok(d) => tlf!("Wrote {file}: {solid} solid cells, {walkable} walkable columns", file = path.display(), solid = d.solid, walkable = d.walkable),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
    ui.separator();
    let l = ui.label(tl!("Web page")).id;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 80.0).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut app.splat.web_path).desired_width(w)).labelled_by(l);
        crate::browse::button(ui, "splat-web", crate::browse::Pick::Save, &mut app.splat.web_path);
    });
    let before = app.splat.web_form;
    egui::ComboBox::from_label(tl!("Web form")).selected_text(tl!(app.splat.web_form.label())).show_ui(ui, |ui| {
        for f in WebForm::ALL {
            ui.selectable_value(&mut app.splat.web_form, f, tl!(f.label()));
        }
    });
    if app.splat.web_form != before {
        // the file name follows the form
        let p = std::path::PathBuf::from(app.splat.web_path.trim());
        let ext = if app.splat.web_form == WebForm::Zip { "zip" } else { "html" };
        app.splat.web_path = p.with_extension(ext).display().to_string();
    }
    if ui
        .add_enabled(!app.splat.web_path.trim().is_empty(), egui::Button::new(tl!("Export Web Viewer")))
        .on_hover_text(tl!("One HTML file that shows the scene in a browser"))
        .clicked()
    {
        let path = std::path::PathBuf::from(app.splat.web_path.trim());
        let o =
            weavecraft_splat::web::WebOptions { title: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Splat scene").to_string(), ..Default::default() };
        let scene = &app.splat.session.scene;
        app.status = match app.splat.web_form {
            WebForm::OneFile => match weavecraft_splat::web::export(scene, &o, &path) {
                Ok(bytes) => tlf!("Wrote {file} ({kb} KB)", file = path.display(), kb = bytes / 1024),
                Err(e) => tlf!("Not exported: {error}", error = e),
            },
            WebForm::Streamed => match weavecraft_splat::web::export_streamed(scene, &o, &path) {
                Ok(files) => tlf!(
                    "Wrote {file} and {count} level files; serve the folder from a web server",
                    file = path.display(),
                    count = files.len().saturating_sub(1)
                ),
                Err(e) => tlf!("Not exported: {error}", error = e),
            },
            WebForm::Zip => match weavecraft_splat::web::export_zip(scene, &o, &path) {
                Ok(bytes) => tlf!("Wrote {file} ({kb} KB)", file = path.display(), kb = bytes / 1024),
                Err(e) => tlf!("Not exported: {error}", error = e),
            },
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat::SELECTED;

    #[test]
    fn dragging_orbits_and_the_wheel_zooms() {
        let mut v = OrbitView::default();
        let before = v;
        orbit_by(&mut v, vec2(100.0, 50.0));
        assert!(v.orbit < before.orbit && v.tilt > before.tilt);
        orbit_by(&mut v, vec2(0.0, 1.0e6));
        assert!(v.tilt <= 1.5, "looking straight down is held short");
        let d = v.distance;
        zoom_by(&mut v, 100.0);
        assert!(v.distance < d);
        zoom_by(&mut v, -1.0e9);
        assert!(v.distance.is_finite() && v.distance <= 1.0e6);
    }

    #[test]
    fn the_selected_flag_is_what_the_panel_counts() {
        let mut s = SplatUi::default();
        s.load_sample();
        assert!(s.has_scene());
        assert_eq!(s.session.scene.selected_count(), 0);
        s.run(&Command::Select { object: 0, shape: Shape::All, mode: Mode::Replace }).unwrap();
        assert_eq!(s.session.scene.selected_count(), s.session.scene.splat_count());
        assert!(s.session.scene.objects[0].flag(0, SELECTED));
    }

    fn kept_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("weavecraft-kept-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("song.weave-data")
    }

    #[test]
    fn a_kept_scene_comes_back_with_its_objects_flags_and_cameras() {
        let dir = kept_dir("round");
        let mut s = SplatUi::default();
        let cloud = weavecraft_splat::demo::cloud(500);
        let mut scene = weavecraft_splat::Scene::from_cloud("Left", cloud.clone());
        let mut right = weavecraft_splat::Object::new("Right", cloud.select(&(0..120).collect::<Vec<_>>()));
        right.visible = false;
        right.set(3, weavecraft_splat::HIDDEN, true);
        right.set(4, weavecraft_splat::LOCKED, true);
        scene.add_object(right).unwrap();
        scene.cameras.push(weavecraft_splat::CameraPose { name: "Shot".into(), pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0], fov_deg: 40.0 });
        s.set_scene(scene);
        s.save_kept(&dir).unwrap();

        let mut back = SplatUi::default();
        assert!(back.load_kept(&dir).unwrap());
        let (a, b) = (&s.session.scene, &back.session.scene);
        assert_eq!(b.splat_count(), a.splat_count());
        let names = |sc: &weavecraft_splat::Scene| sc.objects.iter().map(|o| (o.name.clone(), o.visible)).collect::<Vec<_>>();
        assert_eq!(names(b), names(a));
        assert_eq!(b.objects[1].count(weavecraft_splat::HIDDEN), a.objects[1].count(weavecraft_splat::HIDDEN));
        assert_eq!(b.objects[1].count(weavecraft_splat::LOCKED), a.objects[1].count(weavecraft_splat::LOCKED));
        assert_eq!(b.cameras.len(), a.cameras.len());

        // a second save replaces the first save's files instead of piling them up
        let files = |d: &std::path::Path| std::fs::read_dir(d).unwrap().count();
        let before = files(&dir);
        back.save_kept(&dir).unwrap();
        assert_eq!(files(&dir), before);

        // with no scene the kept files go and nothing comes back
        SplatUi::default().save_kept(&dir).unwrap();
        assert!(!SplatUi::default().load_kept(&dir).unwrap());
        assert_eq!(files(&dir), 0);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn nothing_kept_is_not_an_error_and_a_damaged_description_is() {
        let dir = kept_dir("missing");
        let mut s = SplatUi::default();
        assert!(!s.load_kept(&dir).unwrap());
        // the untouched sample scene is not written, and no folder appears for it
        s.load_sample();
        s.save_kept(&dir).unwrap();
        assert!(!dir.exists());

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(KEPT_JSON), b"{\"version\": 1, \"objects\": [ {\"name\": ").unwrap();
        let splats = s.session.scene.splat_count();
        assert!(s.load_kept(&dir).is_err());
        assert_eq!(s.session.scene.splat_count(), splats, "a failed load leaves the working scene alone");
        // a description that points outside the folder is refused
        std::fs::write(
            dir.join(KEPT_JSON),
            br#"{"version": 1, "objects": [{"name": "x", "visible": true, "splats": 3, "file": "../../etc/passwd", "flags": "splat-scene-1.flags"}]}"#,
        )
        .unwrap();
        assert!(s.load_kept(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
