//! The docking shell, on the suite's dock (`craft_behavior::dock` shown by
//! `craft_ui::patterns::dock::DockArea`). Each workspace keeps its own arrangement: its main view
//! in the middle (protected: it stays docked and open), the browser on the left, its own panel
//! and the inspector on the right, and the timeline under the main view. Panels can be moved,
//! tabbed, floated and closed; switching workspaces keeps each one's arrangement, and every
//! arrangement is written to `panels.json` in the settings folder a moment after it changes, so
//! the next launch opens as the last one left off.
//!
//! The graph, browser (node library), inspector, output, timeline (transport) and history run on
//! the engine now; the Spectrogram records an audio node's output and draws it scrolling, with
//! its display controls, and the Loudness panel reads it to the broadcast and streaming
//! standards; the Footage and Splat View main views show the live output until their own editors
//! land, and Sound Models lists the Foley nodes. The rest are empty
//! states that say what arrives there and in which roadmap phase (docs/ROADMAP.md).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_behavior::dock::{Layout, Node, Permissions, SplitSize};
use craft_behavior::flow::Axis;
use craft_ui::contract::{Bind, BodyCx, PlainData, SizeLimits, Tracked};
use craft_ui::docking::{DockConfig, DockPanels, PanelSpec, PanelSpecs};
use craft_ui::patterns::dock::DockArea;
use egui::Ui;
use weavecraft_core::Workspace;

use crate::app::WeaveApp;

/// What the dock shows for one workspace.
pub type Arrangement = craft_behavior::dock::Workspace<Pane>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Pane {
    Graph,
    Inspector,
    Browser,
    History,
    Timeline,
    Output,
    Perform,
    Spectrogram,
    Loudness,
    Modules,
    Notes,
    Layers,
    Footage,
    Tracks,
    Models,
    Variations,
    Library,
    SplatView,
    Selection,
    Console,
    Monitor,
    Dashboard,
    Morph,
    Picture,
    Devices,
    Capture,
    Learn,
    Curves,
    Channels,
    Cues,
    Remote,
    Components,
    ClipGrid,
    RunQueue,
    Sync,
    Merge,
    Export,
}

impl Pane {
    pub const ALL: [Pane; 37] = [
        Pane::Graph,
        Pane::Inspector,
        Pane::Browser,
        Pane::History,
        Pane::Timeline,
        Pane::Output,
        Pane::Perform,
        Pane::Spectrogram,
        Pane::Loudness,
        Pane::Modules,
        Pane::Notes,
        Pane::Layers,
        Pane::Footage,
        Pane::Tracks,
        Pane::Models,
        Pane::Variations,
        Pane::Library,
        Pane::SplatView,
        Pane::Selection,
        Pane::Console,
        Pane::Monitor,
        Pane::Dashboard,
        Pane::Morph,
        Pane::Picture,
        Pane::Devices,
        Pane::Capture,
        Pane::Learn,
        Pane::Curves,
        Pane::Channels,
        Pane::Cues,
        Pane::Remote,
        Pane::Components,
        Pane::ClipGrid,
        Pane::RunQueue,
        Pane::Sync,
        Pane::Merge,
        Pane::Export,
    ];

