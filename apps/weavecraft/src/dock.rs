//! The docking shell, on the suite's dock (`craft_behavior::dock` shown by
//! `craft_ui::patterns::dock::DockArea`). Each workspace keeps its own arrangement: its main view
//! in the middle (protected: it stays docked and open), the browser on the left, its own panel
//! and the inspector on the right, and the timeline under the main view. Panels can be moved,
//! tabbed, floated and closed; switching workspaces keeps each one's arrangement.
//!
//! The graph, browser (node library), inspector, output, timeline (transport) and history run on
//! the engine now; the Spectrogram records an audio node's output and draws it scrolling, with
//! its display controls, and the Loudness panel reads it to the broadcast and streaming
//! standards; the Footage and Splat View main views show the live output until their own editors
//! land, and Sound Models lists the Foley nodes. The rest are empty
//! states that say what arrives there and in which roadmap phase (docs/ROADMAP.md).

use std::collections::BTreeMap;
use std::sync::Arc;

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
    Layers,
    Footage,
    Tracks,
    Models,
    Variations,
    SplatView,
    Selection,
}

impl Pane {
    pub const ALL: [Pane; 17] = [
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
        Pane::Layers,
        Pane::Footage,
        Pane::Tracks,
        Pane::Models,
        Pane::Variations,
        Pane::SplatView,
        Pane::Selection,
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
            Pane::Layers => tl!("Layers"),
            Pane::Footage => tl!("Footage"),
            Pane::Tracks => tl!("Tracks"),
            Pane::Models => tl!("Sound Models"),
            Pane::Variations => tl!("Variations"),
            Pane::SplatView => tl!("Splat View"),
            Pane::Selection => tl!("Selection"),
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
            Pane::Timeline => tl!("One transport for samples, frames and MIDI; the timeline of clips follows (phase 3)."),
            Pane::Output => tl!("The live output; mapped outputs follow (phase 3)."),
            Pane::Perform => tl!("Clip grid and control panels over the running graph (phase 3)."),
            Pane::Spectrogram => tl!("An audio node's output as a scrolling spectrogram; spectral layers and note objects follow (phase 4)."),
            Pane::Loudness => tl!("Loudness to the broadcast and streaming standards."),
            Pane::Modules => tl!("Edit modules for the selection, with preview, bypass, delta and presets."),
            Pane::Layers => tl!("Separated stems and spectral layers (phase 4)."),
            Pane::Footage => tl!("The shot with tracks, mattes and the 3D overlay arrives in phase 5; meanwhile this shows the live output."),
            Pane::Tracks => tl!("Planar and point tracks, shapes and solves (phase 5)."),
            Pane::Models => tl!("The sound models; material and object editors arrive in phase 7."),
            Pane::Variations => tl!("Generated variations for game use (phase 7)."),
            Pane::SplatView => tl!("Splat training and selection arrive in phase 6; meanwhile this shows the live output."),
            Pane::Selection => tl!("Splat selection tools and adjustments (phase 6)."),
        }
        .to_string()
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
    let bottom = if ws == Workspace::Live { tabs(&[Pane::Timeline, Pane::Perform]) } else { tabs(&[Pane::Graph, Pane::Timeline]) };
    let centre = Node::split(Axis::Y, SplitSize::FixedSecond(220.0), tabs(&[main]), bottom);
    let lower: &[Pane] = if ws == Workspace::Spectral { &[Pane::Loudness, Pane::Inspector, Pane::History] } else { &[Pane::Inspector, Pane::History] };
    let upper: &[Pane] = if ws == Workspace::Spectral { &[Pane::Modules, Pane::Layers] } else { &[side_view(ws)] };
    let right = Node::split(Axis::Y, SplitSize::Ratio(0.5), tabs(upper), tabs(lower));
    let middle = Node::split(Axis::X, SplitSize::FixedSecond(300.0), centre, right);
    Layout::new(Some(Node::split(Axis::X, SplitSize::FixedFirst(220.0), tabs(&[Pane::Browser]), middle)), Vec::new())
}

/// Every workspace's arrangement.
pub struct Docks {
    by: BTreeMap<Workspace, Arc<Arrangement>>,
}

impl Default for Docks {
    fn default() -> Self {
        Docks { by: Workspace::ALL.into_iter().map(|w| (w, Arc::new(Arrangement::new(default_layout(w))))).collect() }
    }
}

impl Docks {
    /// The arrangement shown for `ws` (the shared `Arc`, so an idle pass reads no spec).
    pub fn get(&self, ws: Workspace) -> Arc<Arrangement> {
        self.by.get(&ws).cloned().unwrap_or_else(|| Arc::new(Arrangement::new(default_layout(ws))))
    }

    fn put(&mut self, ws: Workspace, a: Arc<Arrangement>) {
        self.by.insert(ws, a);
    }

    /// Puts one workspace back to its first arrangement.
    pub fn reset(&mut self, ws: Workspace) {
        self.put(ws, Arc::new(Arrangement::new(default_layout(ws))));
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
        match pane {
            Pane::Graph => crate::graph_view::show(self.app, ui),
            other => {
                egui::Frame::new().inner_margin(PANEL_MARGIN).show(ui, |ui| match other {
                    Pane::History => history_body(self.app, ui),
                    Pane::Browser => crate::panels::library(self.app, ui, None),
                    Pane::Models => crate::panels::models(self.app, ui),
                    Pane::Inspector => crate::panels::inspector(self.app, ui),
                    Pane::Output => crate::panels::output(self.app, ui),
                    Pane::Timeline => crate::panels::transport(self.app, ui),
                    Pane::Spectrogram => crate::spectral_ui::main_view(self.app, ui),
                    Pane::Loudness => crate::spectral_ui::loudness_panel(self.app, ui),
                    Pane::Modules => crate::spectral_ui::modules_panel(self.app, ui),
                    Pane::Footage | Pane::SplatView => {
                        crate::panels::transport(self.app, ui);
                        ui.label(egui::RichText::new(other.hint()).color(self.app.theme.palette(self.app.light).weak));
                        crate::panels::preview(self.app, ui);
                    }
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
}

/// Inner margin of every panel body, so text never touches the panel edge.
const PANEL_MARGIN: egui::Margin = egui::Margin { left: 10, right: 10, top: 8, bottom: 8 };

fn empty_state(app: &WeaveApp, ui: &mut Ui, pane: Pane) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(pane.hint()).color(pal.weak));
}

fn history_body(app: &WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let steps = app.session.history();
    if steps.is_empty() {
        empty_state(app, ui, Pane::History);
        return;
    }
    ui.vertical(|ui| {
        for (i, s) in steps.iter().enumerate().rev().take(200) {
            ui.label(egui::RichText::new(format!("{}  {}", i + 1, tl!(s))).color(pal.text));
        }
    });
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
    fn workspaces_keep_their_own_arrangements() {
        let mut d = Docks::default();
        d.reset(Workspace::Track);
        assert!(d.get(Workspace::Track).layout().contains(&Pane::Footage));
        assert!(!d.get(Workspace::Live).layout().contains(&Pane::Footage));
    }
}
