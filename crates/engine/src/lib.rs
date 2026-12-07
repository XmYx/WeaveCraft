//! The engine's editing side (layer 3): a [`Session`] owns one document, applies [`Command`]s to
//! it and keeps the undo history. Every change from the GUI, the CLI, scripts and MCP tools goes
//! through [`Session::apply`], so they share one history (docs/SPEC.md §4).
//!
//! The real-time side (the multi-rate scheduler, the audio thread and the GPU pipeline) is roadmap
//! phase 2 and will read snapshots of the document this crate publishes; it never edits.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use weavecraft_core::{DataKind, Workspace, clean_name, limits};
use weavecraft_graph::extras::{
    MAX_BOOKMARKS, MAX_CHANNEL_PRESETS, MAX_CHANNELS, MAX_FAVOURITES, MAX_GLIDE, MAX_LINKS, MAX_MACROS, MAX_MEDIA, MAX_PERFORM, MAX_SNAPSHOTS,
};
use weavecraft_graph::layout::{MAX_GROUPS, next_group_id};
use weavecraft_graph::{
    Bookmark, Channel, ChannelPreset, ChannelValue, DeviceSettings, Document, Edge, Extras, GraphError, Group, GroupId, Link, LinkSource, Macro, MacroTarget,
    MediaRef, Node, NodeFrame, NodeId, NodeMove, NodeSpec, ParamValue, PerformControl, PerformSource, Snapshot, Transport,
};

pub use weavecraft_format::FormatError;

/// One edit. Each applied command is one undo step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    AddNode {
        node: NodeSpec,
    },
    RemoveNode {
        id: NodeId,
    },
    Connect {
        edge: Edge,
    },
    Disconnect {
        edge: Edge,
    },
    SetParam {
        id: NodeId,
        key: String,
        value: Option<f64>,
    },
    /// Sets (or with `null` removes) a text parameter, such as a prompt.
    SetText {
        id: NodeId,
        key: String,
        value: Option<String>,
    },
    MoveNode {
        id: NodeId,
        pos: [f32; 2],
    },
    Rename {
        title: String,
    },
    SetTransport {
        transport: Transport,
    },
    SetWorkspace {
        workspace: Workspace,
    },
    /// Creates a dashboard macro, or replaces the parameters an existing one drives.
    SetMacro {
        name: String,
        targets: Vec<MacroTarget>,
    },
    RemoveMacro {
        name: String,
    },
    /// Moves a macro (0..1) and every parameter it drives.
    SetMacroValue {
        name: String,
        value: f64,
    },
    /// Saves a place in the node editor; the name is reused when it exists.
    AddBookmark {
        bookmark: Bookmark,
    },
    RemoveBookmark {
        name: String,
    },
    /// Copies every parameter in the graph into a named snapshot (replacing one of that name).
    SaveSnapshot {
        name: String,
    },
    RemoveSnapshot {
        name: String,
    },
    /// Puts every parameter a snapshot holds back.
    RecallSnapshot {
        name: String,
    },
    /// Chooses the snapshot at a morph pad corner (0 top left, 1 top right, 2 bottom left, 3
    /// bottom right); `None` empties the corner.
    SetMorphCorner {
        corner: usize,
        snapshot: Option<String>,
    },
    /// Moves the morph pad's point (each 0..1) and the parameters it blends.
    SetMorphPoint {
        x: f64,
        y: f64,
    },
    /// Adds a node type to the favourites, or takes it out when it is there.
    ToggleFavourite {
        kind: String,
    },
    AddMedia {
        media: MediaRef,
    },
    RemoveMedia {
        name: String,
    },
    /// Sets the devices the show plays on (audio output and input, buffer, cameras per source).
    SetDevices {
        devices: DeviceSettings,
    },
    /// Ties a parameter to a source (an LFO, the beat, an envelope, the output level, another
    /// node's output or an expression), replacing any link it had.
    SetLink {
        link: Link,
    },
    /// Unties a parameter; it keeps its own value.
    RemoveLink {
        node: NodeId,
        key: String,
    },
    /// Puts a parameter or a macro on the Perform panel as a large control (at the end), or
    /// renames the control it already has.
    AddPerformControl {
        control: PerformControl,
    },
    /// Takes the control at `index` off the Perform panel.
    RemovePerformControl {
        index: usize,
    },
    /// Sets a named channel (making it when it is new); it glides there from its old value over
    /// `seconds` while the graph runs.
    SetChannel {
        name: String,
        value: f64,
        #[serde(default)]
        seconds: f64,
    },
    RemoveChannel {
        name: String,
    },
    /// Saves every channel's value as a named preset (replacing one of that name).
    SaveChannelPreset {
        name: String,
    },
    /// Sets the channels a preset holds, gliding there over `seconds`.
    RecallChannelPreset {
        name: String,
        #[serde(default)]
        seconds: f64,
    },
    RemoveChannelPreset {
        name: String,
    },
    /// Moves the Perform panel's control at `from` to `to`.
    MovePerformControl {
        from: usize,
        to: usize,
    },
    /// Marks the document to open as a control app (only its Perform controls and output), or
    /// as the full editor.
    SetAppMode {
        on: bool,
    },
    /// Moves several nodes as one step (a dragged selection).
    MoveNodes {
        nodes: Vec<NodeMove>,
    },
    /// Resizes a node; a drag on its left or top edge moves it too. `size: null` fits the node
    /// to its content.
    ResizeNode {
        id: NodeId,
        pos: [f32; 2],
        #[serde(default)]
        size: Option<[f32; 2]>,
    },
    /// Places and sizes several nodes as one step (the align, distribute and size tools).
    ArrangeNodes {
        nodes: Vec<NodeFrame>,
    },
    /// Deletes several nodes and their wires as one step.
    RemoveNodes {
        ids: Vec<NodeId>,
    },
    /// Adds copies of `nodes`, `offset` away, with the `edges` between them. The ids in `nodes`
    /// and `edges` only tie the two together; the copies get new ids, and a wire to a node that
    /// is not in `nodes` is left out.
    PasteNodes {
        nodes: Vec<Node>,
        #[serde(default)]
        edges: Vec<Edge>,
        #[serde(default)]
        offset: [f32; 2],
    },
    /// Adds a titled, coloured frame in the node editor; the engine gives it its id.
    AddGroup {
        group: Group,
    },
    /// Renames, recolours or resizes the group with `group.id`.
    SetGroup {
        group: Group,
    },
    /// Takes a group away; its nodes stay where they are.
    RemoveGroup {
        id: GroupId,
    },
    /// Moves a group's frame to `pos` and the nodes inside it to theirs, as one step.
    MoveGroup {
        id: GroupId,
        pos: [f32; 2],
        #[serde(default)]
        nodes: Vec<NodeMove>,
    },
}