    pub fn label(self) -> String {
        match self {
            Pane::Graph => tl!("Graph"),
            Pane::Inspector => tl!("Inspector"),
            Pane::Browser => tl!("Browser"),
            Pane::History => tl!("History"),
            Pane::Timeline => tl!("Timeline"),
            Pane::Output => tl!("Output"),
            Pane::Perform => tl!("Perform"),
            Pane::Spectrogram => tl!("Spectrogram"),
            Pane::Loudness => tl!("Loudness"),
            Pane::Modules => tl!("Modules"),
            Pane::Notes => tl!("Notes"),
            Pane::Layers => tl!("Layers"),
            Pane::Footage => tl!("Footage"),
            Pane::Tracks => tl!("Tracks"),
            Pane::Models => tl!("Sound Models"),
            Pane::Variations => tl!("Variations"),
            Pane::Library => tl!("Sound Library"),
            Pane::SplatView => tl!("Splat View"),
            Pane::Selection => tl!("Selection"),
            Pane::Capture => tl!("Capture"),
            Pane::Console => tl!("Console"),
            Pane::Monitor => tl!("Monitor"),
            Pane::Dashboard => tl!("Dashboard"),
            Pane::Morph => tl!("Morph Pad"),
            Pane::Picture => tl!("Picture"),
            Pane::Devices => tl!("Devices"),
            Pane::Learn => tl!("Learn"),
            Pane::Curves => tl!("Curve Editor"),
            Pane::Channels => tl!("Channels"),
            Pane::Cues => tl!("Cue List"),
            Pane::Remote => tl!("Remote"),
            Pane::Components => tl!("Components"),
            Pane::ClipGrid => tl!("Clip Grid"),
            Pane::RunQueue => tl!("Run Queue"),
            Pane::Sync => tl!("Sync"),
            Pane::Merge => tl!("Merge"),
            Pane::Export => tl!("Export"),
        }
        .to_string()
    }

    /// What the panel will hold, and when (the empty state's text).
    pub fn hint(self) -> String {
        match self {
            Pane::Graph => tl!("Nodes, ports and wires, coloured by clock."),
            Pane::Inspector => tl!("The selected node's parameters."),
            Pane::Browser => tl!("The node library; media, models and presets follow (phase 3)."),
            Pane::History => tl!("Every step of the shared undo history."),
            Pane::Timeline => tl!("The transport, the tempo, and the run so far: level, engine load and dropouts against time. Clips follow (phase 3)."),
            Pane::Output => tl!("The live output with its view choices; mapped outputs follow (phase 3)."),
            Pane::Perform => tl!("Large controls over the running graph: chosen parameters and macros, saved with the document."),
            Pane::Spectrogram => tl!("An audio node's output as a scrolling spectrogram, with selection, loudness and edit modules."),
            Pane::Loudness => tl!("Loudness to the broadcast and streaming standards."),
            Pane::Modules => tl!("Edit modules for the selection, with preview, bypass, delta and presets."),
            Pane::Notes => tl!("The clip's note objects: correct detection and edit pitch, timing and level per note."),
            Pane::Layers => tl!("Separated stems over the source spectrogram, with mute and solo."),
            Pane::Footage => tl!("The shot with every track, shape and the solved 3D points drawn over it."),
            Pane::Tracks => tl!("The error browser: tracks ranked by how badly they jump; planar tracks, shapes and solves are in the footage view."),
            Pane::Models => tl!("The sound models; material and object editors arrive in phase 7."),
            Pane::Variations => tl!("Batch variations of a patch, named and tagged for a sound library."),
            Pane::Library => {
                tl!("Every sound model, voice preset and saved patch: search, filter by tag, a map of similar sounds, and find by an example recording.")
            }
            Pane::SplatView => tl!("Open a splat scene to look around it: orbit, select and edit."),
            Pane::Selection => tl!("Splat selection tools and edits."),
            Pane::Capture => tl!("Photos or video frames to trained splats."),
            Pane::Console => tl!("Every node output's live value, with probes."),
            Pane::Monitor => tl!("What the engine and each node cost."),
            Pane::Dashboard => tl!("Macro controls that move many parameters."),
            Pane::Morph => tl!("Blend four parameter snapshots on a square."),
            Pane::Picture => tl!("A picture that plays in time with the transport."),
            Pane::Devices => tl!("Audio devices and cameras: output, live input, latency, dropouts and camera sources."),
            Pane::Curves => tl!("A Curve node's keys against time: draw a gesture or edit the keys."),
            Pane::Learn => tl!("Tips, example documents and a help page for every node type."),
            Pane::Channels => tl!("Named values the whole document shares, with glides, presets, OSC and MIDI."),
            Pane::Components => tl!("Saved modules and installed packages, to insert into the document."),
            Pane::ClipGrid => {
                tl!("Every Clip Deck as a layer of clips to launch on the beat, the blend mode of each layer, and the tempo and where it comes from.")
            }
            Pane::RunQueue => tl!("Offline renders lined up and run one after another in the background, again on each save if asked."),
            Pane::Sync => tl!("One graph across several machines: lead from this one, or follow another, frame-locked."),
            Pane::Merge => tl!("A three-way merge of document files from version control, and setting git up to use it."),
            Pane::Export => tl!("The document taken to other hosts: an embed kit, a bundle for a small device, a web page."),
            Pane::Remote => tl!("The document served for remote control: a web remote, an OSCQuery tree and OSC, optionally announced on the network."),
            Pane::Cues => tl!("The show's cues: each recalls a snapshot and channel preset over a fade; Go steps through them."),
        }
        .to_string()
    }

