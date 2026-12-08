//! Subgraphs in the node editor. Collapse to Subgraph (Ctrl+E) moves the selected nodes into
//! one subgraph node; a double click on it, Tab with the pointer over the editor or Ctrl+Down
//! opens it, and the editor then shows its inside, with a bar of the way down from the main
//! graph whose steps go back out (so do Ctrl+Up and Escape with nothing selected). Expand
//! Subgraph (Ctrl+Shift+E) puts its nodes back. The inspector names a subgraph and adds,
//! renames and removes its exposed ports, for the subgraph node and for its inputs and outputs
//! nodes inside. Every change is one engine command, so one undo step; which graph is shown is
//! view state.

use egui::{RichText, Ui};
use weavecraft_core::DataKind;
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::{Graph, INPUTS, NodeId, NodeSpec, OUTPUTS, SUBGRAPH};

use crate::actions::Action;
use crate::app::WeaveApp;

/// Whether a subgraph action can run now.
pub fn enabled(app: &WeaveApp, a: Action) -> bool {
    match a {
        Action::CollapseSubgraph => !app.collapsible().is_empty(),
        Action::ExpandSubgraph | Action::EnterSubgraph => app.selected_subgraph().is_some(),
        Action::LeaveSubgraph => app.graph.scope.is_some(),
        _ => false,
    }
}

/// Is `kind` one of the node types subgraphs are made of?
pub fn is_subgraph_kind(kind: &str) -> bool {
    kind == SUBGRAPH || kind == INPUTS || kind == OUTPUTS
}

/// A port kind's name.
pub fn kind_label(k: DataKind) -> &'static str {
    match k {
        DataKind::Audio => "Audio",
        DataKind::Control => "Control",
        DataKind::Midi => "MIDI",
        DataKind::Texture => "Texture",
        DataKind::Geometry => "Geometry",
        DataKind::Splat => "Splat",
        DataKind::Events => "Events",
        DataKind::Track => "Track",
        DataKind::Spectrum => "Spectrum",
        DataKind::Data => "Data",
        DataKind::Any => "Any",
    }
}

impl WeaveApp {
    /// The graph the editor shows: the main graph, or the inside of the open subgraph.
    pub fn shown_graph(&self) -> &Graph {
        let g = &self.session.document().graph;
        g.scope(self.graph.scope).unwrap_or(g)
    }

    /// Whether node `id` is in the graph the editor shows.
    pub fn in_view(&self, id: NodeId) -> bool {
        self.session.document().graph.parent_of(id) == Some(self.graph.scope)
    }

    /// Whether `id` is a subgraph's inputs or outputs node (they come and go with it).
    pub fn is_port_node(&self, id: NodeId) -> bool {
        self.session.document().graph.node(id).is_some_and(|n| n.kind == INPUTS || n.kind == OUTPUTS)
    }

    /// The node the inspector shows, when it is a subgraph in view.
    pub fn selected_subgraph(&self) -> Option<NodeId> {
        let id = self.selected.filter(|id| self.in_view(*id))?;
        self.session.document().graph.node(id).filter(|n| n.subgraph.is_some()).map(|n| n.id)
    }

    /// The selected nodes a collapse takes: all but the inputs and outputs nodes.
    fn collapsible(&self) -> Vec<NodeId> {
        self.selection().into_iter().filter(|id| !self.is_port_node(*id)).collect()
    }

    /// The command that adds `node` to the graph the editor shows.
    pub fn add_here(&self, node: NodeSpec) -> Command {
        match self.graph.scope {
            None => Command::AddNode { node },
            Some(parent) => Command::AddNodeIn { parent, node },
        }
    }

    /// What a step of the way down is called: the main graph or a subgraph's name.
    pub fn scope_name(&self, scope: Option<NodeId>) -> String {
        match scope.and_then(|id| self.session.document().graph.node(id)) {
            Some(n) => n.name.clone(),
            None => tl!("Main graph").to_string(),
        }
    }

