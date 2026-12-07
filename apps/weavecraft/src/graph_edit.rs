//! The node editor's selection and what acts on it: select all or none, cut, copy, paste and
//! duplicate, the align, distribute and size tools, and groups. Each change to the document is
//! one engine command, so one undo step; selecting is view state and not a step.
//!
//! The selection is `WeaveApp::selected` (the node the inspector shows, the last one picked)
//! plus `GraphView::selection` (every picked node). Code that sets only `selected` gets a
//! selection of that one node, so the panels that pick a node need not know about the set.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::{Edge, Group, GroupId, Node, NodeFrame, NodeId};

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::graph_view::{self, SNAP};

/// What Copy keeps: nodes and the wires between them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// The key a copy carries on the system clipboard, so a paste knows the text is nodes.
const CLIP_KEY: &str = "weavecraft_nodes";
/// The longest clipboard text a paste reads.
const MAX_CLIP_TEXT: usize = 8 << 20;
/// How far a duplicate lands from its original, in editor units.
const OFFSET: f32 = 24.0;
/// Room around the nodes of a new group, and above them for its title.
const GROUP_PAD: f32 = 24.0;
pub const GROUP_TITLE: f32 = 28.0;

/// The align and size tools, in menu order.
pub const ARRANGE: [Action; 15] = [
    Action::AlignLeft,
    Action::AlignRight,
    Action::AlignTop,
    Action::AlignBottom,
    Action::AlignCentresH,
    Action::AlignCentresV,
    Action::DistributeH,
    Action::DistributeV,
    Action::MatchWidthLargest,
    Action::MatchWidthSmallest,
    Action::MatchHeightLargest,
    Action::MatchHeightSmallest,
    Action::FitContent,
    Action::Wider,
    Action::Taller,
];

/// One selected node's box for the arrange tools, in editor units: where it is, how big it is
/// drawn, the smallest its ports allow and the content size Fit to Content gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub id: NodeId,
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub min: [f32; 2],
    pub content: [f32; 2],
}

impl Frame {
    fn of(n: &Node) -> Frame {
        let s = graph_view::node_dims(n);
        let m = graph_view::min_dims(n);
        let c = graph_view::content_dims(n);
        Frame { id: n.id, pos: n.pos, size: [s.x, s.y], min: [m.x, m.y], content: [c.x, c.y] }
    }

    fn right(&self) -> f32 {
        self.pos[0] + self.size[0]
    }

    fn bottom(&self) -> f32 {
        self.pos[1] + self.size[1]
    }
}

/// The frames after an arrange action. Positions change for the align and distribute tools,
/// sizes for the size tools, each size held to its node's minimum.
pub fn arranged(a: Action, frames: &[Frame]) -> Vec<Frame> {
    let mut out = frames.to_vec();
    if out.is_empty() {
        return out;
    }
    let left = frames.iter().map(|f| f.pos[0]).fold(f32::MAX, f32::min);
    let top = frames.iter().map(|f| f.pos[1]).fold(f32::MAX, f32::min);
    let right = frames.iter().map(Frame::right).fold(f32::MIN, f32::max);
    let bottom = frames.iter().map(Frame::bottom).fold(f32::MIN, f32::max);
    let widest = frames.iter().map(|f| f.size[0]).fold(f32::MIN, f32::max);
    let narrowest = frames.iter().map(|f| f.size[0]).fold(f32::MAX, f32::min);
    let tallest = frames.iter().map(|f| f.size[1]).fold(f32::MIN, f32::max);
    let shortest = frames.iter().map(|f| f.size[1]).fold(f32::MAX, f32::min);
    for f in &mut out {
        match a {
            Action::AlignLeft => f.pos[0] = left,
            Action::AlignRight => f.pos[0] = right - f.size[0],
            Action::AlignTop => f.pos[1] = top,
            Action::AlignBottom => f.pos[1] = bottom - f.size[1],
            Action::AlignCentresH => f.pos[0] = (left + right) * 0.5 - f.size[0] * 0.5,
            Action::AlignCentresV => f.pos[1] = (top + bottom) * 0.5 - f.size[1] * 0.5,
            Action::MatchWidthLargest => f.size[0] = widest,
            Action::MatchWidthSmallest => f.size[0] = narrowest,
            Action::MatchHeightLargest => f.size[1] = tallest,
            Action::MatchHeightSmallest => f.size[1] = shortest,
            Action::FitContent => f.size = f.content,
            Action::Wider => f.size[0] += SNAP,
            Action::Narrower => f.size[0] -= SNAP,
            Action::Taller => f.size[1] += SNAP,
            Action::Shorter => f.size[1] -= SNAP,
            _ => {}
        }
        f.size = [f.size[0].max(f.min[0]), f.size[1].max(f.min[1])];
    }
    // Distribute: the outermost two stay, the gaps between neighbours become equal.
    let axis = match a {
        Action::DistributeH => Some(0),
        Action::DistributeV => Some(1),
        _ => None,
    };
    if let Some(k) = axis
        && out.len() > 2
    {
        out.sort_by(|a, b| (a.pos[k] + a.size[k] * 0.5).total_cmp(&(b.pos[k] + b.size[k] * 0.5)));
        let (first, last) = (out[0], out[out.len() - 1]);
        let span = last.pos[k] + last.size[k] - first.pos[k];
        let total: f32 = out.iter().map(|f| f.size[k]).sum();
        let gap = (span - total) / (out.len() - 1) as f32;
        let mut at = first.pos[k];
        for f in &mut out {
            f.pos[k] = at;
            at += f.size[k] + gap;
        }
        out.sort_by_key(|f| frames.iter().position(|g| g.id == f.id));
    }
    out
}

