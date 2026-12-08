//! The engine's editing side (layer 3): a [`Session`] owns one document, applies [`Command`]s to
//! it and keeps the undo history. Every change from the GUI, the CLI, scripts and MCP tools goes
//! through [`Session::apply`], so they share one history (docs/SPEC.md §4).
//!
//! The real-time side (the multi-rate scheduler, the audio thread and the GPU pipeline) is roadmap
//! phase 2 and will read snapshots of the document this crate publishes; it never edits.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use weavecraft_core::{DataKind, Workspace, clean_name, limits};
use weavecraft_graph::cues::{MAX_CUES, MAX_FADE, MAX_WATCHPOINTS};
use weavecraft_graph::extras::{
    MAX_BINDS, MAX_BOOKMARKS, MAX_CHANNEL_PRESETS, MAX_CHANNELS, MAX_FAVOURITES, MAX_GLIDE, MAX_LINKS, MAX_MACROS, MAX_MEDIA, MAX_PERFORM, MAX_SNAPSHOTS,
};
use weavecraft_graph::layout::{MAX_GROUPS, next_group_id};
use weavecraft_graph::{AppOutput, Component, ModulePanel, PanelParam};
use weavecraft_graph::{
    Bind, Bookmark, Channel, ChannelPreset, ChannelValue, Cue, DeviceSettings, Document, Edge, Extras, Fade, Graph, GraphError, Group, GroupId, Link,
    LinkSource, Macro, MacroTarget, MediaRef, Node, NodeFrame, NodeId, NodeMove, NodeSpec, ParamValue, PerformControl, PerformSource, Snapshot, Socket,
    Transport, Watchpoint,
};

pub use weavecraft_format::FormatError;
use weavecraft_graph::{ChainEntry, FootageClip};

mod footage;