    /// Moves the selected nodes into a new subgraph node, as one step, and selects it.
    pub fn collapse_selected(&mut self) {
        let nodes = self.collapsible();
        let count = nodes.len();
        if let Some(Applied::Node(id)) = self.apply(Command::CollapseToSubgraph { nodes, name: String::new() }) {
            self.graph.group = None;
            self.select_only(id);
            self.status = tlf!("Collapsed {count} nodes into a subgraph", count = count);
        }
    }

    /// Puts the selected subgraph's nodes back in its place, as one step, and selects them.
    pub fn expand_selected(&mut self) {
        let Some(id) = self.selected_subgraph() else { return };
        let g = &self.session.document().graph;
        let inside: Vec<NodeId> =
            g.scope(Some(id)).map(|s| s.nodes().filter(|n| n.kind != INPUTS && n.kind != OUTPUTS).map(|n| n.id).collect()).unwrap_or_default();
        let count = inside.len();
        if self.apply(Command::ExpandSubgraph { id }).is_some() {
            if inside.is_empty() {
                self.clear_selection();
            } else {
                self.set_selection(inside);
            }
            self.status = tlf!("Expanded the subgraph: {count} nodes", count = count);
        }
    }

    /// Shows the inside of the selected subgraph.
    pub fn enter_subgraph(&mut self) {
        if let Some(id) = self.selected_subgraph() {
            self.open_scope(Some(id));
        }
    }

    /// Goes back out to the graph that holds the open subgraph, and selects the subgraph there.
    pub fn leave_subgraph(&mut self) {
        let Some(at) = self.graph.scope else { return };
        let up = self.session.document().graph.parent_of(at).flatten();
        self.open_scope(up);
        self.select_only(at);
    }

    /// Shows graph `scope` (the main graph for `None`) and says so in the status bar. Each graph
    /// keeps the view it was last seen with; one seen for the first time is fitted.
    pub fn open_scope(&mut self, scope: Option<NodeId>) {
        if scope == self.graph.scope || self.session.document().graph.path(scope).is_none() {
            return;
        }
        self.graph.set_scope(scope);
        self.clear_selection();
        self.status = match scope {
            Some(_) => tlf!("Inside {name}", name = self.scope_name(scope)),
            None => tl!("Back in the main graph").to_string(),
        };
    }
}

/// The bar above the editor while a subgraph is open: Leave Subgraph, then the way down from the
/// main graph, each step a button that goes back out to it. A subgraph that is gone (an undo
/// took it away) shows the main graph again.
pub fn breadcrumbs(app: &mut WeaveApp, ui: &mut Ui) {
    let path = app.session.document().graph.path(app.graph.scope);
    let Some(path) = path else {
        app.graph.set_scope(None);
        return;
    };
    if path.is_empty() {
        return;
    }
    let pal = app.theme.palette(app.light);
    let steps: Vec<Option<NodeId>> = std::iter::once(None).chain(path.into_iter().map(Some)).collect();
    let mut go: Option<Option<NodeId>> = None;
    ui.horizontal(|ui| {
        crate::toolbar::action_button(app, ui, "subgraph-leave", Action::LeaveSubgraph);
        ui.label(RichText::new(tl!("Inside:")).color(pal.weak));
        let last = steps.len().saturating_sub(1);
        for (k, step) in steps.iter().enumerate() {
            if k > 0 {
                ui.label(RichText::new("›").color(pal.weak));
            }
            let name = app.scope_name(*step);
            ui.push_id(k, |ui| {
                if k == last {
                    // where the editor is: shown as chosen, and nothing to go to
                    let _ = ui.selectable_label(true, name);
                } else if ui.button(name).on_hover_text(tl!("Go back out to this graph")).clicked() {
                    go = Some(*step);
                }
            });
        }
    });
    if let Some(step) = go {
        app.open_scope(step);
        if let Some(Some(at)) = steps.iter().skip_while(|s| **s != step).nth(1) {
            app.select_only(*at);
        }
    }
}