/// What [`enabled`] needs: how many nodes are selected.
fn needs(a: Action) -> usize {
    match a {
        Action::DistributeH | Action::DistributeV => 3,
        Action::AlignLeft
        | Action::AlignRight
        | Action::AlignTop
        | Action::AlignBottom
        | Action::AlignCentresH
        | Action::AlignCentresV
        | Action::MatchWidthLargest
        | Action::MatchWidthSmallest
        | Action::MatchHeightLargest
        | Action::MatchHeightSmallest => 2,
        _ => 1,
    }
}

/// Whether a selection action can run now.
pub fn enabled(app: &WeaveApp, a: Action) -> bool {
    match a {
        Action::SelectAll => !app.shown_graph().is_empty(),
        Action::SelectNone => app.selected.is_some() || app.graph.pending.is_some() || app.graph.group.is_some(),
        Action::Paste => app.graph.clipboard.as_ref().is_some_and(|c| !c.nodes.is_empty()),
        Action::Ungroup => app.graph.group.is_some_and(|id| app.session.document().extras.groups.iter().any(|g| g.id == id)),
        // groups belong to the main graph
        Action::GroupSelection => app.graph.scope.is_none() && !app.selection().is_empty(),
        a => app.selection().len() >= needs(a),
    }
}

impl WeaveApp {
    /// Every selected node that is in the graph the editor shows.
    pub fn selection(&self) -> Vec<NodeId> {
        match self.selected {
            None => Vec::new(),
            Some(p) if self.graph.selection.contains(&p) => self.graph.selection.iter().copied().filter(|id| self.in_view(*id)).collect(),
            Some(p) if self.in_view(p) => vec![p],
            Some(_) => Vec::new(),
        }
    }

    pub fn is_selected(&self, id: NodeId) -> bool {
        match self.selected {
            None => false,
            Some(p) if self.graph.selection.contains(&p) => self.graph.selection.contains(&id),
            Some(p) => p == id,
        }
    }

    /// Selects one node and nothing else.
    pub fn select_only(&mut self, id: NodeId) {
        self.selected = Some(id);
        self.graph.selection = BTreeSet::from([id]);
    }

    /// Selects exactly `ids`; the inspector keeps its node when it is among them.
    pub fn set_selection(&mut self, ids: impl IntoIterator<Item = NodeId>) {
        let set: BTreeSet<NodeId> = ids.into_iter().collect();
        self.selected = match self.selected {
            Some(p) if set.contains(&p) => Some(p),
            _ => set.iter().next_back().copied(),
        };
        self.graph.selection = set;
    }

    /// Adds a node to the selection and shows it in the inspector.
    pub fn add_selected(&mut self, id: NodeId) {
        let mut set: BTreeSet<NodeId> = self.selection().into_iter().collect();
        set.insert(id);
        self.selected = Some(id);
        self.set_selection(set);
    }