/// One edit. Each applied command is one undo step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    AddNode {
        node: NodeSpec,
    },
    /// Adds a node and wires one of its ports to a port already in the graph, as one step: what
    /// letting go of a wire on empty canvas and picking a node type does.
    AddWired {
        node: NodeSpec,
        wire: NewWire,
        /// The subgraph the node goes into (the top level when left out); the wire's other end
        /// must be in it too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<NodeId>,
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
    /// Puts a snapshot's values back; with `seconds`, the running graph glides there from where
    /// each parameter was.
    RecallSnapshot {
        name: String,
        #[serde(default)]
        seconds: f64,
    },
    /// Puts `cue` at `index` in the cue list (replacing the cue there), or adds it at the end when
    /// `index` is `None`.
    SetCue {
        #[serde(default)]
        index: Option<usize>,
        cue: Cue,
    },
    RemoveCue {
        index: usize,
    },
    /// Moves the cue at `from` to `to`.
    MoveCue {
        from: usize,
        to: usize,
    },
    /// Goes to the cue at `index`: recalls its snapshot and channel preset over its fade time.
    GoCue {
        index: usize,
    },
    /// Sets the watchpoint on an output (replacing the one there).
    SetWatchpoint {
        watchpoint: Watchpoint,
    },
    RemoveWatchpoint {
        node: NodeId,
        port: u16,
    },
    /// Computes only what is seen (`true`), or every node on every tick.
    SetLazy {
        on: bool,
    },
    /// Puts a component (a saved module) in at `pos`, every node inside it with a fresh id; its
    /// panel comes with it.
    InsertComponent {
        component: Box<Component>,
        #[serde(default)]
        pos: [f32; 2],
    },
    /// Sets the parameters a module's panel shows (empty takes the panel away).
    SetModulePanel {
        node: NodeId,
        params: Vec<PanelParam>,
    },
    /// Sets the outputs the control app shows beside its main picture.
    SetAppOutputs {
        outputs: Vec<AppOutput>,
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
    /// Sets the show's output windows (what each shows, where, and its projection mapping).
    SetOutputs {
        outputs: Vec<weavecraft_graph::Output>,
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
    /// Ties two parameters together both ways (replacing a bind between the same two): setting
    /// either one sets the other, `to = from × scale + offset`.
    SetBind {
        bind: Bind,
    },
    /// Unties two bound parameters (named either way round).
    RemoveBind {
        node: NodeId,
        key: String,
        to_node: NodeId,
        to_key: String,
    },
    /// Binds a channel to a MIDI controller ([MIDI channel 1..=16 or 0 for any, controller
    /// number]), or unbinds it with `None`.
    SetChannelMidi {
        name: String,
        midi: Option<[u8; 2]>,
    },
    /// Moves the Perform panel's control at `from` to `to`.
    MovePerformControl {
        from: usize,
        to: usize,
    },
    /// Replaces the Perform panel's control at `index`: what it moves, its name, its style and,
    /// for a pad, what it moves up and down.
    SetPerformControl {
        index: usize,
        control: PerformControl,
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
        /// The subgraph the copies go into (the top level when left out).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<NodeId>,
        #[serde(default)]
        edges: Vec<Edge>,
        #[serde(default)]
        offset: [f32; 2],
        /// The ids the copies get; filled in by the engine so a redo gives the same ones.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<NodeId>,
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
    /// Adds a node inside subgraph `parent`; its id is unique across the document.
    AddNodeIn {
        parent: NodeId,
        node: NodeSpec,
    },
    /// Renames a node (the name shown on it).
    RenameNode {
        id: NodeId,
        name: String,
    },
    /// Moves `nodes` (all in one graph) into a new subgraph node in their place; wires that
    /// crossed the selection's edge go through new exposed ports. Produces the subgraph's id.
    CollapseToSubgraph {
        nodes: Vec<NodeId>,
        #[serde(default)]
        name: String,
    },
    /// Puts a subgraph's nodes back in its place and joins the wires through its ports.
    ExpandSubgraph {
        id: NodeId,
    },
    /// Adds an exposed input (or, with `output`, an output) to a subgraph, at the end.
    AddSubgraphPort {
        id: NodeId,
        #[serde(default)]
        output: bool,
        #[serde(default)]
        name: String,
        kind: DataKind,
    },
    /// Removes an exposed port of a subgraph and the wires on it, inside and outside.
    RemoveSubgraphPort {
        id: NodeId,
        #[serde(default)]
        output: bool,
        index: u16,
    },
    /// Renames an exposed port of a subgraph.
    RenameSubgraphPort {
        id: NodeId,
        #[serde(default)]
        output: bool,
        index: u16,
        name: String,
    },
    /// Adds a clip to the Track footage bin, or replaces the clip of that name (the caller has
    /// read the footage for its frame count, rate and size).
    AddFootage {
        clip: FootageClip,
    },
    /// Takes a clip out of the footage bin and every chain entry that plays it.
    RemoveFootage {
        name: String,
    },
    /// Moves the bin's clip at `from` to `to`.
    MoveFootage {
        from: usize,
        to: usize,
    },
    /// Sets the camera (0-based) a bin clip was shot with; clips of one camera share a lens.
    SetFootageCamera {
        name: String,
        camera: u32,
    },
    /// Replaces the footage chain: bin clips in order, each with its in and out frames.
    SetFootageChain {
        chain: Vec<ChainEntry>,
    },
    /// Sets several parameters of one node as one step: a corner dragged on the footage moves
    /// its x and y together. At most [`MAX_SET_PARAMS`]; all or none are set.
    SetParams {
        id: NodeId,
        values: Vec<(String, Option<f64>)>,
    },
}

/// Whether a Perform control's (sanitized) target is there: the node and its parameter, or the
/// macro.
fn perform_source_ok(doc: &Document, source: &PerformSource) -> Result<(), EngineError> {
    match source {
        PerformSource::Param { node, key } => {
            let n = doc.graph.node(*node).ok_or(GraphError::Invalid("perform control node"))?;
            if key.is_empty() {
                return Err(EngineError::NoNameGiven);
            }
            if !n.params.contains_key(key) {
                return Err(EngineError::NoName("parameter", key.clone()));
            }
        }
        PerformSource::Macro { name } => {
            if name.is_empty() {
                return Err(EngineError::NoNameGiven);
            }
            if !doc.extras.macros.iter().any(|m| &m.name == name) {
                return Err(EngineError::NoName("macro", name.clone()));
            }
        }
    }
    Ok(())
}

/// The most parameters one [`Command::SetParams`] sets.
pub const MAX_SET_PARAMS: usize = 64;

/// The wire an [`Command::AddWired`] node comes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "side", rename_all = "snake_case")]
pub enum NewWire {
    /// From the existing output `from` into the new node's input `port`.
    FromOutput { from: Socket, port: u16 },
    /// From the new node's output `port` into the existing input `to`; a wire already in that
    /// input is replaced (and comes back on undo).
    ToInput { to: Socket, port: u16 },
}

impl NewWire {
    /// The wire for the new node `id`.
    pub fn edge(self, id: NodeId) -> Edge {
        match self {
            NewWire::FromOutput { from, port } => Edge { from, to: Socket { node: id, port } },
            NewWire::ToInput { to, port } => Edge { from: Socket { node: id, port }, to },
        }
    }
}

impl Command {
    /// The name shown in Edit ▸ Undo and the history panel.
    pub fn label(&self) -> &'static str {
        match self {
            Command::AddNode { .. } => "Add Node",
            Command::AddWired { .. } => "Add Wired Node",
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
            Command::SetCue { index: None, .. } => "Add Cue",
            Command::SetCue { index: Some(_), .. } => "Change Cue",
            Command::RemoveCue { .. } => "Remove Cue",
            Command::MoveCue { .. } => "Move Cue",
            Command::GoCue { .. } => "Go to Cue",
            Command::SetWatchpoint { .. } => "Set Watchpoint",
            Command::RemoveWatchpoint { .. } => "Remove Watchpoint",
            Command::SetLazy { on: true } => "Compute Only What Is Seen",
            Command::SetLazy { on: false } => "Compute Every Node",
            Command::InsertComponent { .. } => "Insert Component",
            Command::SetModulePanel { .. } => "Change Module Panel",
            Command::SetAppOutputs { .. } => "Change Control App Outputs",
            Command::SetMorphCorner { .. } => "Set Morph Corner",
            Command::SetMorphPoint { .. } => "Move Morph Point",
            Command::ToggleFavourite { .. } => "Toggle Favourite",
            Command::AddMedia { .. } => "Add Media",
            Command::RemoveMedia { .. } => "Remove Media",
            Command::SetDevices { .. } => "Change Devices",
            Command::SetOutputs { .. } => "Change Outputs",
            Command::SetLink { .. } => "Link Parameter",
            Command::RemoveLink { .. } => "Unlink Parameter",
            Command::AddPerformControl { .. } => "Add Perform Control",
            Command::RemovePerformControl { .. } => "Remove Perform Control",
            Command::MovePerformControl { .. } => "Move Perform Control",
            Command::SetPerformControl { .. } => "Change Perform Control",
            Command::SetChannel { .. } => "Set Channel",
            Command::SetBind { .. } => "Bind Parameters",
            Command::RemoveBind { .. } => "Unbind Parameters",
            Command::SetChannelMidi { midi: Some(_), .. } => "Link Channel to MIDI",
            Command::SetChannelMidi { midi: None, .. } => "Unlink Channel from MIDI",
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
            Command::AddNodeIn { .. } => "Add Node",
            Command::RenameNode { .. } => "Rename Node",
            Command::CollapseToSubgraph { .. } => "Collapse to Subgraph",
            Command::ExpandSubgraph { .. } => "Expand Subgraph",
            Command::AddSubgraphPort { .. } => "Add Subgraph Port",
            Command::RemoveSubgraphPort { .. } => "Remove Subgraph Port",
            Command::RenameSubgraphPort { .. } => "Rename Subgraph Port",
            Command::AddFootage { .. } => "Add Footage",
            Command::RemoveFootage { .. } => "Remove Footage",
            Command::MoveFootage { .. } => "Move Footage",
            Command::SetFootageCamera { .. } => "Set Footage Camera",
            Command::SetFootageChain { .. } => "Edit Footage Chain",
            Command::SetParams { .. } => "Change Parameters",
        }
    }
}

/// How to take one applied command back.
#[derive(Clone, Debug, PartialEq)]
enum Inverse {
    RemoveAdded(NodeId),
    /// Take out the added node (and its wire), and put back the wire it replaced.
    RemoveWired(NodeId, Option<Edge>),
    /// A removed node, the subgraph it was in, and its wires.
    Restore(Option<NodeId>, Node, Vec<Edge>),
    NodeName(NodeId, String),
    /// The whole graph as it was (a subgraph collapse, expand or port edit).
    Graph(Box<Graph>),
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
    /// The extras as they were and where the group's nodes were.
    GroupMove(Box<Extras>, Vec<NodeMove>),
    /// The graph and the extras as they were.
    GraphExtras(Box<Graph>, Box<Extras>),
}

#[derive(Clone, Debug)]
struct Step {
    label: &'static str,
    redo: Command,
    undo: Inverse,
    /// The node an undone `AddNode` took out, and the subgraph it was in. Redo puts this node back
    /// with its own id, so later steps that name the id still find it (running the command again
    /// would hand out a new id).
    readd: Option<(Option<NodeId>, Node)>,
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
            Some((parent, node)) => {
                let id = node.id;
                match self.doc.graph.insert_in(parent, node) {
                    Err(e) => Err(EngineError::from(e)),
                    Ok(()) => match step.redo {
                        Command::AddWired { wire, .. } => self.wire_new(id, wire),
                        _ => Ok(Inverse::RemoveAdded(id)),
                    },
                }
            }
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
            Command::AddWired { node, wire, parent } => {
                let id = g.add_node_in(parent, node.clone())?;
                let undo = self.wire_new(id, wire)?;
                (Applied::Node(id), undo, Command::AddWired { node, wire, parent })
            }
            Command::RemoveNode { id } => {
                let removed = g.remove_node(id)?;
                (Applied::Done, Inverse::Restore(removed.parent, removed.node, removed.edges), cmd)
            }
            Command::AddNodeIn { parent, node } => {
                let id = g.add_node_in(Some(parent), node.clone())?;
                (Applied::Node(id), Inverse::RemoveAdded(id), Command::AddNodeIn { parent, node })
            }
            Command::RenameNode { id, ref name } => {
                let before = g.rename_node(id, name)?;
                (Applied::Done, Inverse::NodeName(id, before), cmd)
            }
            Command::CollapseToSubgraph { ref nodes, ref name } => {
                let before = Box::new(g.clone());
                let id = g.collapse(nodes, name)?;
                (Applied::Node(id), Inverse::Graph(before), cmd)
            }
            Command::ExpandSubgraph { id } => {
                let before = Box::new(g.clone());
                g.expand(id)?;
                (Applied::Done, Inverse::Graph(before), cmd)
            }
            Command::AddSubgraphPort { id, output, ref name, kind } => {
                let before = Box::new(g.clone());
                g.add_port(id, output, name, kind)?;
                (Applied::Done, Inverse::Graph(before), cmd)
            }
            Command::RemoveSubgraphPort { id, output, index } => {
                let before = Box::new(g.clone());
                g.remove_port(id, output, index)?;
                (Applied::Done, Inverse::Graph(before), cmd)
            }
            Command::RenameSubgraphPort { id, output, index, ref name } => {
                let before = Box::new(g.clone());
                g.rename_port(id, output, index, name)?;
                (Applied::Done, Inverse::Graph(before), cmd)
            }
            Command::Connect { edge } => {
                g.connect(edge)?;
                (Applied::Done, Inverse::Disconnect(edge), cmd)
            }
            Command::Disconnect { edge } => {
                g.disconnect(edge)?;
                (Applied::Done, Inverse::Connect(edge), cmd)
            }
            // a bound parameter moves its partners in the same step
            Command::SetParam { id, ref key, value: Some(v) } if !self.doc.extras.bound(id, &clean_name(key), v).is_empty() => self.run_extras(cmd)?,
            Command::SetParam { id, ref key, value } => {
                let before = g.set_param(id, key, value)?;
                (Applied::Done, Inverse::Param(id, clean_name(key), before), cmd)
            }
            Command::SetParams { id, ref values } => {
                if values.len() > MAX_SET_PARAMS {
                    return Err(EngineError::TooMany("parameters in one step"));
                }
                let mut before: Vec<(NodeId, String, Option<f64>)> = Vec::with_capacity(values.len());
                for (key, value) in values {
                    match g.set_param(id, key, *value) {
                        Ok(old) => before.push((id, clean_name(key), old)),
                        Err(e) => {
                            // all or none: what was set is put back
                            for (n, k, v) in before.into_iter().rev() {
                                let _ = g.set_param(n, &k, v);
                            }
                            return Err(e.into());
                        }
                    }
                }
                let extras = Box::new(self.doc.extras.clone());
                (Applied::Done, Inverse::Params(before, extras), cmd)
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
                let before = self.remove_many(ids)?;
                (Applied::Done, Inverse::Graph(before), cmd)
            }
            Command::PasteNodes { nodes, parent, edges, offset, ids } => {
                let before = Box::new(self.doc.graph.clone());
                let ids = self.paste(parent, &nodes, &edges, offset, &ids)?;
                let applied = match ids.first() {
                    Some(&first) => Applied::Nodes { first, count: ids.len() },
                    None => Applied::Done,
                };
                // the redo hands out the same ids, so later steps that name them still find them
                (applied, Inverse::Graph(before), Command::PasteNodes { nodes, parent, edges, offset, ids })
            }
            Command::InsertComponent { ref component, pos } => {
                let c = (**component).clone().checked()?;
                let (graph, extras) = (Box::new(self.doc.graph.clone()), Box::new(self.doc.extras.clone()));
                let (node, map) = self.doc.graph.renumbered(&c.node, pos);
                let id = node.id;
                self.doc.graph.insert(node)?;
                let params: Vec<PanelParam> = c.panel.iter().filter_map(|p| map.get(&p.node).map(|n| PanelParam { node: *n, ..p.clone() })).collect();
                if !params.is_empty() {
                    self.doc.extras.panels.retain(|m| m.node != id);
                    self.doc.extras.panels.push(ModulePanel { node: id, params });
                    self.doc.extras = std::mem::take(&mut self.doc.extras).sanitized();
                }
                (Applied::Node(id), Inverse::GraphExtras(graph, extras), cmd)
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

    /// Takes several nodes out with their wires, at any depth; all or nothing. Returns the graph
    /// as it was, for undo.
    fn remove_many(&mut self, ids: &[NodeId]) -> Result<Box<Graph>, EngineError> {
        let mut unique: Vec<NodeId> = ids.to_vec();
        unique.sort();
        unique.dedup();
        if let Some(id) = unique.iter().find(|id| self.doc.graph.node(**id).is_none()) {
            return Err(GraphError::NoNode(*id).into());
        }
        let before = Box::new(self.doc.graph.clone());
        for id in unique {
            // a node inside a subgraph also being deleted went with it
            if self.doc.graph.node(id).is_none() {
                continue;
            }
            if let Err(e) = self.doc.graph.remove_node(id) {
                self.doc.graph = *before;
                return Err(e.into());
            }
        }
        Ok(before)
    }

    /// Adds copies of `nodes` with the wires between them at the top level (`parent` `None`) or
    /// inside subgraph `parent`; all or nothing. With `ids` (a redo) the copies get those ids, so
    /// later steps that name them still find them. A copied subgraph comes with copies of
    /// everything inside it, under fresh ids handed out after the copies' own, so the copies'
    /// ids follow each other. Returns the ids in the order given.
    fn paste(&mut self, parent: Option<NodeId>, nodes: &[Node], edges: &[Edge], offset: [f32; 2], ids: &[NodeId]) -> Result<Vec<NodeId>, EngineError> {
        use weavecraft_graph::{INPUTS, OUTPUTS, SUBGRAPH};
        if nodes.len() > limits::MAX_NODES {
            return Err(EngineError::TooMany("nodes"));
        }
        if nodes.iter().any(|n| n.kind == INPUTS || n.kind == OUTPUTS) {
            return Err(GraphError::Invalid("a subgraph's inputs and outputs nodes come with it and cannot be copied").into());
        }
        if nodes.iter().any(|n| (n.kind == SUBGRAPH) != n.subgraph.is_some()) {
            return Err(GraphError::Invalid("a subgraph node without its graph").into());
        }
        let before = self.doc.graph.clone();
        let mut made: Vec<(NodeId, NodeId)> = Vec::new();
        let result = (|| -> Result<(), EngineError> {
            for (k, n) in nodes.iter().enumerate() {
                if made.iter().any(|(old, _)| *old == n.id) {
                    return Err(GraphError::Duplicate(n.id).into());
                }
                let pos = [n.pos[0] + offset[0], n.pos[1] + offset[1]];
                let id = match ids.get(k) {
                    Some(&id) => {
                        let copy = Node { id, pos, subgraph: None, ..n.clone() };
                        self.doc.graph.insert_in(parent, copy)?;
                        id
                    }
                    // a subgraph's graph goes in below, once every copy has its id
                    None if n.subgraph.is_some() => {
                        let id = self.doc.graph.alloc();
                        self.doc.graph.insert_in(parent, Node { id, pos, subgraph: None, ..n.clone() })?;
                        id
                    }
                    None => {
                        let spec = NodeSpec {
                            kind: n.kind.clone(),
                            name: n.name.clone(),
                            clock: n.clock,
                            inputs: n.inputs.clone(),
                            outputs: n.outputs.clone(),
                            params: n.params.clone(),
                            pos,
                        };
                        let id = self.doc.graph.add_node_in(parent, spec)?;
                        for (key, v) in &n.texts {
                            self.doc.graph.set_text(id, key, Some(v))?;
                        }
                        self.doc.graph.set_size(id, n.size)?;
                        id
                    }
                };
                made.push((n.id, id));
            }
            for (n, (_, id)) in nodes.iter().zip(&made) {
                let Some(sub) = n.subgraph.as_deref() else { continue };
                let mut copy = self.doc.graph.remove_node(*id)?.node;
                copy.subgraph = Some(Box::new(sub.clone()));
                let copy = self.doc.graph.fresh_inside(copy, parent)?;
                self.doc.graph.insert_in(parent, copy)?;
            }
            let new = |old: NodeId| made.iter().find(|(o, _)| *o == old).map(|(_, n)| *n);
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
        Ok(made.into_iter().map(|(_, n)| n).collect())
    }

    /// Wires the node `id`, just put in the graph, as `wire` says, replacing a wire already in
    /// the input it feeds. When the wire cannot be made the node is taken out again and the graph
    /// is as it was.
    fn wire_new(&mut self, id: NodeId, wire: NewWire) -> Result<Inverse, EngineError> {
        let g = &mut self.doc.graph;
        let edge = wire.edge(id);
        let replaced = match wire {
            NewWire::ToInput { to, .. } => g.parent_of(to.node).and_then(|p| g.scope(p)).and_then(|s| s.edges().iter().find(|e| e.to == to).copied()),
            NewWire::FromOutput { .. } => None,
        };
        if let Some(old) = replaced {
            g.disconnect(old)?;
        }
        if let Err(e) = g.connect(edge) {
            if let Some(old) = replaced {
                let _ = g.connect(old);
            }
            let _ = g.remove_node(id);
            return Err(e.into());
        }
        Ok(Inverse::RemoveWired(id, replaced))
    }

    /// Sets many parameters as one step; nodes that are gone are skipped (a macro may outlive
    /// a node it drove). Returns what they were. A real refusal puts back what was set.
    /// Sets channel `name` to `value`, gliding from its old value over `seconds`.
    fn set_channel(&mut self, name: &str, value: f64, seconds: f64) -> Result<(), EngineError> {
        let value = if value.is_finite() { value.clamp(-1.0e12, 1.0e12) } else { 0.0 };
        let glide = if seconds.is_finite() { seconds.clamp(0.0, MAX_GLIDE) } else { 0.0 };
        let ex = &mut self.doc.extras;
        if let Some(c) = ex.channels.iter_mut().find(|c| c.name == name) {
            *c = Channel { name: c.name.clone(), from: c.value, value, glide, midi: c.midi };
        } else if ex.channels.len() >= MAX_CHANNELS {
            return Err(EngineError::TooMany("channels"));
        } else {
            ex.channels.push(Channel { name: name.to_string(), value, from: value, glide: 0.0, midi: None });
        }
        Ok(())
    }

    /// Recalls snapshot `name`; with `seconds`, each parameter it moves fades there from where it
    /// was. Returns what the parameters were, for undo.
    fn recall(&mut self, name: &str, seconds: f64) -> Result<Vec<(NodeId, String, Option<f64>)>, EngineError> {
        let snap = self.doc.extras.snapshot(name).cloned().ok_or_else(|| EngineError::NoName("snapshot", name.to_string()))?;
        let values: Vec<(NodeId, String, f64)> = snap.values.into_iter().map(|v| (v.node, v.key, v.value)).collect();
        let to: BTreeMap<(NodeId, String), f64> = values.iter().map(|(n, k, v)| ((*n, clean_name(k)), *v)).collect();
        let before = self.set_many(values)?;
        let secs = if seconds.is_finite() { seconds.clamp(0.0, MAX_FADE) } else { 0.0 };
        let fades = &mut self.doc.extras.fades;
        let serial = fades.iter().map(|f| f.serial).max().unwrap_or(0).wrapping_add(1);
        for (node, key, old) in &before {
            fades.retain(|f| !(f.node == *node && f.key == *key));
            let target = to.get(&(*node, key.clone())).copied();
            if let (Some(from), Some(target)) = (old, target)
                && secs > 0.0
                && (from - target).abs() > 1.0e-12
            {
                fades.push(Fade { node: *node, key: key.clone(), from: *from, seconds: secs, serial });
            }
        }
        Ok(before)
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
                let values: Vec<ParamValue> = self
                    .doc
                    .graph
                    .all_nodes()
                    .into_iter()
                    .flat_map(|n| n.params.iter().map(move |(k, v)| ParamValue { node: n.id, key: k.clone(), value: *v }))
                    .collect();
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
            Command::SetParam { id, key, value: Some(v) } => {
                let key = clean_name(key);
                if self.doc.graph.node(*id).is_none() {
                    return Err(GraphError::Invalid("node").into());
                }
                let mut values = vec![(*id, key.clone(), *v)];
                values.extend(self.doc.extras.bound(*id, &key, *v));
                params = Some(self.set_many(values)?);
            }
            Command::SetBind { bind } => {
                let bind = bind.clone().sanitized();
                for (node, key) in [(bind.node, &bind.key), (bind.to_node, &bind.to_key)] {
                    let n = self.doc.graph.node(node).ok_or(GraphError::Invalid("bind node"))?;
                    if key.is_empty() {
                        return Err(EngineError::NoNameGiven);
                    }
                    if !n.params.contains_key(key) {
                        return Err(EngineError::NoName("parameter", key.clone()));
                    }
                }
                if bind.node == bind.to_node && bind.key == bind.to_key {
                    return Err(GraphError::Invalid("bind: a parameter to itself").into());
                }
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.binds.iter_mut().find(|b| b.same_pair(&bind)) {
                    *slot = bind;
                } else if ex.binds.len() >= MAX_BINDS {
                    return Err(EngineError::TooMany("binds"));
                } else {
                    ex.binds.push(bind);
                }
            }
            Command::RemoveBind { node, key, to_node, to_key } => {
                let probe = Bind { node: *node, key: clean_name(key), to_node: *to_node, to_key: clean_name(to_key), scale: 1.0, offset: 0.0 };
                let ex = &mut self.doc.extras;
                let at = ex.binds.iter().position(|b| b.same_pair(&probe)).ok_or(EngineError::NoName("bind", probe.key.clone()))?;
                ex.binds.remove(at);
            }
            Command::SetChannelMidi { name, midi } => {
                let name = named(name)?;
                let c = self.doc.extras.channels.iter_mut().find(|c| c.name == name).ok_or(EngineError::NoName("channel", name))?;
                c.midi = midi.map(|[ch, n]| [ch.min(16), n.min(127)]);
            }
            Command::RecallSnapshot { name, seconds } => {
                let name = named(name)?;
                params = Some(self.recall(&name, *seconds)?);
            }
            Command::SetCue { index, cue } => {
                let cue = cue.clone().sanitized();
                if cue.name.is_empty() {
                    return Err(EngineError::NoNameGiven);
                }
                let ex = &mut self.doc.extras;
                match index {
                    Some(i) => *ex.cues.get_mut(*i).ok_or(GraphError::Invalid("cue index"))? = cue,
                    None if ex.cues.len() >= MAX_CUES => return Err(EngineError::TooMany("cues")),
                    None => ex.cues.push(cue),
                }
            }
            Command::RemoveCue { index } => {
                let ex = &mut self.doc.extras;
                if *index >= ex.cues.len() {
                    return Err(GraphError::Invalid("cue index").into());
                }
                ex.cues.remove(*index);
                ex.cue_at = match ex.cue_at {
                    Some(at) if at == *index => None,
                    Some(at) if at > *index => Some(at - 1),
                    other => other,
                };
            }
            Command::MoveCue { from, to } => {
                let ex = &mut self.doc.extras;
                let n = ex.cues.len();
                if *from >= n || *to >= n {
                    return Err(GraphError::Invalid("cue index").into());
                }
                let c = ex.cues.remove(*from);
                ex.cues.insert(*to, c);
            }
            Command::SetWatchpoint { watchpoint } => {
                let w = *watchpoint;
                let n = self.doc.graph.node(w.node).ok_or(GraphError::Invalid("watchpoint node"))?;
                if usize::from(w.port) >= n.outputs.len() {
                    return Err(GraphError::Invalid("watchpoint output").into());
                }
                let ex = &mut self.doc.extras;
                if let Some(slot) = ex.watchpoints.iter_mut().find(|x| x.node == w.node && x.port == w.port) {
                    *slot = w;
                } else if ex.watchpoints.len() >= MAX_WATCHPOINTS {
                    return Err(EngineError::TooMany("watchpoints"));
                } else {
                    ex.watchpoints.push(w);
                }
            }
            Command::RemoveWatchpoint { node, port } => {
                let ex = &mut self.doc.extras;
                let at = ex.watchpoints.iter().position(|x| x.node == *node && x.port == *port).ok_or(EngineError::NoName("watchpoint", node.to_string()))?;
                ex.watchpoints.remove(at);
            }
            Command::SetLazy { on } => self.doc.extras.lazy = *on,
            Command::SetAppOutputs { outputs } => {
                for o in outputs {
                    let n = self.doc.graph.node(o.node).ok_or(GraphError::Invalid("app output node"))?;
                    if usize::from(o.port) >= n.outputs.len() {
                        return Err(GraphError::Invalid("app output port").into());
                    }
                }
                self.doc.extras.app_outputs = outputs.clone();
            }
            Command::SetModulePanel { node, params } => {
                let n = self.doc.graph.node(*node).ok_or(GraphError::Invalid("module node"))?;
                let inner = n.subgraph.as_ref().ok_or(GraphError::Invalid("a module panel belongs to a subgraph node"))?;
                let params = weavecraft_graph::component::sanitized_params(params.clone());
                if let Some(p) = params.iter().find(|p| inner.graph.node(p.node).is_none()) {
                    return Err(EngineError::NoName("parameter inside the module", p.key.clone()));
                }
                let ex = &mut self.doc.extras;
                ex.panels.retain(|m| m.node != *node);
                if !params.is_empty() {
                    if ex.panels.len() >= weavecraft_graph::component::MAX_PANELS {
                        return Err(EngineError::TooMany("module panels"));
                    }
                    ex.panels.push(ModulePanel { node: *node, params });
                }
            }
            Command::GoCue { index } => {
                let cue = self.doc.extras.cues.get(*index).cloned().ok_or(GraphError::Invalid("cue index"))?;
                if let Some(p) = &cue.channels {
                    let p = self.doc.extras.channel_presets.iter().find(|x| x.name == *p).cloned().ok_or(EngineError::NoName("channel preset", p.clone()))?;
                    for v in &p.values {
                        self.set_channel(&v.name, v.value, cue.fade)?;
                    }
                }
                params = match &cue.snapshot {
                    Some(name) => Some(self.recall(name, cue.fade)?),
                    None => Some(Vec::new()),
                };
                self.doc.extras.cue_at = Some(*index);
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
            Command::SetOutputs { outputs } => {
                if outputs.len() > weavecraft_graph::outputs::MAX_OUTPUTS {
                    return Err(EngineError::TooMany("outputs"));
                }
                self.doc.extras.outputs = outputs.clone();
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
            Command::SetPerformControl { index, control } => {
                if *index >= self.doc.extras.perform.len() {
                    return Err(GraphError::Invalid("perform control index").into());
                }
                let control = control.clone().sanitized();
                perform_source_ok(&self.doc, &control.source)?;
                if let Some(y) = &control.y {
                    perform_source_ok(&self.doc, y)?;
                }
                let ex = &mut self.doc.extras;
                if ex.perform.iter().enumerate().any(|(k, c)| k != *index && c.source == control.source) {
                    return Err(GraphError::Invalid("another perform control moves the same target").into());
                }
                if let Some(slot) = ex.perform.get_mut(*index) {
                    *slot = control;
                }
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
            other => footage::run(&mut self.doc.extras.footage, other)?,
        }
        self.doc.extras = std::mem::take(&mut self.doc.extras).sanitized();
        let inv = match params {
            Some(p) => Inverse::Params(p, old),
            None => Inverse::Extras(old),
        };
        Ok((applied, inv, cmd))
    }

    /// Undoes one step; for an added node, returns the node it took out (see [`Step::readd`]).
    fn revert(&mut self, inv: Inverse) -> Result<Option<(Option<NodeId>, Node)>, EngineError> {
        let g = &mut self.doc.graph;
        match inv {
            Inverse::RemoveAdded(id) => {
                let r = g.remove_node(id)?;
                return Ok(Some((r.parent, r.node)));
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
            Inverse::RemoveWired(id, replaced) => {
                let r = g.remove_node(id)?;
                if let Some(old) = replaced {
                    g.connect(old)?;
                }
                return Ok(Some((r.parent, r.node)));
            }
            Inverse::NodeName(id, name) => {
                g.rename_node(id, &name)?;
            }
            Inverse::Graph(before) => *g = *before,
            Inverse::Restore(parent, node, edges) => {
                g.insert_in(parent, node)?;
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
            Inverse::GraphExtras(graph, extras) => {
                self.doc.graph = *graph;
                self.doc.extras = *extras;
            }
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
    use weavecraft_graph::extras::PerformStyle;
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
            Command::PasteNodes { nodes: copied, parent: None, edges: vec![edge], offset: [24.0, 24.0], ids: vec![] },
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
        assert!(
            s.apply(Command::PasteNodes { nodes: vec![twin.clone()], parent: None, edges: vec![bad_wire], offset: [0.0, 0.0], ids: vec![] }).is_err(),
            "a self loop is refused"
        );
        twin.size = Some([f32::NAN, -1.0]);
        assert!(
            s.apply(Command::PasteNodes { nodes: vec![twin.clone(), twin], parent: None, edges: vec![], offset: [0.0, 0.0], ids: vec![] }).is_err(),
            "one id twice is refused"
        );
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
    fn a_wired_add_is_one_step_that_replaces_and_restores_the_old_wire() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.out", vec![Port::new("in", DataKind::Control)], vec![]));
        let old = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } };
        s.apply(Command::Connect { edge: old }).unwrap();
        let steps = s.history().len();
        // a new node feeding b's input takes the place of a's wire
        let node = spec("live.mid", vec![Port::new("in", DataKind::Control)], vec![Port::new("out", DataKind::Control)]);
        let wire = NewWire::ToInput { to: Socket { node: b, port: 0 }, port: 0 };
        let Applied::Node(c) = s.apply(Command::AddWired { node, wire, parent: None }).unwrap() else { panic!("no id") };
        assert_eq!(s.history().len(), steps + 1, "one undo step");
        assert_eq!(s.document().graph.edges(), &[wire.edge(c)]);
        s.undo().unwrap();
        assert!(s.document().graph.node(c).is_none());
        assert_eq!(s.document().graph.edges(), &[old], "the replaced wire is back");
        s.redo().unwrap();
        assert_eq!(s.document().graph.edges(), &[wire.edge(c)], "redo keeps the id and the wire");
        // a wire that cannot be made leaves no node behind
        let (nodes, edges) = (s.document().graph.node_count(), s.document().graph.edges().to_vec());
        let bad = NewWire::FromOutput { from: Socket { node: a, port: 0 }, port: 3 };
        assert!(s.apply(Command::AddWired { node: spec("live.x", vec![], vec![]), wire: bad, parent: None }).is_err());
        assert_eq!((s.document().graph.node_count(), s.document().graph.edges().to_vec()), (nodes, edges));
    }

    #[test]
    fn refused_commands_change_nothing() {
        let mut s = Session::new("Set");
        let before = s.document().clone();
        assert!(s.apply(Command::RemoveNode { id: NodeId(7) }).is_err());
        assert!(s.apply(Command::SetParam { id: NodeId(7), key: "x".into(), value: Some(1.0) }).is_err());
        let many = (0..=MAX_SET_PARAMS).map(|k| (format!("p{k}"), Some(1.0))).collect();
        assert!(s.apply(Command::SetParams { id: NodeId(7), values: many }).is_err());
        assert_eq!(s.document(), &before);
        assert!(!s.can_undo());
        assert!(matches!(s.undo(), Err(EngineError::NothingToUndo)));
    }

    #[test]
    fn set_params_is_one_step_and_all_or_none() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("track.plane", vec![], vec![]));
        let steps = s.history().len();
        let values = vec![("x0".to_string(), Some(0.1)), ("y0".to_string(), Some(0.2))];
        s.apply(Command::SetParams { id: a, values }).unwrap();
        assert_eq!(s.history().len(), steps + 1, "one undo step");
        let get = |s: &Session, k: &str| s.document().graph.node(a).and_then(|n| n.params.get(k).copied());
        assert_eq!((get(&s, "x0"), get(&s, "y0")), (Some(0.1), Some(0.2)));
        s.undo().unwrap();
        assert_eq!((get(&s, "x0"), get(&s, "y0")), (None, None), "both come back at once");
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
    fn a_component_goes_in_with_fresh_ids_and_its_panel_and_comes_out_in_one_undo_step() {
        let mut s = Session::new("Lib");
        let mut lfo = spec("control.lfo", vec![], vec![Port::new("out", DataKind::Control)]);
        lfo.params.insert("rate".into(), 2.0);
        let a = add(&mut s, lfo);
        let m = match s.apply(Command::CollapseToSubgraph { nodes: vec![a], name: "Wobble".into() }).unwrap() {
            Applied::Node(id) => id,
            other => panic!("{other:?}"),
        };
        s.apply(Command::SetModulePanel { node: m, params: vec![PanelParam { node: a, key: "rate".into(), label: "Speed".into() }] }).unwrap();
        assert!(s.apply(Command::SetModulePanel { node: a, params: vec![] }).is_err(), "only a module has a panel");
        let node = s.document().graph.node(m).cloned().unwrap();
        let panel = s.document().extras.panels[0].params.clone();
        let c = Component { name: "Wobble".into(), about: String::new(), node, panel };
        let before = s.document().graph.total_nodes();
        let id = match s.apply(Command::InsertComponent { component: Box::new(c.clone()), pos: [300.0, 0.0] }).unwrap() {
            Applied::Node(id) => id,
            other => panic!("{other:?}"),
        };
        assert_ne!(id, m);
        assert_eq!(s.document().graph.total_nodes(), before * 2, "a whole second copy");
        let p = s.document().extras.panels.iter().find(|p| p.node == id).cloned().expect("the copy's panel");
        assert!(p.params[0].node != a && s.document().graph.node(p.params[0].node).is_some(), "its panel names the copy's own node");
        s.undo().unwrap();
        assert_eq!(s.document().graph.total_nodes(), before);
        assert_eq!(s.document().extras.panels.len(), 1);
        let json = serde_json::to_string(&Command::InsertComponent { component: Box::new(c), pos: [0.0, 0.0] }).unwrap();
        assert!(serde_json::from_str::<Command>(&json).is_ok(), "the command travels as JSON");
    }

    #[test]
    fn the_control_app_outputs_are_checked_saved_and_undone() {
        let mut s = Session::new("App");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        s.apply(Command::SetAppOutputs { outputs: vec![AppOutput { node: a, port: 0 }, AppOutput { node: a, port: 0 }] }).unwrap();
        assert_eq!(s.document().extras.app_outputs.len(), 1, "each output once");
        assert!(s.apply(Command::SetAppOutputs { outputs: vec![AppOutput { node: a, port: 4 }] }).is_err());
        s.undo().unwrap();
        assert!(s.document().extras.app_outputs.is_empty());
    }

    #[test]
    fn watchpoints_and_lazy_evaluation_are_saved_one_undo_step_each() {
        let mut s = Session::new("Debug");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let w = Watchpoint { node: a, port: 0, limit: 0.5, above: true };
        s.apply(Command::SetWatchpoint { watchpoint: w }).unwrap();
        s.apply(Command::SetWatchpoint { watchpoint: Watchpoint { limit: f64::NAN, ..w } }).unwrap();
        assert_eq!(s.document().extras.watchpoints.len(), 1, "one per output");
        assert_eq!(s.document().extras.watchpoints[0].limit, 0.0, "a limit that is not a number is held");
        assert!(s.apply(Command::SetWatchpoint { watchpoint: Watchpoint { port: 3, ..w } }).is_err(), "no such output");
        s.apply(Command::SetLazy { on: true }).unwrap();
        let saved: Document = serde_json::from_str(&serde_json::to_string(s.document()).unwrap()).unwrap();
        assert!(saved.extras.lazy && saved.extras.watchpoints.len() == 1, "both are saved");
        s.undo().unwrap();
        assert!(!s.document().extras.lazy);
        s.apply(Command::RemoveWatchpoint { node: a, port: 0 }).unwrap();
        assert!(s.apply(Command::RemoveWatchpoint { node: a, port: 0 }).is_err());
    }

    #[test]
    fn a_recall_with_a_fade_leaves_a_glide_and_cues_go_in_order() {
        let mut s = Session::new("Show");
        let a = add(&mut s, spec("live.lfo", vec![], vec![]));
        s.apply(Command::SetParam { id: a, key: "rate".into(), value: Some(1.0) }).unwrap();
        s.apply(Command::SaveSnapshot { name: "calm".into() }).unwrap();
        s.apply(Command::SetChannel { name: "Energy".into(), value: 0.1, seconds: 0.0 }).unwrap();
        s.apply(Command::SaveChannelPreset { name: "low".into() }).unwrap();
        s.apply(Command::SetParam { id: a, key: "rate".into(), value: Some(9.0) }).unwrap();
        s.apply(Command::SaveSnapshot { name: "wild".into() }).unwrap();
        s.apply(Command::RecallSnapshot { name: "calm".into(), seconds: 4.0 }).unwrap();
        let fades = s.document().extras.fades.clone();
        assert_eq!(fades, vec![Fade { node: a, key: "rate".into(), from: 9.0, seconds: 4.0, serial: 1 }], "it glides from where it was");
        s.undo().unwrap();
        assert!(s.document().extras.fades.is_empty(), "undo takes the glide back with the values");
        // the cue list
        s.apply(Command::SetCue {
            index: None,
            cue: Cue { name: "Open".into(), snapshot: Some("calm".into()), channels: Some("low".into()), fade: 2.0, follow: None },
        })
        .unwrap();
        s.apply(Command::SetCue { index: None, cue: Cue { name: "Drop".into(), snapshot: Some("wild".into()), ..Cue::default() } }).unwrap();
        assert!(s.apply(Command::SetCue { index: Some(5), cue: Cue { name: "x".into(), ..Cue::default() } }).is_err());
        s.apply(Command::GoCue { index: 0 }).unwrap();
        let doc = s.document();
        assert_eq!(doc.graph.node(a).and_then(|n| n.params.get("rate").copied()), Some(1.0));
        assert_eq!(doc.extras.cue_at, Some(0));
        assert_eq!(doc.extras.channel("Energy").map(|c| (c.value, c.glide)), Some((0.1, 2.0)), "the channel preset glides over the cue's fade");
        assert!(!doc.extras.fades.is_empty());
        s.apply(Command::MoveCue { from: 1, to: 0 }).unwrap();
        assert_eq!(s.document().extras.cues.first().map(|c| c.name.as_str()), Some("Drop"));
        s.apply(Command::RemoveCue { index: 0 }).unwrap();
        assert_eq!(s.document().extras.cues.len(), 1);
        s.apply(Command::SetCue { index: Some(0), cue: Cue { name: "Gone".into(), snapshot: Some("nope".into()), ..Cue::default() } }).unwrap();
        assert!(s.apply(Command::GoCue { index: 0 }).is_err(), "a cue whose snapshot is gone says so");
        assert!(s.apply(Command::GoCue { index: 9 }).is_err());
        let c: Command = serde_json::from_str(r#"{"cmd":"recall_snapshot","name":"calm"}"#).unwrap();
        assert!(matches!(c, Command::RecallSnapshot { seconds, .. } if seconds == 0.0));
        let saved = serde_json::to_string(s.document()).unwrap();
        assert!(!saved.contains("\"fades\""), "glides are show state, not saved");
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
        s.apply(Command::RecallSnapshot { name: "low".into(), seconds: 0.0 }).unwrap();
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
    fn outputs_are_one_undo_step_held_to_their_bounds() {
        let mut s = Session::new("Show");
        let mut out = weavecraft_graph::Output::new("Left", 1);
        out.mapping.edges = [0.0, 9.0, 0.0, 0.0];
        s.apply(Command::SetOutputs { outputs: vec![out.clone(), out] }).unwrap();
        let got = &s.document().extras.outputs;
        assert_eq!(got.len(), 2);
        assert_ne!(got[0].name, got[1].name, "names stay unique");
        assert!(got[0].mapping.edges[1] <= 0.5);
        s.undo().unwrap();
        assert!(s.document().extras.outputs.is_empty());
        let many = vec![weavecraft_graph::Output::new("X", 0); 100];
        assert!(s.apply(Command::SetOutputs { outputs: many }).is_err());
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
    fn a_bound_parameter_moves_its_partner_in_one_undo_step() {
        let mut s = Session::new("Set");
        let mut osc = spec("audio.osc", vec![], vec![Port::new("out", DataKind::Audio)]);
        osc.params.insert("freq".into(), 220.0);
        let a = add(&mut s, osc.clone());
        let b = add(&mut s, osc);
        let bind = Bind { node: a, key: "freq".into(), to_node: b, to_key: "freq".into(), scale: 2.0, offset: 0.0 };
        s.apply(Command::SetBind { bind: bind.clone() }).unwrap();
        s.apply(Command::SetParam { id: b, key: "freq".into(), value: Some(880.0) }).unwrap();
        let p = |s: &Session, id: NodeId| s.document().graph.node(id).and_then(|n| n.params.get("freq").copied()).unwrap();
        assert_eq!((p(&s, a), p(&s, b)), (440.0, 880.0), "setting either end moves the other");
        s.undo().unwrap();
        assert_eq!((p(&s, a), p(&s, b)), (220.0, 220.0), "both come back in one step");
        assert!(s.apply(Command::SetBind { bind: Bind { to_node: a, ..bind.clone() } }).is_err(), "not to itself");
        assert!(s.apply(Command::SetBind { bind: Bind { to_key: "nope".into(), ..bind.clone() } }).is_err());
        s.apply(Command::RemoveBind { node: b, key: "freq".into(), to_node: a, to_key: "freq".into() }).unwrap();
        s.apply(Command::SetParam { id: a, key: "freq".into(), value: Some(100.0) }).unwrap();
        assert_eq!(p(&s, b), 220.0, "unbound, it stays");
        assert!(s.apply(Command::SetParam { id: NodeId(77), key: "freq".into(), value: Some(1.0) }).is_err());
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
        s.apply(Command::SetChannelMidi { name: "Energy".into(), midi: Some([99, 200]) }).unwrap();
        assert_eq!(ch(&s, "Energy").midi, Some([16, 127]), "held to MIDI's ranges");
        assert!(s.apply(Command::SetChannelMidi { name: "Nope".into(), midi: None }).is_err());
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
        let param =
            |key: &str| PerformControl { source: PerformSource::Param { node: a, key: key.into() }, label: String::new(), style: PerformStyle::Fader, y: None };
        s.apply(Command::AddPerformControl { control: param("freq") }).unwrap();
        s.apply(Command::AddPerformControl { control: param("gain") }).unwrap();
        s.apply(Command::AddPerformControl { control: PerformControl { label: "Pitch".into(), ..param("freq") } }).unwrap();
        assert_eq!(s.document().extras.perform.len(), 2, "the same parameter twice is renamed, not doubled");
        assert_eq!(s.document().extras.perform[0].label, "Pitch");
        assert!(s.apply(Command::AddPerformControl { control: param("nope") }).is_err(), "no such parameter");
        let mac = PerformControl { source: PerformSource::Macro { name: "Energy".into() }, label: String::new(), style: PerformStyle::Fader, y: None };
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
    fn a_perform_control_changes_style_as_one_checked_step_and_round_trips() {
        let mut s = Session::new("Set");
        let mut osc = spec("audio.osc", vec![], vec![Port::new("out", DataKind::Audio)]);
        osc.params.insert("freq".into(), 220.0);
        osc.params.insert("gain".into(), 0.5);
        let a = add(&mut s, osc);
        let param = |key: &str| PerformSource::Param { node: a, key: key.into() };
        let plain = PerformControl { source: param("freq"), label: String::new(), style: PerformStyle::Fader, y: None };
        s.apply(Command::AddPerformControl { control: plain.clone() }).unwrap();
        s.apply(Command::AddPerformControl { control: PerformControl { source: param("gain"), ..plain.clone() } }).unwrap();
        let before = serde_json::to_string(s.document()).unwrap();
        let controls = serde_json::to_string(&s.document().extras.perform).unwrap();
        assert!(!controls.contains("style") && !controls.contains("\"y\""), "default controls are saved as before: {controls}");
        let pad = PerformControl { style: PerformStyle::Pad, y: Some(param("gain")), ..plain.clone() };
        s.apply(Command::SetPerformControl { index: 0, control: pad.clone() }).unwrap();
        assert_eq!(s.document().extras.perform[0], pad);
        assert!(s.apply(Command::SetPerformControl { index: 5, control: pad.clone() }).is_err(), "no control there");
        let bad_y = PerformControl { y: Some(param("nope")), ..pad.clone() };
        assert!(s.apply(Command::SetPerformControl { index: 0, control: bad_y }).is_err(), "no such Y parameter");
        let twin = PerformControl { source: param("gain"), ..pad.clone() };
        assert!(s.apply(Command::SetPerformControl { index: 0, control: twin }).is_err(), "the other control already moves gain");
        assert_eq!(s.document().extras.perform[0], pad, "a refused change leaves the control as it was");
        // a styled document reads back the same; a document from before styles reads as faders
        let saved: Document = serde_json::from_str(&serde_json::to_string(s.document()).unwrap()).unwrap();
        assert_eq!(saved.extras.perform, s.document().extras.perform);
        s.undo().unwrap();
        assert_eq!(s.document().extras.perform[0].style, PerformStyle::Fader, "the change is one undo step");
        let old: Document = serde_json::from_str(&before).unwrap();
        assert!(old.extras.perform.iter().all(|c| c.style == PerformStyle::Fader && c.y.is_none()));
        let c: Command = serde_json::from_str(r#"{"cmd":"set_perform_control","index":0,"control":{"source":"macro","name":"E","style":"toggle"}}"#).unwrap();
        assert!(matches!(c, Command::SetPerformControl { control: PerformControl { style: PerformStyle::Toggle, .. }, .. }));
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
        let c: Command = serde_json::from_str(r#"{"cmd":"collapse_to_subgraph","nodes":[1,2]}"#).unwrap();
        assert_eq!(c, Command::CollapseToSubgraph { nodes: vec![NodeId(1), NodeId(2)], name: String::new() });
    }

    fn sub_node(s: &Session, id: NodeId) -> &weavecraft_graph::Subgraph {
        s.document().graph.node(id).and_then(|n| n.subgraph.as_deref()).unwrap()
    }

    #[test]
    fn subgraph_commands_are_one_step_each_and_undo_exactly() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![Port::new("out", DataKind::Control)]));
        let c = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![]));
        s.apply(Command::Connect { edge: Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } } }).unwrap();
        s.apply(Command::Connect { edge: Edge { from: Socket { node: b, port: 0 }, to: Socket { node: c, port: 0 } } }).unwrap();
        s.apply(Command::SetParam { id: b, key: "gain".into(), value: Some(0.5) }).unwrap();
        let mut states = vec![s.document().clone()];
        let steps = s.history().len();
        let Applied::Node(sg) = s.apply(Command::CollapseToSubgraph { nodes: vec![b], name: "Voice".into() }).unwrap() else { panic!("no id") };
        states.push(s.document().clone());
        let cmds = vec![
            Command::RenameNode { id: sg, name: "Lead".into() },
            Command::AddSubgraphPort { id: sg, output: true, name: "spare".into(), kind: DataKind::Audio },
            Command::RenameSubgraphPort { id: sg, output: false, index: 0, name: "rate".into() },
            Command::SetParam { id: b, key: "gain".into(), value: Some(0.25) },
            Command::RemoveSubgraphPort { id: sg, output: true, index: 1 },
            Command::ExpandSubgraph { id: sg },
        ];
        for cmd in cmds {
            s.apply(cmd).unwrap();
            states.push(s.document().clone());
        }
        assert_eq!(s.history().len(), steps + 7, "one step each");
        assert_eq!(s.document().graph.node(b).map(|n| n.params.get("gain").copied()), Some(Some(0.25)), "an edit inside reached the node by its id");
        for want in states.iter().rev().skip(1) {
            s.undo().unwrap();
            assert_eq!(s.document(), want);
        }
        for want in states.iter().skip(1) {
            s.redo().unwrap();
            assert_eq!(s.document(), want);
        }
        // a node added inside: undo takes it out, redo puts it back inside with its own id (ids
        // are never reused, so the document's next id stays past it either way)
        s.undo().unwrap();
        let Applied::Node(added) =
            s.apply(Command::AddNodeIn { parent: sg, node: spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]) }).unwrap()
        else {
            panic!("no id")
        };
        assert_eq!(s.document().graph.parent_of(added), Some(Some(sg)));
        s.undo().unwrap();
        assert!(s.document().graph.node(added).is_none());
        s.redo().unwrap();
        assert_eq!(s.document().graph.parent_of(added), Some(Some(sg)));
        assert_eq!(sub_node(&s, sg).graph.node(added).map(|n| n.id), Some(added));
        let Applied::Node(next) = s.apply(Command::AddNodeIn { parent: sg, node: spec("live.lfo", vec![], vec![]) }).unwrap() else { panic!("no id") };
        assert!(next.0 > added.0);
        assert!(s.apply(Command::AddNodeIn { parent: b, node: spec("live.lfo", vec![], vec![]) }).is_err(), "b is not a subgraph");
    }

    #[test]
    fn a_pasted_subgraph_gets_fresh_ids_inside_and_pastes_land_in_their_subgraph() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.gain", vec![Port::new("in", DataKind::Control)], vec![Port::new("out", DataKind::Control)]));
        s.apply(Command::Connect { edge: Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } } }).unwrap();
        let Applied::Node(sg) = s.apply(Command::CollapseToSubgraph { nodes: vec![a, b], name: String::new() }).unwrap() else { panic!("no id") };
        let Applied::Node(nested) = s.apply(Command::CollapseToSubgraph { nodes: vec![b], name: String::new() }).unwrap() else { panic!("no id") };
        let original = s.document().graph.node(sg).cloned().unwrap();
        let work = s.document().graph.flattened().nodes.len();
        let paste = |parent| Command::PasteNodes { nodes: vec![original.clone()], parent, edges: vec![], offset: [40.0, 0.0], ids: vec![] };
        let Applied::Nodes { first: copy, count: 1 } = s.apply(paste(None)).unwrap() else { panic!("one copy") };
        let ids = |s: &Session| s.document().graph.all_nodes().iter().map(|n| n.id).collect::<Vec<_>>();
        let all = ids(&s);
        let unique: std::collections::BTreeSet<NodeId> = all.iter().copied().collect();
        assert_eq!(unique.len(), all.len(), "no id is used twice at any depth");
        assert_eq!(s.document().graph.flattened().nodes.len(), work * 2, "the copy runs beside the original");
        assert_eq!(s.document().graph.flattened().edges.len(), 2, "with its own inside wire");
        assert!(s.document().graph.scope(Some(copy)).is_some_and(|g| g.nodes().any(|n| n.subgraph.is_some())), "the nested subgraph came along");
        // redo gives the copy and everything inside it the same ids
        let after = s.document().clone();
        s.undo().unwrap();
        s.redo().unwrap();
        assert_eq!(s.document(), &after);
        // a paste into a subgraph lands there, a copied subgraph included
        let Applied::Nodes { first: inner, .. } = s.apply(paste(Some(nested))).unwrap() else { panic!("one copy") };
        assert_eq!(s.document().graph.parent_of(inner), Some(Some(nested)));
        // the port nodes are not copied on their own, and a subgraph node must bring its graph
        let pin = sub_node(&s, sg).inputs;
        let port = s.document().graph.node(pin).cloned().unwrap();
        let before = s.document().clone();
        assert!(s.apply(Command::PasteNodes { nodes: vec![port], parent: None, edges: vec![], offset: [0.0, 0.0], ids: vec![] }).is_err());
        let hollow = Node { subgraph: None, ..original.clone() };
        assert!(s.apply(Command::PasteNodes { nodes: vec![hollow], parent: None, edges: vec![], offset: [0.0, 0.0], ids: vec![] }).is_err());
        assert_eq!(s.document(), &before, "refused pastes change nothing");
        // a wired node added inside wires to a node there, replacing that input's wire
        let wire = NewWire::ToInput { to: Socket { node: b, port: 0 }, port: 0 };
        let node = spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]);
        let Applied::Node(c) = s.apply(Command::AddWired { node, wire, parent: Some(nested) }).unwrap() else { panic!("no id") };
        assert_eq!(s.document().graph.parent_of(c), Some(Some(nested)));
        let feeds_b: Vec<Edge> = s.document().graph.scope(Some(nested)).unwrap().edges().iter().filter(|e| e.to.node == b).copied().collect();
        assert_eq!(feeds_b.iter().map(|e| e.from.node).collect::<Vec<_>>(), vec![c], "the old wire into b was replaced");
        s.undo().unwrap();
        // ids are never handed out twice, so only the id counters may differ after the undo
        let (now, was) = (s.document().graph.flattened(), before.graph.flattened());
        assert_eq!(now.nodes, was.nodes, "the added node is gone");
        assert_eq!(now.edges, was.edges, "and the old wire into b is back");
    }

    #[test]
    fn deleting_inside_a_subgraph_undoes_into_it_and_links_follow_a_collapse() {
        let mut s = Session::new("Set");
        let a = add(&mut s, spec("live.lfo", vec![], vec![Port::new("out", DataKind::Control)]));
        let b = add(&mut s, spec("live.gain", vec![], vec![]));
        s.apply(Command::SetParam { id: b, key: "gain".into(), value: Some(0.5) }).unwrap();
        s.apply(Command::SetLink { link: Link { node: b, key: "gain".into(), source: LinkSource::Node { node: a, port: 0 }, depth: 1.0, replace: true } })
            .unwrap();
        let Applied::Node(sg) = s.apply(Command::CollapseToSubgraph { nodes: vec![a, b], name: String::new() }).unwrap() else { panic!("no id") };
        // the link names ids that still exist, so a new link to them is still accepted
        s.apply(Command::SetLink { link: Link { node: b, key: "gain".into(), source: LinkSource::Node { node: a, port: 0 }, depth: 0.5, replace: true } })
            .unwrap();
        s.apply(Command::SaveSnapshot { name: "inside".into() }).unwrap();
        assert!(s.document().extras.snapshot("inside").unwrap().values.iter().any(|v| v.node == b), "snapshots reach inside subgraphs");
        let before = s.document().clone();
        s.apply(Command::RemoveNode { id: a }).unwrap();
        assert_eq!(s.document().graph.parent_of(b), Some(Some(sg)));
        s.undo().unwrap();
        assert_eq!(s.document(), &before);
        let pin = sub_node(&s, sg).inputs;
        assert!(s.apply(Command::RemoveNode { id: pin }).is_err(), "the port nodes stay");
        assert!(s.apply(Command::CollapseToSubgraph { nodes: vec![], name: String::new() }).is_err());
        assert_eq!(s.document(), &before, "refused commands change nothing");
    }
}