/// The inspector's part for a subgraph node, or for the inputs or outputs node inside one: the
/// subgraph's name, Open and Expand, and its exposed ports, each renamed, removed or added as
/// one step.
pub fn inspector(app: &mut WeaveApp, ui: &mut Ui, id: NodeId) {
    let g = &app.session.document().graph;
    let Some(node) = g.node(id) else { return };
    let owner = if node.subgraph.is_some() {
        id
    } else if node.kind == INPUTS || node.kind == OUTPUTS {
        match g.parent_of(id) {
            Some(Some(p)) => p,
            _ => return,
        }
    } else {
        return;
    };
    let Some(sub) = g.node(owner).cloned() else { return };
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    ui.add_space(6.0);
    ui.label(RichText::new(tl!("Subgraph")).strong().color(pal.text));
    if owner == id {
        ui.horizontal(|ui| {
            let label = ui.label(tl!("Name"));
            if let Some(name) = text_field(ui, ("weavecraft-subgraph-name", owner.0), &sub.name, label.id) {
                cmds.push(Command::RenameNode { id: owner, name });
            }
        });
        ui.horizontal(|ui| {
            crate::toolbar::action_button(app, ui, "subgraph-open", Action::EnterSubgraph);
            crate::toolbar::action_button(app, ui, "subgraph-expand", Action::ExpandSubgraph);
        });
    } else {
        ui.label(RichText::new(tlf!("Ports of {name}", name = sub.name)).color(pal.weak));
    }
    for (output, ports) in [(false, &sub.inputs), (true, &sub.outputs)] {
        ui.add_space(4.0);
        let title = if output { tl!("Exposed outputs") } else { tl!("Exposed inputs") };
        ui.label(RichText::new(title).strong().color(pal.text));
        if ports.is_empty() {
            ui.label(RichText::new(tl!("None yet")).color(pal.weak));
        }
        for (k, port) in ports.iter().enumerate() {
            let Ok(index) = u16::try_from(k) else { break };
            ui.push_id(("weavecraft-subgraph-port", output, k), |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(RichText::new(tl!(kind_label(port.kind))).color(pal.weak));
                    if let Some(name) = text_field(ui, ("weavecraft-subgraph-port", owner.0, output, k), &port.name, label.id) {
                        cmds.push(Command::RenameSubgraphPort { id: owner, output, index, name });
                    }
                    let what = if output { tlf!("Remove output {port}", port = port.name) } else { tlf!("Remove input {port}", port = port.name) };
                    if crate::toolbar::icon_button(ui, "remove", "trash", &what, tl!("Removes the port and the wires on it, inside and outside")) {
                        cmds.push(Command::RemoveSubgraphPort { id: owner, output, index });
                    }
                });
            });
        }
        let add = if output { tl!("Add Output") } else { tl!("Add Input") };
        ui.menu_button(add, |ui| {
            for kind in DataKind::ALL {
                if ui.button(tl!(kind_label(kind))).clicked() {
                    cmds.push(Command::AddSubgraphPort { id: owner, output, name: String::new(), kind });
                    ui.close();
                }
            }
        });
    }
    for c in cmds {
        app.apply(c);
    }
}

/// A one-line text field whose text lives in egui's memory while it is typed in; the new text,
/// when focus leaves it changed and not blank.
pub(crate) fn text_field(ui: &mut Ui, key: impl egui::AsIdSalt, current: &str, label: egui::Id) -> Option<String> {
    let mem = ui.scope_id().with(key);
    let mut buf = ui.data_mut(|d| d.get_temp::<String>(mem)).unwrap_or_else(|| current.to_string());
    let resp = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(140.0)).labelled_by(label);
    if resp.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(mem));
        let name = buf.trim().to_string();
        return (!name.is_empty() && name != current).then_some(name);
    }
    if resp.has_focus() || resp.changed() {
        ui.data_mut(|d| d.insert_temp(mem, buf));
    }
    None
}

/// A node's context menu entries for subgraphs: Collapse to Subgraph, and Open and Expand on a
/// subgraph. Picks are run by the caller.
pub fn menu_entries(app: &WeaveApp, ui: &mut Ui, picked: &mut Vec<Action>) {
    for a in [Action::CollapseSubgraph, Action::EnterSubgraph, Action::ExpandSubgraph] {
        if (a == Action::CollapseSubgraph || a.enabled(app)) && crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
}