    /// Takes a node out of the selection, or adds it.
    pub fn toggle_selected(&mut self, id: NodeId) {
        let mut set: BTreeSet<NodeId> = self.selection().into_iter().collect();
        if !set.remove(&id) {
            set.insert(id);
            self.selected = Some(id);
        }
        self.set_selection(set);
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.graph.selection.clear();
    }

    /// Deletes the selected nodes and their wires, as one step. A subgraph's inputs and outputs
    /// nodes stay: they go with the subgraph.
    pub fn delete_selected(&mut self) {
        let picked = self.selection();
        let ids: Vec<NodeId> = picked.iter().copied().filter(|id| !self.is_port_node(*id)).collect();
        let cmd = match ids.as_slice() {
            [] => {
                if !picked.is_empty() {
                    self.status = tl!("A subgraph's inputs and outputs nodes stay; remove its ports in the inspector instead").to_string();
                }
                return;
            }
            [id] => Command::RemoveNode { id: *id },
            _ => Command::RemoveNodes { ids: ids.clone() },
        };
        if self.apply(cmd).is_some() {
            self.clear_selection();
            if ids.len() > 1 {
                self.status = tlf!("Deleted {count} nodes", count = ids.len());
            }
        }
    }

    /// Copies of the selected nodes beside them, with their parameters, texts, sizes and the
    /// wires between them, as one step; the copies are selected.
    pub fn duplicate_selected(&mut self) {
        let clip = self.clip_of(&self.selection());
        let name = clip.nodes.first().map(|n| n.name.clone()).unwrap_or_default();
        let count = clip.nodes.len();
        if self.paste_clip(clip, [OFFSET, OFFSET]) {
            self.status = if count == 1 { tlf!("Duplicated {name}", name = name) } else { tlf!("Duplicated {count} nodes", count = count) };
        }
    }

    /// The nodes `ids` (but a subgraph's inputs and outputs nodes, which go with the subgraph)
    /// and the wires between them. A subgraph comes with everything inside it.
    fn clip_of(&self, ids: &[NodeId]) -> Clip {
        let ids: Vec<NodeId> = ids.iter().copied().filter(|id| !self.is_port_node(*id)).collect();
        let g = &self.session.document().graph;
        let nodes: Vec<Node> = ids.iter().filter_map(|id| g.node(*id).cloned()).collect();
        let edges = self.shown_graph().edges().iter().filter(|e| ids.contains(&e.from.node) && ids.contains(&e.to.node)).copied().collect();
        Clip { nodes, edges }
    }

    /// Adds `clip` moved by `offset` as one step and selects the copies.
    fn paste_clip(&mut self, clip: Clip, offset: [f32; 2]) -> bool {
        if clip.nodes.is_empty() {
            return false;
        }
        match self.apply(Command::PasteNodes { nodes: clip.nodes, parent: self.graph.scope, edges: clip.edges, offset, ids: Vec::new() }) {
            Some(Applied::Nodes { first, count }) => {
                self.graph.group = None;
                self.set_selection((0..count as u64).map(|k| NodeId(first.0 + k)));
                true
            }
            _ => false,
        }
    }

    /// Copies the selection to the editor's clipboard and, as text, to the system's.
    fn copy_selected(&mut self, ctx: &egui::Context) {
        let clip = self.clip_of(&self.selection());
        if let Ok(value) = serde_json::to_value(&clip) {
            let mut text = serde_json::Map::new();
            text.insert(CLIP_KEY.to_string(), value);
            ctx.copy_text(serde_json::Value::Object(text).to_string());
        }
        self.status = tlf!("Copied {count} nodes", count = clip.nodes.len());
        self.graph.clipboard = Some(clip);
    }

    /// Pastes the clipboard so its top left lands where the context menu was opened or the
    /// pointer is (or in the middle of the view), on the grid when snapping.
    pub fn paste(&mut self) {
        let Some(clip) = self.graph.clipboard.clone() else { return };
        let lo = clip.nodes.iter().fold([f32::MAX; 2], |m, n| [m[0].min(n.pos[0]), m[1].min(n.pos[1])]);
        let at = self.graph.menu_at.take().or(self.graph.pointer_at).unwrap_or_else(|| self.graph.centre());
        let at = self.graph.snapped(at);
        let offset = if lo[0] < f32::MAX && lo[1] < f32::MAX { [at[0] - lo[0], at[1] - lo[1]] } else { [OFFSET, OFFSET] };
        let count = clip.nodes.len();
        if self.paste_clip(clip, offset) {
            self.status = tlf!("Pasted {count} nodes", count = count);
        }
    }