    /// The panel's id for `--panel`: its English name in lower case without spaces.
    pub fn id(self) -> String {
        format!("{self:?}").to_lowercase()
    }

    pub fn from_id(id: &str) -> Option<Pane> {
        let id = id.to_lowercase().replace([' ', '-', '_'], "");
        Pane::ALL.into_iter().find(|p| p.id() == id)
    }

    fn index(self) -> usize {
        Pane::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }
}

/// The workspace's main view: the protected document panel in the middle.
pub fn main_view(ws: Workspace) -> Pane {
    match ws {
        Workspace::Live => Pane::Graph,
        Workspace::Spectral => Pane::Spectrogram,
        Workspace::Track => Pane::Footage,
        Workspace::Foley => Pane::Models,
        Workspace::Splat => Pane::SplatView,
    }
}

/// The workspace's own side panel.
fn side_view(ws: Workspace) -> Pane {
    match ws {
        Workspace::Live => Pane::Output,
        Workspace::Spectral => Pane::Layers,
        Workspace::Track => Pane::Tracks,
        Workspace::Foley => Pane::Variations,
        Workspace::Splat => Pane::Selection,
    }
}

fn permissions(ws: Workspace, pane: Pane) -> Permissions {
    if pane == main_view(ws) { Permissions::PROTECTED.accepts_splits(true) } else { Permissions::ALL }
}

fn tabs(panels: &[Pane]) -> Node<Pane> {
    Node::tabs(panels.to_vec(), 0)
}

/// A workspace's first arrangement.
pub fn default_layout(ws: Workspace) -> Layout<Pane> {
    let main = main_view(ws);
    let bottom = if ws == Workspace::Live {
        tabs(&[
            Pane::Timeline,
            Pane::Perform,
            Pane::ClipGrid,
            Pane::Curves,
            Pane::Cues,
            Pane::Dashboard,
            Pane::Morph,
            Pane::Channels,
            Pane::Console,
            Pane::Monitor,
            Pane::Devices,
            Pane::Remote,
        ])
    } else {
        tabs(&[Pane::Graph, Pane::Timeline, Pane::Morph])
    };
    let top = if ws == Workspace::Spectral { tabs(&[main, Pane::Notes]) } else { tabs(&[main]) };
    let centre = Node::split(Axis::Y, SplitSize::FixedSecond(220.0), top, bottom);
    let side: Vec<Pane> = match ws {
        Workspace::Foley => vec![Pane::Variations, Pane::Library, Pane::Picture],
        Workspace::Spectral => vec![Pane::Layers, Pane::Modules],
        // photos to splats sits beside the selection tools
        Workspace::Splat => vec![side_view(ws), Pane::Capture],
        _ => vec![side_view(ws)],
    };
    let lower: &[Pane] = if ws == Workspace::Spectral { &[Pane::Loudness, Pane::Inspector, Pane::History] } else { &[Pane::Inspector, Pane::History] };
    let right = Node::split(Axis::Y, SplitSize::Ratio(0.5), tabs(&side), tabs(lower));
    let middle = Node::split(Axis::X, SplitSize::FixedSecond(300.0), centre, right);
    Layout::new(Some(Node::split(Axis::X, SplitSize::FixedFirst(220.0), tabs(&[Pane::Browser, Pane::Learn, Pane::Components]), middle)), Vec::new())
}

