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
use weavecraft_core::{Workspace, clean_name, limits};
use weavecraft_graph::{Document, Edge, GraphError, Node, NodeId, NodeSpec, Transport};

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
}

#[derive(Clone, Debug)]
struct Step {
    label: &'static str,
    redo: Command,
    undo: Inverse,
    /// The node an undone `AddNode` took out. Redo puts this node back with its own id, so later
    /// steps that name the id still find it (running the command again would hand out a new id).
    readd: Option<Node>,
}

/// What an applied command produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Done,
    /// The id of the node an `AddNode` created.
    Node(NodeId),
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error("the document has no file yet: save it with a path")]
    NoPath,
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
            Some(node) => {
                let id = node.id;
                self.doc.graph.insert(node).map(|()| Inverse::RemoveAdded(id)).map_err(EngineError::from)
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
        })
    }

    /// Undoes one step; for an added node, returns the node it took out (see [`Step::readd`]).
    fn revert(&mut self, inv: Inverse) -> Result<Option<Node>, EngineError> {
        let g = &mut self.doc.graph;
        match inv {
            Inverse::RemoveAdded(id) => {
                return Ok(Some(g.remove_node(id)?.node));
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
            Applied::Done => panic!("no id"),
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
    fn commands_read_as_json_lines() {
        let c: Command = serde_json::from_str(r#"{"cmd":"rename","title":"X"}"#).unwrap();
        assert_eq!(c, Command::Rename { title: "X".into() });
        let c: Command = serde_json::from_str(r#"{"cmd":"set_workspace","workspace":"splat"}"#).unwrap();
        assert_eq!(c, Command::SetWorkspace { workspace: Workspace::Splat });
    }
}