    /// Reads nodes copied as text (from this or another WeaveCraft window) into the clipboard.
    /// Text that is not nodes is left alone and reports false.
    pub fn take_clip_text(&mut self, text: &str) -> bool {
        if text.len() > MAX_CLIP_TEXT {
            return false;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return false };
        let Some(clip) = v.get(CLIP_KEY).and_then(|c| serde_json::from_value::<Clip>(c.clone()).ok()) else { return false };
        self.graph.clipboard = Some(clip);
        true
    }

    /// Runs one of the selection actions ([`Action::edits_selection`]).
    pub fn graph_edit(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::SelectAll => {
                let all: Vec<NodeId> = self.shown_graph().nodes().map(|n| n.id).collect();
                let count = all.len();
                self.set_selection(all);
                self.status = tlf!("Selected {count} nodes", count = count);
            }
            Action::SelectNone => {
                if self.graph.pending.is_some() {
                    self.graph.pending = None;
                } else {
                    self.clear_selection();
                    self.graph.group = None;
                }
            }
            Action::Copy => self.copy_selected(ctx),
            Action::Cut => {
                self.copy_selected(ctx);
                self.delete_selected();
            }
            Action::Paste => self.paste(),
            Action::GroupSelection => self.group_selected(),
            Action::Ungroup => {
                if let Some(id) = self.graph.group
                    && self.apply(Command::RemoveGroup { id }).is_some()
                {
                    self.graph.group = None;
                }
            }
            a => self.arrange(a),
        }
    }

    /// Runs an align, distribute or size tool on the selection as one step.
    fn arrange(&mut self, a: Action) {
        let g = &self.session.document().graph;
        let ids = self.selection();
        let frames: Vec<Frame> = ids.iter().filter_map(|id| g.node(*id)).map(Frame::of).collect();
        let after = arranged(a, &frames);
        let nodes: Vec<NodeFrame> = frames
            .iter()
            .zip(&after)
            .filter(|(b, f)| b.pos != f.pos || b.size != f.size)
            .filter_map(|(b, f)| {
                let stored = g.node(b.id)?.size;
                let size = if b.size != f.size { Some(f.size) } else { stored };
                Some(NodeFrame { id: f.id, pos: f.pos, size })
            })
            .collect();
        if nodes.is_empty() {
            self.status = tlf!("{action}: nothing to change", action = tl!(a.name(self)));
            return;
        }
        self.apply(Command::ArrangeNodes { nodes });
    }

    /// Puts a frame around the selected nodes as one step and selects it.
    fn group_selected(&mut self) {
        let g = &self.session.document().graph;
        let frames: Vec<Frame> = self.selection().iter().filter_map(|id| g.node(*id)).map(Frame::of).collect();
        if frames.is_empty() {
            return;
        }
        let lo = frames.iter().fold([f32::MAX; 2], |m, f| [m[0].min(f.pos[0]), m[1].min(f.pos[1])]);
        let hi = frames.iter().fold([f32::MIN; 2], |m, f| [m[0].max(f.right()), m[1].max(f.bottom())]);
        let groups = &self.session.document().extras.groups;
        let number = groups.len() + 1;
        let group = Group {
            id: GroupId::default(),
            name: tlf!("Group {number}", number = number),
            colour: (groups.len() % usize::from(weavecraft_graph::layout::GROUP_COLOURS)) as u8,
            pos: [lo[0] - GROUP_PAD, lo[1] - GROUP_PAD - GROUP_TITLE],
            size: [hi[0] - lo[0] + GROUP_PAD * 2.0, hi[1] - lo[1] + GROUP_PAD * 2.0 + GROUP_TITLE],
        };
        if let Some(Applied::Group(id)) = self.apply(Command::AddGroup { group }) {
            self.graph.group = Some(id);
        }
    }
}

/// The Edit menu's selection and clipboard entries and its Arrange and group entries, for the
/// menu bar.
pub fn edit_menu(app: &mut WeaveApp, ui: &mut egui::Ui) {
    for a in [Action::Cut, Action::Copy, Action::Paste, Action::SelectAll, Action::SelectNone] {
        crate::toolbar::menu_entry(app, ui, a);
    }
    ui.separator();
    ui.menu_button(tl!("Arrange"), |ui| {
        for a in ARRANGE {
            crate::toolbar::menu_entry(app, ui, a);
        }
    });
    crate::toolbar::menu_entry(app, ui, Action::GroupSelection);
    crate::toolbar::menu_entry(app, ui, Action::Ungroup);
    ui.separator();
    for a in [Action::CollapseSubgraph, Action::ExpandSubgraph, Action::EnterSubgraph, Action::LeaveSubgraph] {
        crate::toolbar::menu_entry(app, ui, a);
    }
}