/// Every workspace's arrangement.
pub struct Docks {
    by: BTreeMap<Workspace, Arc<Arrangement>>,
    /// The file the arrangements are kept in between launches; `None` keeps them for this run
    /// only (tests, screenshots).
    file: Option<PathBuf>,
    /// When an arrangement changed and has not been written yet.
    dirty: Option<Instant>,
}

impl Default for Docks {
    fn default() -> Self {
        Docks { by: Workspace::ALL.into_iter().map(|w| (w, Arc::new(Arrangement::new(default_layout(w))))).collect(), file: None, dirty: None }
    }
}

/// The file in the settings folder that keeps the arrangements.
pub const LAYOUT_FILE: &str = "panels.json";
/// The format of [`LAYOUT_FILE`]; a file of another version is set aside for the first arrangements.
const LAYOUT_VERSION: u32 = 1;
/// The largest arrangements file read.
const MAX_LAYOUT_BYTES: u64 = 4 << 20;
/// How long a change waits before it is written, so a drag writes once.
const SAVE_AFTER: Duration = Duration::from_secs(1);

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedDocks {
    version: u32,
    workspaces: BTreeMap<String, Arrangement>,
}

impl Docks {
    /// The arrangements kept in `dir` (the settings folder) from the last launch; any workspace
    /// whose saved arrangement is missing, unreadable or broken starts from its first one. Changes
    /// are written back there.
    pub fn load(dir: Option<&Path>) -> Docks {
        let mut docks = Docks { file: dir.map(|d| d.join(LAYOUT_FILE)), ..Docks::default() };
        let Some(file) = docks.file.clone() else { return docks };
        let read = std::fs::metadata(&file).ok().filter(|m| m.len() <= MAX_LAYOUT_BYTES).and_then(|_| std::fs::read(&file).ok());
        let Some(bytes) = read else { return docks };
        match Self::restore(&bytes) {
            Ok(by) => docks.by.extend(by),
            Err(e) => log::warn!("{}: {e}; starting from the first panel arrangements", file.display()),
        }
        docks
    }

    /// The arrangements in a saved file, each checked and repaired against this build's panels.
    fn restore(bytes: &[u8]) -> Result<BTreeMap<Workspace, Arc<Arrangement>>, String> {
        let saved: SavedDocks = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if saved.version != LAYOUT_VERSION {
            return Err(format!("arrangements of version {}", saved.version));
        }
        let mut by = BTreeMap::new();
        for (id, mut a) in saved.workspaces {
            let Some(ws) = Workspace::from_id(&id) else { continue };
            let first = Arrangement::new(default_layout(ws));
            a.reconcile(|_| true, |p| permissions(ws, *p), &first);
            if a.validate().is_ok() && a.layout().contains(&main_view(ws)) {
                by.insert(ws, Arc::new(a));
            }
        }
        Ok(by)
    }