impl Command {
    /// The name shown in Edit ▸ Undo and the history panel.
    pub fn label(&self) -> &'static str {
        match self {
            Command::AddNode { .. } => "Add Node",
            Command::RemoveNode { .. } => "Delete Node",
            Command::Connect { .. } => "Connect",
            Command::Disconnect { .. } => "Disconnect",
            Command::SetParam { .. } => "Change Parameter",
            Command::SetText { .. } => "Change Text",
            Command::MoveNode { .. } => "Move Node",
            Command::Rename { .. } => "Rename",
            Command::SetTransport { .. } => "Change Transport",
            Command::SetWorkspace { .. } => "Switch Workspace",
            Command::SetMacro { .. } => "Edit Macro",
            Command::RemoveMacro { .. } => "Delete Macro",
            Command::SetMacroValue { .. } => "Move Macro",
            Command::AddBookmark { .. } => "Add Bookmark",
            Command::RemoveBookmark { .. } => "Delete Bookmark",
            Command::SaveSnapshot { .. } => "Save Snapshot",
            Command::RemoveSnapshot { .. } => "Delete Snapshot",
            Command::RecallSnapshot { .. } => "Recall Snapshot",
            Command::SetMorphCorner { .. } => "Set Morph Corner",
            Command::SetMorphPoint { .. } => "Move Morph Point",
            Command::ToggleFavourite { .. } => "Toggle Favourite",
            Command::AddMedia { .. } => "Add Media",
            Command::RemoveMedia { .. } => "Remove Media",
            Command::SetDevices { .. } => "Change Devices",
            Command::SetLink { .. } => "Link Parameter",
            Command::RemoveLink { .. } => "Unlink Parameter",
            Command::AddPerformControl { .. } => "Add Perform Control",
            Command::RemovePerformControl { .. } => "Remove Perform Control",
            Command::MovePerformControl { .. } => "Move Perform Control",
            Command::SetChannel { .. } => "Set Channel",
            Command::RemoveChannel { .. } => "Remove Channel",
            Command::SaveChannelPreset { .. } => "Save Channel Preset",
            Command::RecallChannelPreset { .. } => "Recall Channel Preset",
            Command::RemoveChannelPreset { .. } => "Remove Channel Preset",
            Command::SetAppMode { on: true } => "Open as Control App",
            Command::SetAppMode { on: false } => "Open as Editor",
            Command::MoveNodes { .. } => "Move Nodes",
            Command::ResizeNode { .. } => "Resize Node",
            Command::ArrangeNodes { .. } => "Arrange Nodes",
            Command::RemoveNodes { .. } => "Delete Nodes",
            Command::PasteNodes { .. } => "Paste Nodes",
            Command::AddGroup { .. } => "Add Group",
            Command::SetGroup { .. } => "Change Group",
            Command::RemoveGroup { .. } => "Ungroup",
            Command::MoveGroup { .. } => "Move Group",
        }
    }
}

/// How to take one applied command back.
#[derive(Clone, Debug, PartialEq)]
enum Inverse {
    RemoveAdded(NodeId),
    Restore(Node, Vec<Edge>),
    Disconnect(Edge),
    Connect(Edge),
    Param(NodeId, String, Option<f64>),
    Text(NodeId, String, Option<String>),
    Move(NodeId, [f32; 2]),
    Title(String),
    Transport(Transport),
    Workspace(Workspace),
    /// The extras as they were.
    Extras(Box<Extras>),
    /// Parameters as they were, and the extras as they were.
    Params(Vec<(NodeId, String, Option<f64>)>, Box<Extras>),
    /// Where several nodes were.
    Moves(Vec<NodeMove>),
    /// Where several nodes were and their sizes.
    Frames(Vec<NodeFrame>),
    /// Nodes taken out together, with every wire that touched them.
    RestoreMany(Vec<Node>, Vec<Edge>),
    /// Nodes added together (a paste).
    RemoveAddedMany(Vec<NodeId>),
    /// The extras as they were and where the group's nodes were.
    GroupMove(Box<Extras>, Vec<NodeMove>),
}

/// Nodes an undo took out, with the wires between them, for redo to put back with their ids.
type Readd = (Vec<Node>, Vec<Edge>);

#[derive(Clone, Debug)]
struct Step {
    label: &'static str,
    redo: Command,
    undo: Inverse,
    /// The nodes an undone `AddNode` or `PasteNodes` took out. Redo puts them back with their own
    /// ids, so later steps that name the ids still find them (running the command again would
    /// hand out new ids).
    readd: Option<Readd>,
}