/// The Arrange submenu of a context menu: picks are run by the caller.
pub fn arrange_menu(app: &WeaveApp, ui: &mut egui::Ui, picked: &mut Vec<Action>) {
    ui.menu_button(tl!("Arrange"), |ui| {
        for a in ARRANGE {
            if crate::toolbar::entry(app, ui, a) {
                picked.push(a);
                ui.close();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u64, x: f32, y: f32, w: f32, h: f32) -> Frame {
        Frame { id: NodeId(id), pos: [x, y], size: [w, h], min: [80.0, 40.0], content: [120.0, 40.0] }
    }

    #[test]
    fn aligning_lines_edges_and_centres_up_without_resizing() {
        let f = [frame(0, 0.0, 0.0, 100.0, 50.0), frame(1, 40.0, 200.0, 200.0, 80.0), frame(2, -30.0, 90.0, 150.0, 60.0)];
        let left = arranged(Action::AlignLeft, &f);
        assert!(left.iter().all(|g| g.pos[0] == left[0].pos[0]), "one left edge");
        assert!(left.iter().zip(&f).all(|(a, b)| a.size == b.size && a.pos[1] == b.pos[1]), "only x moves");
        let right = arranged(Action::AlignRight, &f);
        assert!(right.windows(2).all(|w| (w[0].right() - w[1].right()).abs() < 1e-3), "one right edge");
        let mid = arranged(Action::AlignCentresH, &f);
        let c = |g: &Frame| g.pos[0] + g.size[0] * 0.5;
        assert!(mid.windows(2).all(|w| (c(&w[0]) - c(&w[1])).abs() < 1e-3), "one vertical line through the centres");
        let bottom = arranged(Action::AlignBottom, &f);
        assert!(bottom.windows(2).all(|w| (w[0].bottom() - w[1].bottom()).abs() < 1e-3));
    }

    #[test]
    fn distributing_keeps_the_outermost_and_evens_the_gaps() {
        let f = [frame(0, 0.0, 0.0, 100.0, 50.0), frame(1, 500.0, 0.0, 100.0, 50.0), frame(2, 120.0, 0.0, 60.0, 50.0), frame(3, 140.0, 0.0, 80.0, 50.0)];
        let out = arranged(Action::DistributeH, &f);
        assert_eq!(out.iter().map(|g| g.id).collect::<Vec<_>>(), f.iter().map(|g| g.id).collect::<Vec<_>>(), "order kept");
        assert_eq!(out[0].pos, f[0].pos);
        assert_eq!(out[1].pos, f[1].pos, "the outermost two stay");
        let mut sorted = out.clone();
        sorted.sort_by(|a, b| a.pos[0].total_cmp(&b.pos[0]));
        let gaps: Vec<f32> = sorted.windows(2).map(|w| w[1].pos[0] - w[0].right()).collect();
        assert!(gaps.windows(2).all(|g| (g[0] - g[1]).abs() < 1e-3), "{gaps:?}");
    }

    #[test]
    fn matching_sizes_never_goes_below_a_nodes_ports() {
        let mut f = [frame(0, 0.0, 0.0, 100.0, 50.0), frame(1, 0.0, 0.0, 300.0, 90.0)];
        f[1].min = [200.0, 70.0];
        let small = arranged(Action::MatchWidthSmallest, &f);
        assert_eq!(small[0].size[0], 100.0);
        assert!(small[1].size[0] >= f[1].min[0], "held to its minimum");
        let large = arranged(Action::MatchHeightLargest, &f);
        assert!(large.iter().all(|g| g.size[1] == 90.0));
        let fit = arranged(Action::FitContent, &f);
        assert!(fit[0].size == f[0].content && fit[1].size[0] >= f[1].min[0]);
        let narrower = arranged(Action::Narrower, &[frame(0, 0.0, 0.0, 80.0, 40.0)]);
        assert_eq!(narrower[0].size, [80.0, 40.0], "already at its minimum");
    }
}