    /// The arrangements as the file keeps them.
    fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let saved = SavedDocks { version: LAYOUT_VERSION, workspaces: self.by.iter().map(|(w, a)| (w.id().to_string(), (**a).clone())).collect() };
        serde_json::to_vec_pretty(&saved).map_err(|e| e.to_string())
    }

    /// Writes the arrangements when one changed a moment ago, or at once with `now` (the window
    /// closing). A failed write is logged and tried again on the next change.
    pub fn flush(&mut self, now: bool) {
        let (Some(file), Some(since)) = (&self.file, self.dirty) else { return };
        if !now && since.elapsed() < SAVE_AFTER {
            return;
        }
        self.dirty = None;
        let written = self.to_bytes().and_then(|b| {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            craft_atomic::atomic_write(file, &b).map_err(|e| e.to_string())
        });
        if let Err(e) = written {
            log::warn!("{}: {e}", file.display());
        }
    }

    /// Whether a change waits to be written.
    #[cfg(test)]
    pub fn unsaved(&self) -> bool {
        self.dirty.is_some()
    }

    /// The arrangement shown for `ws` (the shared `Arc`, so an idle pass reads no spec).
    pub fn get(&self, ws: Workspace) -> Arc<Arrangement> {
        self.by.get(&ws).cloned().unwrap_or_else(|| Arc::new(Arrangement::new(default_layout(ws))))
    }

    fn put(&mut self, ws: Workspace, a: Arc<Arrangement>) {
        let same = self.by.get(&ws).is_some_and(|b| Arc::ptr_eq(b, &a) || **b == *a);
        if !same {
            self.by.insert(ws, a);
            self.dirty.get_or_insert_with(Instant::now);
        }
    }

    /// Puts one workspace back to its first arrangement.
    pub fn reset(&mut self, ws: Workspace) {
        self.put(ws, Arc::new(Arrangement::new(default_layout(ws))));
    }

    /// Whether `pane` is shown in `ws`, docked or floating.
    pub fn shows(&self, ws: Workspace, pane: Pane) -> bool {
        self.get(ws).layout().contains(&pane)
    }

    /// Shows or closes `pane` in `ws`. A shown panel goes back where it was closed (into the
    /// first group that takes tabs when it has never been open) and becomes the front tab of its
    /// group; the main view cannot be closed.
    pub fn set_visible(&mut self, ws: Workspace, pane: Pane, visible: bool) -> Result<(), String> {
        let mut arrangement = (*self.get(ws)).clone();
        arrangement.set_visible(pane, visible, None, false, |p| permissions(ws, *p)).map_err(|e| format!("{e:?}"))?;
        self.put(ws, Arc::new(arrangement));
        Ok(())
    }
}

/// What the dock reads of the panels: their tab names and the workspace whose main view is
/// protected.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
struct Specs {
    labels: Vec<String>,
    #[plain_data(assume = "a fieldless Copy enum from weavecraft-core, which may not depend on craft-ui")]
    workspace: Workspace,
}

impl PanelSpecs<Pane> for Specs {
    fn spec(&self, panel: &Pane) -> PanelSpec {
        let label = self.labels.get(panel.index()).cloned().unwrap_or_default();
        let main = *panel == main_view(self.workspace);
        let min = if main { egui::vec2(240.0, 160.0) } else { egui::vec2(120.0, 60.0) };
        let spec = PanelSpec::new(label).limits(SizeLimits::at_least(min)).float_size(egui::vec2(320.0, 380.0)).host_body();
        if main { spec.canvas() } else { spec }
    }

    fn permissions(&self, panel: &Pane) -> Permissions {
        permissions(self.workspace, *panel)
    }
}

thread_local! {
    /// The specs the dock reads, kept between passes so their revision moves only when a label
    /// or the workspace changes.
    static SPECS: std::cell::RefCell<Tracked<Specs>> = std::cell::RefCell::new(Tracked::default());
}

struct Bodies<'a> {
    app: &'a mut WeaveApp,
}

impl DockPanels<Pane> for Bodies<'_> {
    fn body(&mut self, pane: &Pane, ui: &mut Ui, _: &mut BodyCx<'_>) {
        self.draw(pane, ui);
        // the panel the pointer moves into, or the focus lands in, gets the panel shortcuts
        crate::actions::note_panel(self.app, *pane, ui);
    }
}

