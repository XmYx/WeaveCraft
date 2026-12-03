//! The docking shell, on the suite's dock (`craft_behavior::dock` shown by
//! `craft_ui::patterns::dock::DockArea`). Each workspace keeps its own arrangement: its main view
//! in the middle (protected: it stays docked and open), the browser on the left, its own panel
//! and the inspector on the right, and the timeline under the main view. Panels can be moved,
//! tabbed, floated and closed; switching workspaces keeps each one's arrangement.
//!
//! In phase 1 every panel body is an empty state that says what arrives there and in which
//! roadmap phase (docs/ROADMAP.md).

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_behavior::dock::{Layout, Node, Permissions, SplitSize};
use craft_behavior::flow::Axis;
use craft_ui::contract::{Bind, BodyCx, PlainData, SizeLimits, Tracked};
use craft_ui::docking::{DockConfig, DockPanels, PanelSpec, PanelSpecs};
use craft_ui::patterns::dock::DockArea;
use egui::Ui;
use weavecraft_core::{Clock, Workspace};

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
    Layers,
    Footage,
    Tracks,
    Models,
    Variations,
    SplatView,
    Selection,
}

impl Pane {
    pub const ALL: [Pane; 15] = [
        Pane::Graph,
        Pane::Inspector,
        Pane::Browser,
        Pane::History,
        Pane::Timeline,
        Pane::Output,
        Pane::Perform,
        Pane::Spectrogram,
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
            Pane::Graph => tl!("Nodes, ports and wires, coloured by clock. Node families arrive with the engine core (phase 2)."),
            Pane::Inspector => tl!("The selected node's parameters (phase 2)."),
            Pane::Browser => tl!("Media, models and node presets (phase 3)."),
            Pane::History => tl!("Every step of the shared undo history."),
            Pane::Timeline => tl!("One transport for samples, frames and MIDI, on exact ticks (phase 2)."),
            Pane::Output => tl!("Live output viewers and mapped outputs (phase 3)."),
            Pane::Perform => tl!("Clip grid and control panels over the running graph (phase 3)."),
            Pane::Spectrogram => tl!("Spectral layers and note objects (phase 4)."),
            Pane::Layers => tl!("Separated stems and spectral layers (phase 4)."),
            Pane::Footage => tl!("The shot with tracks, mattes and the 3D overlay (phase 5)."),
            Pane::Tracks => tl!("Planar and point tracks, shapes and solves (phase 5)."),
            Pane::Models => tl!("Impact, footstep and material models (phase 7)."),
            Pane::Variations => tl!("Generated variations for game use (phase 7)."),
            Pane::SplatView => tl!("Gaussian splats: train, select, edit and render (phase 6)."),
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
    let right = Node::split(Axis::Y, SplitSize::Ratio(0.5), tabs(&[side_view(ws)]), tabs(&[Pane::Inspector, Pane::History]));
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
            Pane::Graph => graph_body(self.app, ui),
            other => {
                egui::Frame::new().inner_margin(PANEL_MARGIN).show(ui, |ui| match other {
                    Pane::History => history_body(self.app, ui),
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

/// The node editor: an empty canvas with its dot grid, the graph's counts, and the clock legend
/// (the colours ports and wires will carry).
fn graph_body(app: &WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let rect = ui.available_rect_before_wrap();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, pal.canvas);
    let dot = pal.weak.gamma_multiply(0.35);
    let step = 24.0;
    let mut y = rect.top() + step;
    let mut dots = 0usize;
    while y < rect.bottom() && dots < 20_000 {
        let mut x = rect.left() + step;
        while x < rect.right() && dots < 20_000 {
            painter.circle_filled(egui::pos2(x, y), 1.0, dot);
            x += step;
            dots += 1;
        }
        y += step;
    }
    let g = &app.session.document().graph;
    let inner = rect.shrink2(egui::vec2(f32::from(PANEL_MARGIN.left), f32::from(PANEL_MARGIN.top)));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        let counts = tlf!("{nodes} nodes · {wires} wires", nodes = g.node_count(), wires = g.edges().len());
        ui.label(egui::RichText::new(if g.is_empty() { tl!("Empty graph").to_string() } else { counts }).color(pal.weak));
        ui.label(egui::RichText::new(Pane::Graph.hint()).color(pal.weak));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for c in Clock::ALL {
                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, pal.clock(c));
                ui.label(egui::RichText::new(c.label()).color(pal.weak));
                ui.add_space(6.0);
            }
        });
    });
    ui.allocate_rect(rect, egui::Sense::hover());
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
