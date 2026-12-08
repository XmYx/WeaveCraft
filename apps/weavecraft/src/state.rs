//! What the new panels remember between frames, and the small background-job helper they share.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use weavecraft_media::variations::{Plan, Take};

/// A piece of work on its own thread: poll it each frame, show its progress, take its result.
pub struct Job<T> {
    rx: mpsc::Receiver<Result<T, String>>,
    /// How many of `total` steps are done.
    pub progress: Arc<AtomicUsize>,
    pub total: usize,
}

impl<T: Send + 'static> Job<T> {
    /// Starts `work`, which reports its steps into the counter it is given.
    pub fn spawn(total: usize, work: impl FnOnce(Arc<AtomicUsize>) -> Result<T, String> + Send + 'static) -> Job<T> {
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(AtomicUsize::new(0));
        let p = progress.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work(p));
        });
        Job { rx, progress, total }
    }

    /// The result, once there is one. A thread that died without answering is an error.
    pub fn poll(&mut self) -> Option<Result<T, String>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("the job stopped before it finished".into())),
        }
    }

    /// Finished steps over total, 0..1.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.progress.load(Ordering::Relaxed) as f32 / self.total as f32).clamp(0.0, 1.0) }
    }
}

/// The Variations panel's fields and its running job.
#[derive(Default)]
pub struct VariationsUi {
    pub plan: Plan,
    pub dir: String,
    /// Empty means "from the patch".
    pub category: String,
    pub subcategory: String,
    pub job: Option<Job<Vec<Take>>>,
    pub last: Vec<Take>,
    /// How the audition picks the next take.
    pub pick: weavecraft_sched::variation::Pick,
    /// The audition's picker and the (count, seed, pick) it was made for.
    pub picker: Option<(weavecraft_sched::variation::Picker, (usize, u64, weavecraft_sched::variation::Pick))>,
    /// The take the audition is playing.
    pub playing_take: Option<usize>,
}

/// The Picture panel's chosen sequence and decoded frames.
#[derive(Default)]
pub struct PictureUi {
    pub chosen: Option<String>,
    pub add_path: String,
    /// The files of the chosen sequence, in order.
    pub files: Vec<PathBuf>,
    pub files_of: Option<String>,
    pub textures: BTreeMap<usize, egui::TextureHandle>,
    pub error: Option<String>,
    /// The chosen movie file, open, when the picture is a movie rather than a folder.
    pub movie: Option<weavecraft_nodes::movie::Movie>,
}

/// Which window is open over the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialog {
    #[default]
    None,
    Open,
    Render,
    Package,
    Models,
    /// Every model in the catalogue: licences to accept, downloads one by one.
    AiModels,
    /// Where to save a document that has no file yet, or a copy of one that has.
    SaveAs,
    /// The document has unsaved changes and something is about to replace it or close the window.
    Unsaved,
}

/// What waits for the answer to "save your changes?".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    /// Close the window.
    Close,
    /// A new, empty document.
    New,
    /// A new document from this template.
    Template(String),
    /// Open this file.
    Open(PathBuf),
}

/// The render window's fields and job, and the live recorder.
pub struct RenderUi {
    pub seconds: f64,
    /// Pictures per second of a sequence or movie.
    pub fps: f64,
    pub wav: String,
    /// The last frame's PNG (when `format` is `None`), or the sequence's or movie's path.
    pub png: String,
    /// `None`: the last frame only, as one PNG.
    pub format: Option<weavecraft_media::sequence::PictureFormat>,
    pub embed: bool,
    pub job: Option<Job<serde_json::Value>>,
    /// Asks a running render to stop between frames.
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Where and how Record writes.
    pub record_path: String,
    pub record_format: weavecraft_media::sequence::PictureFormat,
    pub recorder: Option<weavecraft_media::sequence::Recorder>,
    /// The window runner's frame count when the last recorded picture was taken.
    pub record_seen: u64,
}

impl Default for RenderUi {
    fn default() -> Self {
        RenderUi {
            seconds: 4.0,
            fps: 30.0,
            wav: String::new(),
            png: String::new(),
            format: None,
            embed: true,
            job: None,
            cancel: Arc::default(),
            record_path: String::new(),
            record_format: weavecraft_media::sequence::PictureFormat::ProRes,
            recorder: None,
            record_seen: 0,
        }
    }
}