impl Bodies<'_> {
    fn draw(&mut self, pane: &Pane, ui: &mut Ui) {
        match pane {
            Pane::Graph => crate::graph_view::show(self.app, ui),
            Pane::SplatView => crate::splat_view::view(self.app, ui),
            other => {
                egui::Frame::new().inner_margin(PANEL_MARGIN).show(ui, |ui| match other {
                    Pane::History => history_body(self.app, ui),
                    Pane::Browser => crate::panels::library(self.app, ui, None),
                    Pane::Models => crate::panels::models(self.app, ui),
                    Pane::Inspector => crate::panels::inspector(self.app, ui),
                    Pane::Output => crate::panels::output(self.app, ui),
                    Pane::Timeline => crate::timeline::show(self.app, ui),
                    Pane::Tracks => crate::track_errors::show(self.app, ui),
                    Pane::Capture => crate::capture_panel::show(self.app, ui),
                    Pane::Spectrogram => crate::spectral_ui::main_view(self.app, ui),
                    Pane::Loudness => crate::spectral_ui::loudness_panel(self.app, ui),
                    Pane::Modules => crate::spectral_ui::modules_panel(self.app, ui),
                    Pane::Footage => crate::footage::footage(self.app, ui),
                    Pane::Selection => crate::splat_view::selection_panel(self.app, ui),
                    Pane::Console => crate::live_panels::console(self.app, ui),
                    Pane::Monitor => crate::live_panels::monitor(self.app, ui),
                    Pane::Devices => crate::audio_io::devices_pane(self.app, ui),
                    Pane::Dashboard => crate::live_panels::dashboard(self.app, ui),
                    Pane::Morph => crate::live_panels::morph(self.app, ui),
                    Pane::Variations => crate::foley_panels::variations_panel(self.app, ui),
                    Pane::Picture => crate::foley_panels::picture_panel(self.app, ui),
                    Pane::Library => crate::sound_library::show(self.app, ui),
                    Pane::Notes => crate::notes_view::show(self.app, ui),
                    Pane::Perform => crate::perform::show(self.app, ui),
                    Pane::Learn => crate::learn::show(self.app, ui),
                    Pane::Curves => crate::curve_editor::show(self.app, ui),
                    Pane::Channels => crate::channels::show(self.app, ui),
                    Pane::Cues => crate::cue_list::show(self.app, ui),
                    Pane::Remote => crate::remote_host::show(self.app, ui),
                    Pane::Components => crate::library::show(self.app, ui),
                    Pane::ClipGrid => crate::clip_grid::show(self.app, ui),
                    Pane::RunQueue => crate::run_queue::show(self.app, ui),
                    Pane::Sync => crate::machine_sync::show(self.app, ui),
                    Pane::Merge => crate::merge_ui::show(self.app, ui),
                    Pane::Export => crate::export_ui::show(self.app, ui),
                    Pane::Layers => crate::stems_view::show(self.app, ui),
                    _ => empty_state(self.app, ui, *other),
                });
            }
        }
    }
}

/// The dock for the current workspace.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let ws = app.workspace;
    let mut shown = app.docks.get(ws);
    let labels: Vec<String> = Pane::ALL.iter().map(|p| p.label()).collect();
    let specs = SPECS.with(|s| {
        let mut s = s.borrow_mut();
        if s.labels != labels {
            s.labels = labels;
        }
        if s.workspace != ws {
            s.workspace = ws;
        }
        std::mem::take(&mut *s)
    });
    let output = {
        let mut bodies = Bodies { app: &mut *app };
        DockArea::new(format!("weavecraft-dock-{}", ws.id()), Bind::bound(&mut shown), &specs, &mut bodies, DockConfig::default()).show(ui)
    };
    SPECS.with(|s| *s.borrow_mut() = specs);
    if let Some(e) = &output.error {
        log::warn!("panel layout: {:?}; restoring the default layout", e.error);
        app.docks.reset(ws);
        return;
    }
    app.docks.put(ws, shown);
    app.docks.flush(false);
}

/// Inner margin of every panel body, so text never touches the panel edge.
const PANEL_MARGIN: egui::Margin = egui::Margin { left: 10, right: 10, top: 8, bottom: 8 };

fn empty_state(app: &WeaveApp, ui: &mut Ui, pane: Pane) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(pane.hint()).color(pal.weak));
}