/// What an applied command produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Done,
    /// The id of the node an `AddNode` created.
    Node(NodeId),
    /// The ids a `PasteNodes` gave its copies: `count` ids from `first` up, in the order given.
    Nodes {
        first: NodeId,
        count: usize,
    },
    /// The id an `AddGroup` gave the group.
    Group(GroupId),
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error("the document has no file yet: save it with a path")]
    NoPath,
    #[error("no {0} named `{1}`")]
    NoName(&'static str, String),
    #[error("too many {0}")]
    TooMany(&'static str),
    #[error("a name is needed")]
    NoNameGiven,
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
}

/// One open document with its history and file.
#[derive(Debug, Default)]
pub struct Session {
    doc: Document,
    path: Option<PathBuf>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo depth at the last save; `None` when the saved state left the history.
    saved_at: Option<usize>,
}

impl Session {
    /// A new, empty, unsaved document.
    pub fn new(title: &str) -> Self {
        Session { doc: Document::new(title), saved_at: Some(0), ..Session::default() }
    }

    /// A new, unsaved session over `doc` (a template or an import). The document is checked as
    /// a file would be, so it cannot hold what an edit could not make.
    pub fn from_document(doc: Document) -> Result<Self, EngineError> {
        Ok(Session { doc: doc.sanitized()?, saved_at: None, ..Session::default() })
    }

    /// Opens a `.weave` file.
    pub fn open(path: &Path) -> Result<Self, EngineError> {
        let doc = weavecraft_format::load(path)?;
        Ok(Session { doc, path: Some(path.to_path_buf()), saved_at: Some(0), ..Session::default() })
    }

    /// Saves to `path`, or to the file it came from.
    pub fn save(&mut self, path: Option<&Path>) -> Result<PathBuf, EngineError> {
        let path = path.map(Path::to_path_buf).or_else(|| self.path.clone()).ok_or(EngineError::NoPath)?;
        weavecraft_format::save(&self.doc, &path)?;
        self.path = Some(path.clone());
        self.saved_at = Some(self.undo.len());
        Ok(path)
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Has the document changed since it was opened or last saved?
    pub fn is_dirty(&self) -> bool {
        self.saved_at != Some(self.undo.len())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The label of the step Undo would take back.
    pub fn undo_label(&self) -> Option<&'static str> {
        self.undo.last().map(|s| s.label)
    }

    /// The labels of the steps in the history, oldest first.
    pub fn history(&self) -> Vec<&'static str> {
        self.undo.iter().map(|s| s.label).collect()
    }

    /// Applies one command as one undo step. A refused command changes nothing.
    pub fn apply(&mut self, cmd: Command) -> Result<Applied, EngineError> {
        let (applied, undo, redo) = self.run(cmd)?;
        if self.saved_at.is_some_and(|at| at > self.undo.len()) {
            self.saved_at = None; // the saved state was in the redo branch this drops
        }
        self.redo.clear();
        self.undo.push(Step { label: redo.label(), redo, undo, readd: None });
        if self.undo.len() > limits::MAX_UNDO {
            self.undo.remove(0);
            self.saved_at = self.saved_at.and_then(|s| s.checked_sub(1));
        }
        Ok(applied)
    }

    /// Takes back the last step.
    pub fn undo(&mut self) -> Result<&'static str, EngineError> {
        let step = self.undo.pop().ok_or(EngineError::NothingToUndo)?;
        match self.revert(step.undo.clone()) {
            Ok(readd) => {
                let label = step.label;
                self.redo.push(Step { readd, ..step });
                Ok(label)
            }
            Err(e) => {
                self.undo.push(step);
                Err(e)
            }
        }
    }

    /// Applies the last undone step again.
    pub fn redo(&mut self) -> Result<&'static str, EngineError> {
        let step = self.redo.pop().ok_or(EngineError::NothingToRedo)?;
        let again = match step.readd.clone() {
            Some((nodes, edges)) => self.readd(nodes, edges),
            None => self.run(step.redo.clone()).map(|(_, undo, _)| undo),
        };
        match again {
            Ok(undo) => {
                let label = step.label;
                self.undo.push(Step { undo, readd: None, ..step });
                Ok(label)
            }
            Err(e) => {
                self.redo.push(step);
                Err(e)
            }
        }
    }

    /// Runs a command: what it produced, its inverse, and the command that redoes it.
    fn run(&mut self, cmd: Command) -> Result<(Applied, Inverse, Command), EngineError> {
        let g = &mut self.doc.graph;
        Ok(match cmd {
            Command::AddNode { node } => {
                let id = g.add_node(node.clone())?;
                (Applied::Node(id), Inverse::RemoveAdded(id), Command::AddNode { node })
            }
            Command::RemoveNode { id } => {
                let removed = g.remove_node(id)?;
                (Applied::Done, Inverse::Restore(removed.node, removed.edges), cmd)
            }
            Command::Connect { edge } => {
                g.connect(edge)?;
                (Applied::Done, Inverse::Disconnect(edge), cmd)
            }
            Command::Disconnect { edge } => {
                g.disconnect(edge)?;
                (Applied::Done, Inverse::Connect(edge), cmd)
            }
            Command::SetParam { id, ref key, value } => {
                let before = g.set_param(id, key, value)?;
                (Applied::Done, Inverse::Param(id, clean_name(key), before), cmd)
            }
            Command::SetText { id, ref key, ref value } => {
                let before = g.set_text(id, key, value.as_deref())?;
                (Applied::Done, Inverse::Text(id, clean_name(key), before), cmd)
            }
            Command::MoveNode { id, pos } => {
                let before = g.move_node(id, pos)?;
                (Applied::Done, Inverse::Move(id, before), cmd)
            }
            Command::Rename { ref title } => {
                let before = std::mem::replace(&mut self.doc.title, clean_name(title));
                (Applied::Done, Inverse::Title(before), cmd)
            }
            Command::SetTransport { transport } => {
                let before = std::mem::replace(&mut self.doc.transport, transport.sanitized());
                (Applied::Done, Inverse::Transport(before), cmd)
            }
            Command::SetWorkspace { workspace } => {
                let before = std::mem::replace(&mut self.doc.workspace, workspace);
                (Applied::Done, Inverse::Workspace(before), cmd)
            }
            Command::MoveNodes { ref nodes } => {
                let before = g.move_nodes(nodes)?;
                (Applied::Done, Inverse::Moves(before), cmd)
            }
            Command::ResizeNode { id, pos, size } => {
                let before = g.set_frames(&[NodeFrame { id, pos, size }])?;
                (Applied::Done, Inverse::Frames(before), cmd)
            }
            Command::ArrangeNodes { ref nodes } => {
                let before = g.set_frames(nodes)?;
                (Applied::Done, Inverse::Frames(before), cmd)
            }
            Command::RemoveNodes { ref ids } => {
                let (nodes, edges) = self.remove_many(ids)?;
                (Applied::Done, Inverse::RestoreMany(nodes, edges), cmd)
            }
            Command::PasteNodes { ref nodes, ref edges, offset } => {
                let ids = self.paste(nodes, edges, offset)?;
                let applied = match ids.first() {
                    Some(&first) => Applied::Nodes { first, count: ids.len() },
                    None => Applied::Done,
                };
                (applied, Inverse::RemoveAddedMany(ids), cmd)
            }
            Command::MoveGroup { id, pos, ref nodes } => {
                let old = Box::new(self.doc.extras.clone());
                let at = self.doc.extras.groups.iter().position(|g| g.id == id).ok_or(EngineError::NoName("group", id.0.to_string()))?;
                let before = self.doc.graph.move_nodes(nodes)?;
                if let Some(group) = self.doc.extras.groups.get_mut(at) {
                    *group = Group { pos, ..group.clone() }.sanitized();
                }
                (Applied::Done, Inverse::GroupMove(old, before), cmd)
            }
            other => self.run_extras(other)?,
        })
    }

    /// Takes several nodes out with their wires; all or nothing.
    fn remove_many(&mut self, ids: &[NodeId]) -> Result<Readd, EngineError> {
        let mut unique: Vec<NodeId> = ids.to_vec();
        unique.sort();
        unique.dedup();
        if let Some(id) = unique.iter().find(|id| self.doc.graph.node(**id).is_none()) {
            return Err(GraphError::NoNode(*id).into());
        }
        let (mut nodes, mut edges) = (Vec::new(), Vec::new());
        for id in unique {
            let removed = self.doc.graph.remove_node(id)?;
            nodes.push(removed.node);
            edges.extend(removed.edges);
        }
        Ok((nodes, edges))
    }

    /// Adds copies of `nodes` with the wires between them; all or nothing. Returns the new ids
    /// in the order given.
    fn paste(&mut self, nodes: &[Node], edges: &[Edge], offset: [f32; 2]) -> Result<Vec<NodeId>, EngineError> {
        if nodes.len() > limits::MAX_NODES {
            return Err(EngineError::TooMany("nodes"));
        }
        let before = self.doc.graph.clone();
        let mut ids: Vec<(NodeId, NodeId)> = Vec::new();
        let result = (|| -> Result<(), EngineError> {
            for n in nodes {
                if ids.iter().any(|(old, _)| *old == n.id) {
                    return Err(GraphError::Duplicate(n.id).into());
                }
                let spec = NodeSpec {
                    kind: n.kind.clone(),
                    name: n.name.clone(),
                    clock: n.clock,
                    inputs: n.inputs.clone(),
                    outputs: n.outputs.clone(),
                    params: n.params.clone(),
                    pos: [n.pos[0] + offset[0], n.pos[1] + offset[1]],
                };
                let id = self.doc.graph.add_node(spec)?;
                ids.push((n.id, id));
                for (k, v) in &n.texts {
                    self.doc.graph.set_text(id, k, Some(v))?;
                }
                self.doc.graph.set_size(id, n.size)?;
            }
            let new = |old: NodeId| ids.iter().find(|(o, _)| *o == old).map(|(_, n)| *n);
            for e in edges {
                if let (Some(from), Some(to)) = (new(e.from.node), new(e.to.node)) {
                    let mut e = *e;
                    e.from.node = from;
                    e.to.node = to;
                    self.doc.graph.connect(e)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            // the graph as it was, its next id too, so a refused paste leaves no trace
            self.doc.graph = before;
            return Err(e);
        }
        Ok(ids.into_iter().map(|(_, n)| n).collect())
    }

    /// Redo of an add: puts the nodes back with their own ids and the wires between them; all or
    /// nothing.
    fn readd(&mut self, nodes: Vec<Node>, edges: Vec<Edge>) -> Result<Inverse, EngineError> {
        let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
        let before = self.doc.graph.clone();
        let result = (|| -> Result<(), EngineError> {
            for n in nodes {
                self.doc.graph.insert(n)?;
            }
            for e in edges {
                self.doc.graph.connect(e)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.doc.graph = before;
            return Err(e);
        }
        Ok(match ids.as_slice() {
            [one] => Inverse::RemoveAdded(*one),
            _ => Inverse::RemoveAddedMany(ids),
        })
    }

    /// Sets many parameters as one step; nodes that are gone are skipped (a macro may outlive
    /// a node it drove). Returns what they were. A real refusal puts back what was set.
    /// Sets channel `name` to `value`, gliding from its old value over `seconds`.
    fn set_channel(&mut self, name: &str, value: f64, seconds: f64) -> Result<(), EngineError> {
        let value = if value.is_finite() { value.clamp(-1.0e12, 1.0e12) } else { 0.0 };
        let glide = if seconds.is_finite() { seconds.clamp(0.0, MAX_GLIDE) } else { 0.0 };
        let ex = &mut self.doc.extras;
        if let Some(c) = ex.channels.iter_mut().find(|c| c.name == name) {
            *c = Channel { name: c.name.clone(), from: c.value, value, glide };
        } else if ex.channels.len() >= MAX_CHANNELS {
            return Err(EngineError::TooMany("channels"));
        } else {
            ex.channels.push(Channel { name: name.to_string(), value, from: value, glide: 0.0 });
        }
        Ok(())
    }

    fn set_many(&mut self, values: Vec<(NodeId, String, f64)>) -> Result<Vec<(NodeId, String, Option<f64>)>, EngineError> {
        let mut before: Vec<(NodeId, String, Option<f64>)> = Vec::new();
        for (id, key, v) in values {
            if self.doc.graph.node(id).is_none() {
                continue;
            }
            match self.doc.graph.set_param(id, &key, Some(v)) {
                Ok(old) => before.push((id, clean_name(&key), old)),
                Err(e) => {
                    for (id, key, old) in before.into_iter().rev() {
                        let _ = self.doc.graph.set_param(id, &key, old);
                    }
                    return Err(e.into());
                }
            }
        }
        Ok(before)
    }

    fn run_extras(&mut self, cmd: Command) -> Result<(Applied, Inverse, Command), EngineError> {
        let old = Box::new(self.doc.extras.clone());
        let named = |n: &str| -> Result<String, EngineError> {
            let n = clean_name(n);
            if n.is_empty() { Err(EngineError::NoNameGiven) } else { Ok(n) }
        };
        let mut params: Option<Vec<(NodeId, String, Option<f64>)>> = None;
        let mut applied = Applied::Done;
        match &cmd {
            Command::SetMacro { name, targets } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                if let Some(m) = ex.macros.iter_mut().find(|m| m.name == name) {
                    m.targets = targets.clone();
                } else if ex.macros.len() >= MAX_MACROS {
                    return Err(EngineError::TooMany("macros"));
                } else {
                    ex.macros.push(Macro { name, value: 0.0, targets: targets.clone() });
                }
            }
            Command::RemoveMacro { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.macros.iter().position(|m| m.name == name).ok_or(EngineError::NoName("macro", name))?;
                ex.macros.remove(at);
            }
            Command::SetMacroValue { name, value } => {
                let name = named(name)?;
                let m = self.doc.extras.macros.iter().find(|m| m.name == name).cloned().ok_or(EngineError::NoName("macro", name.clone()))?;
                let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
                params = Some(self.set_many(m.values_at(v))?);
                if let Some(m) = self.doc.extras.macros.iter_mut().find(|m| m.name == name) {
                    m.value = v;
                }
            }
            Command::AddBookmark { bookmark } => {
                let name = named(&bookmark.name)?;
                let ex = &mut self.doc.extras;
                let b = Bookmark { name: name.clone(), pan: bookmark.pan };
                if let Some(slot) = ex.bookmarks.iter_mut().find(|b| b.name == name) {
                    *slot = b;
                } else if ex.bookmarks.len() >= MAX_BOOKMARKS {
                    return Err(EngineError::TooMany("bookmarks"));
                } else {
                    ex.bookmarks.push(b);
                }
            }
            Command::RemoveBookmark { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.bookmarks.iter().position(|b| b.name == name).ok_or(EngineError::NoName("bookmark", name))?;
                ex.bookmarks.remove(at);
            }
            Command::SaveSnapshot { name } => {
                let name = named(name)?;
                let values: Vec<ParamValue> =
                    self.doc.graph.nodes().flat_map(|n| n.params.iter().map(move |(k, v)| ParamValue { node: n.id, key: k.clone(), value: *v })).collect();
                let snap = Snapshot { name: name.clone(), values };
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.snapshots.iter_mut().find(|s| s.name == name) {
                    *slot = snap;
                } else if ex.snapshots.len() >= MAX_SNAPSHOTS {
                    return Err(EngineError::TooMany("snapshots"));
                } else {
                    ex.snapshots.push(snap);
                }
            }
            Command::RemoveSnapshot { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.snapshots.iter().position(|s| s.name == name).ok_or(EngineError::NoName("snapshot", name))?;
                ex.snapshots.remove(at);
            }
            Command::RecallSnapshot { name } => {
                let name = named(name)?;
                let snap = self.doc.extras.snapshot(&name).cloned().ok_or(EngineError::NoName("snapshot", name))?;
                params = Some(self.set_many(snap.values.into_iter().map(|v| (v.node, v.key, v.value)).collect())?);
            }
            Command::SetMorphCorner { corner, snapshot } => {
                if *corner > 3 {
                    return Err(GraphError::Invalid("morph corner").into());
                }
                let value = match snapshot {
                    Some(n) => {
                        let n = named(n)?;
                        if self.doc.extras.snapshot(&n).is_none() {
                            return Err(EngineError::NoName("snapshot", n));
                        }
                        Some(n)
                    }
                    None => None,
                };
                if let Some(slot) = self.doc.extras.morph.corners.get_mut(*corner) {
                    *slot = value;
                }
            }
            Command::SetMorphPoint { x, y } => {
                let f = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                self.doc.extras.morph.x = f(*x);
                self.doc.extras.morph.y = f(*y);
                let values = self.doc.extras.morph_values();
                params = Some(self.set_many(values)?);
            }
            Command::ToggleFavourite { kind } => {
                let kind = named(kind)?;
                let ex = &mut self.doc.extras;
                match ex.favourites.iter().position(|k| *k == kind) {
                    Some(at) => {
                        ex.favourites.remove(at);
                    }
                    None if ex.favourites.len() >= MAX_FAVOURITES => return Err(EngineError::TooMany("favourites")),
                    None => ex.favourites.push(kind),
                }
            }
            Command::AddMedia { media } => {
                let name = named(&media.name)?;
                if media.path.trim().is_empty() {
                    return Err(GraphError::Invalid("media path").into());
                }
                let ex = &mut self.doc.extras;
                let m = MediaRef { name: name.clone(), ..media.clone() };
                if let Some(slot) = ex.media.iter_mut().find(|m| m.name == name) {
                    *slot = m;
                } else if ex.media.len() >= MAX_MEDIA {
                    return Err(EngineError::TooMany("media"));
                } else {
                    ex.media.push(m);
                }
            }
            Command::SetDevices { devices } => {
                self.doc.extras.devices = devices.clone();
            }
            Command::SetLink { link } => {
                let link = link.clone().sanitized();
                if link.key.is_empty() {
                    return Err(EngineError::NoNameGiven);
                }
                let node = self.doc.graph.node(link.node).ok_or(GraphError::Invalid("link node"))?;
                if !node.params.contains_key(&link.key) {
                    return Err(EngineError::NoName("parameter", link.key));
                }
                if let LinkSource::Node { node: from, port } = &link.source {
                    let feeds = self.doc.graph.node(*from).and_then(|n| n.outputs.get(usize::from(*port))).is_some_and(|p| p.kind == DataKind::Control);
                    if !feeds {
                        return Err(GraphError::Invalid("link source: a control output of another node").into());
                    }
                }
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.links.iter_mut().find(|l| l.node == link.node && l.key == link.key) {
                    *slot = link;
                } else if ex.links.len() >= MAX_LINKS {
                    return Err(EngineError::TooMany("links"));
                } else {
                    ex.links.push(link);
                }
            }
            Command::RemoveLink { node, key } => {
                let key = named(key)?;
                let ex = &mut self.doc.extras;
                let at = ex.links.iter().position(|l| l.node == *node && l.key == key).ok_or(EngineError::NoName("link", key))?;
                ex.links.remove(at);
            }
            Command::RemoveMedia { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.media.iter().position(|m| m.name == name).ok_or(EngineError::NoName("media", name))?;
                ex.media.remove(at);
            }
            Command::AddPerformControl { control } => {
                let control = control.clone().sanitized();
                match &control.source {
                    PerformSource::Param { node, key } => {
                        let n = self.doc.graph.node(*node).ok_or(GraphError::Invalid("perform control node"))?;
                        if key.is_empty() {
                            return Err(EngineError::NoNameGiven);
                        }
                        if !n.params.contains_key(key) {
                            return Err(EngineError::NoName("parameter", key.clone()));
                        }
                    }
                    PerformSource::Macro { name } => {
                        let name = named(name)?;
                        if !self.doc.extras.macros.iter().any(|m| m.name == name) {
                            return Err(EngineError::NoName("macro", name));
                        }
                    }
                }
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.perform.iter_mut().find(|c| c.source == control.source) {
                    slot.label = control.label;
                } else if ex.perform.len() >= MAX_PERFORM {
                    return Err(EngineError::TooMany("perform controls"));
                } else {
                    ex.perform.push(control);
                }
            }
            Command::RemovePerformControl { index } => {
                let ex = &mut self.doc.extras;
                if *index >= ex.perform.len() {
                    return Err(GraphError::Invalid("perform control index").into());
                }
                ex.perform.remove(*index);
            }
            Command::MovePerformControl { from, to } => {
                let ex = &mut self.doc.extras;
                let n = ex.perform.len();
                if *from >= n || *to >= n {
                    return Err(GraphError::Invalid("perform control index").into());
                }
                let c = ex.perform.remove(*from);
                ex.perform.insert(*to, c);
            }
            Command::SetAppMode { on } => {
                self.doc.extras.app_mode = *on;
            }
            Command::AddGroup { group } => {
                let ex = &mut self.doc.extras;
                if ex.groups.len() >= MAX_GROUPS {
                    return Err(EngineError::TooMany("groups"));
                }
                let id = next_group_id(&ex.groups);
                ex.groups.push(Group { id, ..group.clone() }.sanitized());
                applied = Applied::Group(id);
            }
            Command::SetGroup { group } => {
                let slot = self.doc.extras.groups.iter_mut().find(|g| g.id == group.id).ok_or(EngineError::NoName("group", group.id.0.to_string()))?;
                *slot = group.clone().sanitized();
            }
            Command::RemoveGroup { id } => {
                let ex = &mut self.doc.extras;
                let at = ex.groups.iter().position(|g| g.id == *id).ok_or(EngineError::NoName("group", id.0.to_string()))?;
                ex.groups.remove(at);
            }
            Command::SetChannel { name, value, seconds } => {
                let name = named(name)?;
                self.set_channel(&name, *value, *seconds)?;
            }
            Command::RemoveChannel { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.channels.iter().position(|c| c.name == name).ok_or(EngineError::NoName("channel", name))?;
                // a link that reads it keeps its parameter's own value and marks its node
                ex.channels.remove(at);
            }
            Command::SaveChannelPreset { name } => {
                let name = named(name)?;
                let values = self.doc.extras.channels.iter().map(|c| ChannelValue { name: c.name.clone(), value: c.value }).collect();
                let preset = ChannelPreset { name: name.clone(), values };
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.channel_presets.iter_mut().find(|p| p.name == name) {
                    *slot = preset;
                } else if ex.channel_presets.len() >= MAX_CHANNEL_PRESETS {
                    return Err(EngineError::TooMany("channel presets"));
                } else {
                    ex.channel_presets.push(preset);
                }
            }
            Command::RecallChannelPreset { name, seconds } => {
                let name = named(name)?;
                let p = self.doc.extras.channel_presets.iter().find(|p| p.name == name).cloned().ok_or(EngineError::NoName("channel preset", name))?;
                for v in &p.values {
                    self.set_channel(&v.name, v.value, *seconds)?;
                }
            }
            Command::RemoveChannelPreset { name } => {
                let name = named(name)?;
                let ex = &mut self.doc.extras;
                let at = ex.channel_presets.iter().position(|p| p.name == name).ok_or(EngineError::NoName("channel preset", name))?;
                ex.channel_presets.remove(at);
            }
            _ => return Err(GraphError::Invalid("command").into()),
        }
        self.doc.extras = std::mem::take(&mut self.doc.extras).sanitized();
        let inv = match params {
            Some(p) => Inverse::Params(p, old),
            None => Inverse::Extras(old),
        };
        Ok((applied, inv, cmd))
    }

    /// Undoes one step; for added nodes, returns the nodes it took out (see [`Step::readd`]).
    fn revert(&mut self, inv: Inverse) -> Result<Option<Readd>, EngineError> {
        let g = &mut self.doc.graph;
        match inv {
            Inverse::RemoveAdded(id) => {
                return Ok(Some((vec![g.remove_node(id)?.node], Vec::new())));
            }
            Inverse::RemoveAddedMany(ids) => {
                let (nodes, mut edges) = self.remove_many(&ids)?;
                edges.dedup();
                return Ok(Some((nodes, edges)));
            }
            Inverse::RestoreMany(nodes, edges) => {
                self.readd(nodes, edges)?;
            }
            Inverse::Moves(before) => {
                let back: Vec<NodeMove> = before.into_iter().rev().collect();
                g.move_nodes(&back)?;
            }
            Inverse::Frames(before) => {
                let back: Vec<NodeFrame> = before.into_iter().rev().collect();
                g.set_frames(&back)?;
            }
            Inverse::GroupMove(extras, before) => {
                let back: Vec<NodeMove> = before.into_iter().rev().collect();
                g.move_nodes(&back)?;
                self.doc.extras = *extras;
            }
            Inverse::Restore(node, edges) => {
                g.insert(node)?;
                for e in edges {
                    g.connect(e)?;
                }
            }
            Inverse::Disconnect(e) => g.disconnect(e)?,
            Inverse::Connect(e) => g.connect(e)?,
            Inverse::Param(id, key, before) => {
                g.set_param(id, &key, before)?;
            }
            Inverse::Text(id, key, before) => {
                g.set_text(id, &key, before.as_deref())?;
            }
            Inverse::Move(id, pos) => {
                g.move_node(id, pos)?;
            }
            Inverse::Title(t) => self.doc.title = t,
            Inverse::Transport(t) => self.doc.transport = t,
            Inverse::Workspace(w) => self.doc.workspace = w,
            Inverse::Extras(e) => self.doc.extras = *e,
            Inverse::Params(values, e) => {
                for (id, key, before) in values.into_iter().rev() {
                    g.set_param(id, &key, before)?;
                }
                self.doc.extras = *e;
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_core::{Clock, DataKind};
    use weavecraft_graph::{Port, Socket};

    fn spec(kind: &str, i: Vec<Port>, o: Vec<Port>) -> NodeSpec {
        NodeSpec { kind: kind.into(), name: kind.into(), clock: Clock::Control, inputs: i, outputs: o, params: Default::default(), pos: [0.0, 0.0] }
    }

    fn add(s: &mut Session, n: NodeSpec) -> NodeId {
        match s.apply(Command::AddNode { node: n }).unwrap() {
            Applied::Node(id) => id,
            other => panic!("no id: {other:?}"),
        }
    }

    #[test]
    fn every_command_undoes_and_redoes_to_the_same_document() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![]));
        let edge = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } };
        let cmds = vec![
            Command::Connect { edge },
            Command::SetParam { id: a, key: "rate".into(), value: Some(2.0) },
            Command::SetText { id: a, key: "prompt".into(), value: Some("a fox".into()) },
            Command::SetText { id: a, key: "prompt".into(), value: Some("a red fox".into()) },
            Command::MoveNode { id: b, pos: [100.0, 50.0] },
            Command::Rename { title: "Renamed".into() },
            Command::SetTransport { transport: Transport { bpm: 128.0, ..Transport::default() } },
            Command::SetWorkspace { workspace: Workspace::Spectral },
            Command::RemoveNode { id: a },
        ];
        let mut states = vec![s.document().clone()];
        for c in cmds {
            s.apply(c).unwrap();
            states.push(s.document().clone());
        }
        for want in states.iter().rev().skip(1) {
            s.undo().unwrap();
            assert_eq!(s.document(), want);
        }
        for want in states.iter().skip(1) {
            s.redo().unwrap();
            assert_eq!(s.document(), want);
        }
    }

    /// The graph's nodes, its wires in order and the extras: an undone removal may put the
    /// wires back in another order, which is the same graph.
    fn shape(d: &Document) -> (Vec<Node>, Vec<Edge>, Extras) {
        let mut edges = d.graph.edges().to_vec();
        edges.sort_by_key(|e| (e.from.node, e.from.port, e.to.node, e.to.port));
        (d.graph.nodes().cloned().collect(), edges, d.extras.clone())
    }

    #[test]
    fn selection_size_and_group_commands_are_one_step_each_and_round_trip() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![]));
        let c = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![]));
        let edge = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } };
        s.apply(Command::Connect { edge }).unwrap();
        s.apply(Command::SetText { id: a, key: "label".into(), value: Some("hi".into()) }).unwrap();
        let copied: Vec<Node> = [a, b].iter().filter_map(|id| s.document().graph.node(*id).cloned()).collect();
        let group = Group { name: "Drums".into(), colour: 3, pos: [-10.0, -10.0], size: [400.0, 300.0], ..Group::default() };
        let gid = match s.apply(Command::AddGroup { group: group.clone() }).unwrap() {
            Applied::Group(id) => id,
            other => panic!("no group id: {other:?}"),
        };
        let cmds = vec![
            Command::MoveNodes { nodes: vec![NodeMove { id: a, pos: [50.0, 0.0] }, NodeMove { id: b, pos: [250.0, 0.0] }] },
            Command::ResizeNode { id: c, pos: [-20.0, 0.0], size: Some([260.0, 90.0]) },
            Command::ArrangeNodes {
                nodes: vec![NodeFrame { id: a, pos: [0.0, 0.0], size: Some([300.0, 80.0]) }, NodeFrame { id: c, pos: [0.0, 100.0], size: None }],
            },
            Command::PasteNodes { nodes: copied, edges: vec![edge], offset: [24.0, 24.0] },
            Command::SetGroup { group: Group { id: gid, name: "Beat".into(), ..group } },
            Command::MoveGroup { id: gid, pos: [90.0, 90.0], nodes: vec![NodeMove { id: a, pos: [100.0, 100.0] }] },
            Command::RemoveGroup { id: gid },
            Command::RemoveNodes { ids: vec![a, b, a] },
        ];
        let start = s.history().len();
        let mut states = vec![shape(s.document())];
        for c in cmds {
            s.apply(c).unwrap();
            states.push(shape(s.document()));
        }
        assert_eq!(s.history().len() - start, states.len() - 1, "one undo step per command");
        let (nodes, edges, _) = &states[4];
        assert_eq!(nodes.len(), 5, "the paste added both copies");
        assert_eq!(edges.len(), 2, "and the wire between them");
        assert!(nodes.iter().any(|n| n.texts.get("label").is_some_and(|t| t == "hi") && n.id != a), "texts are copied");
        assert!(states[8].0.iter().all(|n| n.id != a && n.id != b), "both are deleted");
        for want in states.iter().rev().skip(1) {
            s.undo().unwrap();
            assert_eq!(&shape(s.document()), want);
        }
        for want in states.iter().skip(1) {
            s.redo().unwrap();
            assert_eq!(&shape(s.document()), want, "redo keeps the pasted ids");
        }
    }

    #[test]
    fn a_hostile_batch_command_changes_nothing() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let before = s.document().clone();
        let ghost = NodeId(77);
        assert!(s.apply(Command::RemoveNodes { ids: vec![a, ghost] }).is_err());
        assert!(s.apply(Command::MoveNodes { nodes: vec![NodeMove { id: a, pos: [1.0, 1.0] }, NodeMove { id: ghost, pos: [1.0, 1.0] }] }).is_err());
        let mut twin = s.document().graph.node(a).cloned().unwrap();
        let bad_wire = Edge { from: Socket { node: twin.id, port: 0 }, to: Socket { node: twin.id, port: 0 } };
        assert!(s.apply(Command::PasteNodes { nodes: vec![twin.clone()], edges: vec![bad_wire], offset: [0.0, 0.0] }).is_err(), "a self loop is refused");
        twin.size = Some([f32::NAN, -1.0]);
        assert!(s.apply(Command::PasteNodes { nodes: vec![twin.clone(), twin], edges: vec![], offset: [0.0, 0.0] }).is_err(), "one id twice is refused");
        assert!(s.apply(Command::SetGroup { group: Group { id: GroupId(5), ..Group::default() } }).is_err());
        assert!(s.apply(Command::MoveGroup { id: GroupId(5), pos: [0.0, 0.0], nodes: vec![] }).is_err());
        assert_eq!(s.document(), &before, "nothing half done");
        assert_eq!(s.history().len(), 1, "only the add is in the history");
    }

    #[test]
    fn undo_of_an_add_then_redo_keeps_the_id() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![]));
        s.apply(Command::SetParam { id: a, key: "rate".into(), value: Some(1.0) }).unwrap();
        s.undo().unwrap();
        s.undo().unwrap();
        assert!(s.document().graph.is_empty());
        s.redo().unwrap();
        s.redo().unwrap();
        assert_eq!(s.document().graph.node(a).and_then(|n| n.params.get("rate").copied()), Some(1.0));
    }

    #[test]
    fn refused_commands_change_nothing() {
        let mut s = Session::new("Set");
        let before = s.document().clone();
        assert!(s.apply(Command::RemoveNode { id: NodeId(7) }).is_err());
        assert!(s.apply(Command::SetParam { id: NodeId(7), key: "x".into(), value: Some(1.0) }).is_err());
        assert_eq!(s.document(), &before);
        assert!(!s.can_undo());
        assert!(matches!(s.undo(), Err(EngineError::NothingToUndo)));
    }

    #[test]
    fn dirty_follows_the_saved_point() {
        let dir = std::env::temp_dir().join(format!("weavecraft-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.weave");
        let mut s = Session::new("Set");
        assert!(!s.is_dirty());
        assert!(matches!(s.save(None), Err(EngineError::NoPath)));
        s.apply(Command::Rename { title: "B".into() }).unwrap();
        assert!(s.is_dirty());
        s.save(Some(&p)).unwrap();
        assert!(!s.is_dirty());
        s.undo().unwrap();
        assert!(s.is_dirty());
        s.redo().unwrap();
        assert!(!s.is_dirty());
        let opened = Session::open(&p).unwrap();
        assert_eq!(opened.document().title, "B");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macros_snapshots_and_the_morph_pad_undo_exactly() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![]));
        s.apply(Command::SetParam { id: a, key: "rate".into(), value: Some(1.0) }).unwrap();
        s.apply(Command::SaveSnapshot { name: "low".into() }).unwrap();
        s.apply(Command::SetParam { id: a, key: "rate".into(), value: Some(9.0) }).unwrap();
        s.apply(Command::SaveSnapshot { name: "high".into() }).unwrap();
        s.apply(Command::SetMorphCorner { corner: 0, snapshot: Some("low".into()) }).unwrap();
        s.apply(Command::SetMorphCorner { corner: 1, snapshot: Some("high".into()) }).unwrap();
        assert!(s.apply(Command::SetMorphCorner { corner: 1, snapshot: Some("nope".into()) }).is_err());
        assert!(s.apply(Command::SetMorphCorner { corner: 4, snapshot: None }).is_err());
        let rate = |s: &Session| s.document().graph.node(a).and_then(|n| n.params.get("rate").copied());
        s.apply(Command::SetMorphPoint { x: 0.5, y: 0.0 }).unwrap();
        assert_eq!(rate(&s), Some(5.0));
        s.undo().unwrap();
        assert_eq!(rate(&s), Some(9.0));
        s.apply(Command::RecallSnapshot { name: "low".into() }).unwrap();
        assert_eq!(rate(&s), Some(1.0));
        s.apply(Command::SetMacro { name: "Energy".into(), targets: vec![MacroTarget { node: a, key: "rate".into(), from: 0.0, to: 10.0 }] }).unwrap();
        let before = s.document().clone();
        s.apply(Command::SetMacroValue { name: "Energy".into(), value: 0.25 }).unwrap();
        assert_eq!(rate(&s), Some(2.5));
        s.undo().unwrap();
        assert_eq!(s.document(), &before);
        s.redo().unwrap();
        assert_eq!(rate(&s), Some(2.5));
        // a macro outlives the node it drove
        s.apply(Command::RemoveNode { id: a }).unwrap();
        s.apply(Command::SetMacroValue { name: "Energy".into(), value: 1.0 }).unwrap();
        assert!(s.apply(Command::SetMacroValue { name: "none".into(), value: 1.0 }).is_err());
    }

    #[test]
    fn device_settings_are_one_undo_step_and_held_to_the_host() {
        let mut s = Session::new("Show");
        let devices = DeviceSettings { audio_output: "hw:2".into(), use_input: true, input_channels: 500, buffer: 128, ..Default::default() };
        s.apply(Command::SetDevices { devices }).unwrap();
        assert_eq!(s.document().extras.devices.audio_output, "hw:2");
        assert!(s.document().extras.devices.input_channels <= 64);
        s.undo().unwrap();
        assert!(s.document().extras.devices.is_empty());
    }

    #[test]
    fn links_are_commands_that_check_their_ends_and_undo() {
        let mut s = Session::new("Set");
        let mut osc = spec("audio.osc", vec![], vec![Port::new("out", DataKind::Audio)]);
        osc.params.insert("freq".into(), 220.0);
        let a = add(&mut s, osc);
        let b = add(&mut s, spec("control.lfo", vec![], vec![Port::new("value", DataKind::Control)]));
        let link = |source| Link { node: a, key: "freq".into(), source, depth: 50.0, replace: false };
        s.apply(Command::SetLink { link: link(LinkSource::Beat { wave: weavecraft_graph::Wave::Sine, cycles: 1.0 }) }).unwrap();
        s.apply(Command::SetLink { link: link(LinkSource::Node { node: b, port: 0 }) }).unwrap();
        assert_eq!(s.document().extras.links.len(), 1, "a parameter has one link");
        assert!(s.apply(Command::SetLink { link: link(LinkSource::Node { node: a, port: 0 }) }).is_err(), "an audio output cannot drive a parameter");
        assert!(s.apply(Command::SetLink { link: Link { key: "nope".into(), ..link(LinkSource::Level) } }).is_err(), "no such parameter");
        assert!(s.apply(Command::SetLink { link: Link { node: NodeId(99), ..link(LinkSource::Level) } }).is_err(), "no such node");
        s.apply(Command::RemoveLink { node: a, key: "freq".into() }).unwrap();
        assert!(s.document().extras.links.is_empty());
        assert!(s.apply(Command::RemoveLink { node: a, key: "freq".into() }).is_err());
        s.undo().unwrap();
        assert!(matches!(s.document().extras.link(a, "freq").map(|l| &l.source), Some(LinkSource::Node { .. })));
        let c: Command = serde_json::from_str(r#"{"cmd":"set_link","link":{"node":1,"key":"freq","source":"lfo","rate":2,"depth":10}}"#).unwrap();
        assert!(matches!(c, Command::SetLink { link: Link { source: LinkSource::Lfo { .. }, .. } }));
    }

    #[test]
    fn channels_glide_save_and_recall_as_commands_that_undo() {
        let mut s = Session::new("Set");
        let ch = |s: &Session, n: &str| s.document().extras.channel(n).cloned().unwrap();
        s.apply(Command::SetChannel { name: "Energy".into(), value: 0.2, seconds: 5.0 }).unwrap();
        assert_eq!((ch(&s, "Energy").value, ch(&s, "Energy").glide), (0.2, 0.0), "a new channel starts where it is set");
        s.apply(Command::SaveChannelPreset { name: "Calm".into() }).unwrap();
        s.apply(Command::SetChannel { name: "Energy".into(), value: 0.9, seconds: 2.0 }).unwrap();
        let e = ch(&s, "Energy");
        assert_eq!((e.from, e.value, e.glide), (0.2, 0.9, 2.0), "it glides from its old value");
        s.apply(Command::RecallChannelPreset { name: "Calm".into(), seconds: 4.0 }).unwrap();
        let e = ch(&s, "Energy");
        assert_eq!((e.from, e.value, e.glide), (0.9, 0.2, 4.0));
        s.undo().unwrap();
        assert_eq!(ch(&s, "Energy").value, 0.9, "a recall is one undo step");
        assert!(s.apply(Command::RecallChannelPreset { name: "Nope".into(), seconds: 0.0 }).is_err());
        assert!(s.apply(Command::SetChannel { name: "".into(), value: 1.0, seconds: 0.0 }).is_err());
        s.apply(Command::SetChannel { name: "Wild".into(), value: f64::NAN, seconds: 1e300 }).unwrap();
        s.apply(Command::SetChannel { name: "Wild".into(), value: 1.0, seconds: 1e300 }).unwrap();
        assert!(ch(&s, "Wild").value == 1.0 && ch(&s, "Wild").glide <= MAX_GLIDE);
        s.apply(Command::RemoveChannel { name: "Wild".into() }).unwrap();
        assert!(s.document().extras.channel("Wild").is_none());
        let c: Command = serde_json::from_str(r#"{"cmd":"set_channel","name":"Energy","value":0.5}"#).unwrap();
        assert!(matches!(c, Command::SetChannel { seconds, .. } if seconds == 0.0));
        let l: Link = serde_json::from_str(r#"{"node":1,"key":"freq","source":"channel","channel":"Energy"}"#).unwrap();
        assert_eq!(l.source, LinkSource::Channel { channel: "Energy".into() });
    }

    #[test]
    fn perform_controls_and_app_mode_are_commands_that_check_and_undo() {
        let mut s = Session::new("Set");
        let mut osc = spec("audio.osc", vec![], vec![Port::new("out", DataKind::Audio)]);
        osc.params.insert("freq".into(), 220.0);
        osc.params.insert("gain".into(), 0.5);
        let a = add(&mut s, osc);
        let param = |key: &str| PerformControl { source: PerformSource::Param { node: a, key: key.into() }, label: String::new() };
        s.apply(Command::AddPerformControl { control: param("freq") }).unwrap();
        s.apply(Command::AddPerformControl { control: param("gain") }).unwrap();
        s.apply(Command::AddPerformControl { control: PerformControl { label: "Pitch".into(), ..param("freq") } }).unwrap();
        assert_eq!(s.document().extras.perform.len(), 2, "the same parameter twice is renamed, not doubled");
        assert_eq!(s.document().extras.perform[0].label, "Pitch");
        assert!(s.apply(Command::AddPerformControl { control: param("nope") }).is_err(), "no such parameter");
        let mac = PerformControl { source: PerformSource::Macro { name: "Energy".into() }, label: String::new() };
        assert!(s.apply(Command::AddPerformControl { control: mac.clone() }).is_err(), "no such macro");
        s.apply(Command::SetMacro { name: "Energy".into(), targets: vec![] }).unwrap();
        s.apply(Command::AddPerformControl { control: mac }).unwrap();
        s.apply(Command::MovePerformControl { from: 2, to: 0 }).unwrap();
        assert!(matches!(s.document().extras.perform[0].source, PerformSource::Macro { .. }));
        assert!(s.apply(Command::MovePerformControl { from: 0, to: 9 }).is_err());
        s.apply(Command::RemovePerformControl { index: 0 }).unwrap();
        assert!(s.apply(Command::RemovePerformControl { index: 7 }).is_err());
        assert_eq!(s.document().extras.perform.len(), 2);
        s.apply(Command::SetAppMode { on: true }).unwrap();
        assert!(s.document().extras.app_mode);
        s.undo().unwrap();
        s.undo().unwrap();
        assert!(!s.document().extras.app_mode);
        assert_eq!(s.document().extras.perform.len(), 3, "undo puts the removed control back");
        let c: Command = serde_json::from_str(r#"{"cmd":"add_perform_control","control":{"source":"param","node":1,"key":"freq"}}"#).unwrap();
        assert!(matches!(c, Command::AddPerformControl { .. }));
    }

    #[test]
    fn bookmarks_favourites_and_media_are_commands() {
        let mut s = Session::new("Set");
        s.apply(Command::AddBookmark { bookmark: Bookmark { name: "Drums".into(), pan: [10.0, 20.0] } }).unwrap();
        s.apply(Command::AddBookmark { bookmark: Bookmark { name: "Drums".into(), pan: [1.0, 2.0] } }).unwrap();
        assert_eq!(s.document().extras.bookmarks.len(), 1);
        assert_eq!(s.document().extras.bookmarks[0].pan, [1.0, 2.0]);
        s.apply(Command::ToggleFavourite { kind: "audio.osc".into() }).unwrap();
        assert_eq!(s.document().extras.favourites, vec!["audio.osc".to_string()]);
        s.apply(Command::ToggleFavourite { kind: "audio.osc".into() }).unwrap();
        assert!(s.document().extras.favourites.is_empty());
        s.apply(Command::AddMedia { media: MediaRef { name: "shot".into(), path: "shot/".into(), kind: Default::default() } }).unwrap();
        assert!(s.apply(Command::AddMedia { media: MediaRef { name: "x".into(), path: " ".into(), kind: Default::default() } }).is_err());
        assert!(s.apply(Command::RemoveBookmark { name: "none".into() }).is_err());
        assert!(s.apply(Command::AddBookmark { bookmark: Bookmark { name: "\n".into(), pan: [0.0, 0.0] } }).is_err(), "an empty name is refused");
        for _ in 0..s.history().len() {
            s.undo().unwrap();
        }
        assert_eq!(s.document(), Session::new("Set").document());
    }

    #[test]
    fn extras_survive_a_save_and_load() {
        let dir = std::env::temp_dir().join(format!("weavecraft-extras-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.weave");
        let mut s = Session::new("Set");
        s.apply(Command::AddBookmark { bookmark: Bookmark { name: "A".into(), pan: [3.0, 4.0] } }).unwrap();
        s.save(Some(&p)).unwrap();
        assert_eq!(Session::open(&p).unwrap().document().extras.bookmarks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_read_as_json_lines() {
        let c: Command = serde_json::from_str(r#"{"cmd":"rename","title":"X"}"#).unwrap();
        assert_eq!(c, Command::Rename { title: "X".into() });
        let c: Command = serde_json::from_str(r#"{"cmd":"set_workspace","workspace":"splat"}"#).unwrap();
        assert_eq!(c, Command::SetWorkspace { workspace: Workspace::Splat });
    }
}