/// Everything the live, Foley and dialog panels keep.
#[derive(Default)]
pub struct UiState {
    pub dialog: Dialog,
    /// The Save As window's path field.
    pub save_path: String,
    /// What goes ahead once the unsaved-changes question is answered.
    pub pending: Option<Pending>,
    /// The user has answered the question for closing: the window may close.
    pub close_confirmed: bool,
    pub open_path: String,
    pub package_path: String,
    pub render: RenderUi,
    pub variations: VariationsUi,
    pub picture: PictureUi,
    pub sound_library: crate::sound_library::LibraryUi,
    pub console_filter: String,
    pub new_macro: String,
    pub snapshot_name: String,
    /// The morph point while it is being dragged.
    pub morph_drag: Option<[f64; 2]>,
    /// The macro being dragged and its value.
    pub macro_drag: Option<(String, f64)>,
    /// How long the last UI frames took, in milliseconds.
    pub frame_ms: VecDeque<f32>,
    /// Models the user has been told about for this document.
    pub models_told: bool,
    /// The running model download, and the flag that cancels it.
    pub models_job: Option<Job<Vec<&'static str>>>,
    /// The AI Models window.
    pub ai_models: crate::ai_models::AiModelsUi,
    pub models_cancel: Arc<AtomicBool>,
    /// Command Search and the node search.
    pub palette: crate::palette::Palette,
    /// The node search at the pointer (Tab, or a wire let go on empty canvas).
    pub node_search: crate::node_search::NodeSearch,
    /// The shortcut overlay is up.
    pub shortcuts_open: bool,
    /// The shortcut overlay's search.
    pub overlay: crate::shortcut_overlay::OverlayUi,
    /// Which panel has the keys.
    pub keys: crate::actions::KeyTarget,
    /// The radial menu, while it is up.
    pub radial: crate::radial::Radial,
    /// How the output picture is shown.
    pub view: crate::view_options::ViewOptions,
    /// The Timeline pane: what the run has done so far, and how it is shown.
    pub timeline: crate::timeline::TimelineUi,
    /// The Track page: the picked track, the hidden layers and the footage view.
    pub track: crate::footage::TrackUi,
    /// The Perform panel and the control-app view.
    pub perform: crate::perform::PerformUi,
    /// The Learn panel.
    pub learn: crate::learn::LearnUi,
    /// The Channels panel.
    pub channels: crate::channels::ChannelsUi,
    /// The Cue List panel.
    pub cues: crate::cue_list::CueUi,
    /// The Remote panel and the server it runs.
    pub remote: crate::remote_host::RemoteUi,
    /// The component library and the Components panel.
    pub library: crate::library::LibraryUi,
    /// Seconds a snapshot recalled from the Morph Pad fades over.
    pub snapshot_fade: f64,
    /// Watchpoints on wires.
    pub debug: crate::debugger::DebugUi,
    /// The output picture's own window.
    pub output_window: crate::output_window::OutputWindowUi,
    /// The Curve Editor.
    pub curve: crate::curve_editor::CurveUi,
    /// A parameter waiting for an OSC message to link to.
    pub osc_learn: crate::osc_learn::OscLearn,
    /// A panel a panel body asked to bring up; shown before the dock draws next.
    pub pending_pane: Option<crate::dock::Pane>,
    /// The tempo in force and where it comes from (Clip Grid).
    pub tempo: crate::tempo_sync::TempoUi,
    /// The Run Queue panel and its running batch.
    pub run_queue: crate::run_queue::QueueUi,
    /// The Sync panel: leading or following other machines.
    pub sync: crate::machine_sync::SyncUi,
    /// The Merge panel.
    pub merge: crate::merge_ui::MergeUi,
    /// The Export panel.
    pub export: crate::export_ui::ExportUi,
}

impl UiState {
    /// Notes how long a UI frame took (the last 240 are kept).
    pub fn note_frame(&mut self, dt: f32) {
        if dt.is_finite() && dt >= 0.0 {
            self.frame_ms.push_back(dt * 1000.0);
            while self.frame_ms.len() > 240 {
                self.frame_ms.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_reports_progress_and_its_result() {
        let mut j = Job::spawn(4, |p| {
            for i in 1..=4 {
                p.store(i, Ordering::Relaxed);
            }
            Ok(7)
        });
        let mut got = None;
        // Up to ten seconds: printing a panic's backtrace can take a while on a loaded runner.
        for _ in 0..2000 {
            if let Some(r) = j.poll() {
                got = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got, Some(Ok(7)));
        assert_eq!(j.fraction(), 1.0);
    }

    #[test]
    fn a_job_that_panics_is_an_error_not_a_hang() {
        let mut j: Job<u8> = Job::spawn(1, |_| panic!("boom"));
        let mut got = None;
        // Up to ten seconds: printing a panic's backtrace can take a while on a loaded runner.
        for _ in 0..2000 {
            if let Some(r) = j.poll() {
                got = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(got, Some(Err(_))));
    }

    #[test]
    fn frame_times_are_bounded() {
        let mut s = UiState::default();
        for _ in 0..1000 {
            s.note_frame(0.016);
        }
        s.note_frame(f32::NAN);
        assert_eq!(s.frame_ms.len(), 240);
    }
}