/// The undo history, newest first. The newest step is where the document is; clicking an older
/// one goes back to it (Redo comes forward again).
fn history_body(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let steps = app.session.history();
    if steps.is_empty() {
        empty_state(app, ui, Pane::History);
        return;
    }
    let count = steps.len();
    let mut back = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (i, s) in steps.iter().enumerate().rev().take(200) {
            let now = i + 1 == count;
            let text = egui::RichText::new(format!("{}  {}", i + 1, tl!(s))).color(pal.text);
            let tip = if now { tl!("Where the document is now") } else { tl!("Go back to this step; Redo comes forward again") };
            if ui.selectable_label(now, text).on_hover_text(tip).clicked() && !now {
                back = Some(count - 1 - i);
            }
        }
    });
    if let Some(steps) = back {
        app.undo_steps(steps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workspace_layout_is_valid_and_protects_its_main_view() {
        for ws in Workspace::ALL {
            let l = default_layout(ws);
            assert!(l.validate().is_ok(), "{ws:?}");
            assert!(l.contains(&main_view(ws)));
            assert!(!permissions(ws, main_view(ws)).closable, "{ws:?}: the main view stays");
            assert!(permissions(ws, Pane::Inspector).closable);
        }
    }

    #[test]
    fn a_closed_panel_comes_back_and_the_main_view_stays() {
        let mut d = Docks::default();
        let ws = Workspace::Live;
        assert!(d.shows(ws, Pane::Inspector));
        d.set_visible(ws, Pane::Inspector, false).unwrap();
        assert!(!d.shows(ws, Pane::Inspector));
        d.set_visible(ws, Pane::Inspector, true).unwrap();
        assert!(d.shows(ws, Pane::Inspector));
        // a panel the workspace never showed opens too, and the layout stays valid
        assert!(!d.shows(ws, Pane::Footage));
        d.set_visible(ws, Pane::Footage, true).unwrap();
        assert!(d.shows(ws, Pane::Footage));
        assert!(d.get(ws).layout().validate().is_ok());
        // closing the main view is refused or ignored: it is still there
        let _ = d.set_visible(ws, main_view(ws), false);
        assert!(d.shows(ws, main_view(ws)));
        assert!(d.shows(Workspace::Track, Pane::Footage) && !d.shows(Workspace::Spectral, Pane::Footage), "other workspaces are untouched");
    }

    #[test]
    fn workspaces_keep_their_own_arrangements() {
        let mut d = Docks::default();
        d.reset(Workspace::Track);
        assert!(d.get(Workspace::Track).layout().contains(&Pane::Footage));
        assert!(!d.get(Workspace::Live).layout().contains(&Pane::Footage));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("weavecraft-docks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn arrangements_come_back_on_the_next_launch() {
        let dir = scratch("roundtrip");
        let mut d = Docks::load(Some(&dir));
        assert!(!d.unsaved(), "loading writes nothing");
        d.set_visible(Workspace::Live, Pane::Inspector, false).unwrap();
        d.set_visible(Workspace::Live, Pane::Footage, true).unwrap();
        assert!(d.unsaved());
        d.flush(true);
        assert!(!d.unsaved() && dir.join(LAYOUT_FILE).is_file());
        let again = Docks::load(Some(&dir));
        assert!(!again.shows(Workspace::Live, Pane::Inspector) && again.shows(Workspace::Live, Pane::Footage));
        assert!(again.shows(Workspace::Spectral, main_view(Workspace::Spectral)), "untouched workspaces load too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_arrangements_file_opens_the_first_arrangements() {
        let dir = scratch("broken");
        std::fs::create_dir_all(&dir).unwrap();
        for junk in [&b"{ not json"[..], br#"{"version":99,"workspaces":{}}"#, br#"{"version":1,"workspaces":{"live":{"layout":7}}}"#] {
            std::fs::write(dir.join(LAYOUT_FILE), junk).unwrap();
            let d = Docks::load(Some(&dir));
            for ws in Workspace::ALL {
                assert!(d.shows(ws, main_view(ws)) && d.get(ws).layout().validate().is_ok());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_settings_folder_nothing_is_written() {
        let mut d = Docks::load(None);
        d.set_visible(Workspace::Live, Pane::Inspector, false).unwrap();
        d.flush(true);
        assert!(!d.shows(Workspace::Live, Pane::Inspector));
    }
}
