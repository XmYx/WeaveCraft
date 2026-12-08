//! The WeaveCraft document model (layer 1): one [`Document`] holds one typed node [`Graph`]
//! shared by every workspace, plus the transport settings. Plain data, no I/O and no UI.
//!
//! Every edit is a method that checks its input and returns an error instead of leaving the graph
//! half changed; the engine's commands are built on them, so undo can always put back exactly
//! what an edit removed.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use weavecraft_core::{Clock, DataKind, Workspace, clean_name, clean_text, limits};

pub mod component;
pub mod cues;
pub mod extras;
pub mod footage;
pub mod layout;
pub mod outputs;
pub mod subgraph;
pub use component::{Component, ModulePanel, PanelParam};
pub use cues::{AppOutput, Cue, Fade, Watchpoint};
pub use extras::{
    BAND_HZ, BANDS, Bind, Bookmark, CameraSetting, Channel, ChannelPreset, ChannelValue, DeviceSettings, Extras, HandsProfile, HandsSetting, Link, LinkSource,
    Macro, MacroTarget, MediaKind, MediaRef, Morph, ParamValue, PerformControl, PerformSource, Snapshot, Wave,
};
pub use footage::{ChainEntry, ClipKind, Footage, FootageClip, Segment};
pub use layout::{Group, GroupId, NodeFrame, NodeMove};
pub use outputs::{Mapping, Mask, MaskShape, Output, OutputSource};
pub use subgraph::{Flat, INPUTS, OUTPUTS, SUBGRAPH, Subgraph};

/// A node's id, unique within its graph and never reused while the graph lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

/// Read from a number, or from the digits of one: a map keyed by node id (a subgraph's nodes)
/// reaches it as text when it travels inside a tagged command.
impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Id;
        impl serde::de::Visitor<'_> for Id {
            type Value = NodeId;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a node id")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<NodeId, E> {
                Ok(NodeId(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<NodeId, E> {
                u64::try_from(v).map(NodeId).map_err(|_| E::custom("a node id is not negative"))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<NodeId, E> {
                v.parse().map(NodeId).map_err(|_| E::custom("a node id is a whole number"))
            }
        }
        d.deserialize_any(Id)
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "n{}", self.0)
    }
}

/// One input or output of a node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Port {
    pub name: String,
    pub kind: DataKind,
}

impl Port {
    pub fn new(name: &str, kind: DataKind) -> Self {
        Port { name: clean_name(name), kind }
    }
}

/// A node: its type (`live.osc`, `spectral.denoise`, …), the clock it runs on, its ports and its
/// parameters. The node families that give types meaning arrive with the engine core.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    /// The node type id, `<family>.<name>`.
    pub kind: String,
    /// The name shown on the node.
    pub name: String,
    pub clock: Clock,
    #[serde(default)]
    pub inputs: Vec<Port>,
    #[serde(default)]
    pub outputs: Vec<Port>,
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
    /// Text parameters by name (prompts, labels); absent ones read their type's default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub texts: BTreeMap<String, String>,
    /// Where the node sits in the node editor, in editor units.
    #[serde(default)]
    pub pos: [f32; 2],
    /// The size the user gave the node in the editor, in editor units; `None` fits its content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 2]>,
    /// The graph inside a subgraph node ([`SUBGRAPH`]); `None` for every other node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<Box<Subgraph>>,
}

/// One end of a wire: a node and the index of one of its ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Socket {
    pub node: NodeId,
    pub port: u16,
}

/// A wire from an output to an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edge {
    pub from: Socket,
    pub to: Socket,
}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum GraphError {
    #[error("no node {0}")]
    NoNode(NodeId),
    #[error("node {0} has no port {1} on that side")]
    NoPort(NodeId, u16),
    #[error("a {0:?} output cannot feed a {1:?} input")]
    KindMismatch(DataKind, DataKind),
    #[error("that input already has a wire")]
    InputTaken,
    #[error("a node cannot feed itself")]
    SelfLoop,
    #[error("that wire is not in the graph")]
    NoEdge,
    #[error("the graph is full ({0})")]
    Full(&'static str),
    #[error("node {0} already exists")]
    Duplicate(NodeId),
    #[error("invalid {0}")]
    Invalid(&'static str),
}

/// The node graph: nodes by id and the wires between them.
///
/// A subgraph node holds a graph of its own (see [`subgraph`]). Node ids are unique across the
/// whole document, subgraphs included, so every method that names a node finds it at any depth;
/// [`Graph::nodes`] and [`Graph::edges`] list one level only.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Graph {
    nodes: BTreeMap<NodeId, Node>,
    edges: Vec<Edge>,
    /// The next id handed out; above every id the graph has held, at any depth.
    next_id: u64,
    /// The ids of this level's subgraph nodes, so a lookup by id skips the other nodes. Rebuilt
    /// by [`Graph::sanitized`]; never saved.
    #[serde(skip)]
    subs: BTreeSet<NodeId>,
}

/// Two graphs are equal when they hold the same nodes and the same wires: the order wires were
/// made in does not matter (a saved file lists them in one order).
impl PartialEq for Graph {
    fn eq(&self, other: &Self) -> bool {
        if self.nodes != other.nodes || self.next_id != other.next_id || self.edges.len() != other.edges.len() {
            return false;
        }
        let (mut a, mut b) = (self.edges.clone(), other.edges.clone());
        a.sort();
        b.sort();
        a == b
    }
}

/// What [`Graph::remove_node`] took out, for undo.
#[derive(Clone, Debug, PartialEq)]
pub struct Removed {
    pub node: Node,
    pub edges: Vec<Edge>,
    /// The subgraph the node was in; `None` at the top level.
    pub parent: Option<NodeId>,
}

/// A node to add: everything but the id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeSpec {
    pub kind: String,
    pub name: String,
    pub clock: Clock,
    #[serde(default)]
    pub inputs: Vec<Port>,
    #[serde(default)]
    pub outputs: Vec<Port>,
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
    #[serde(default)]
    pub pos: [f32; 2],
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// A node at any depth.
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id).or_else(|| self.subgraphs().find_map(|s| s.graph.node(id)))
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Adds a node at the top level and returns its new id.
    pub fn add_node(&mut self, spec: NodeSpec) -> Result<NodeId, GraphError> {
        self.add_node_in(None, spec)
    }

    /// Puts a node back with its own id at the top level (undo of a removal, or a merge).
    pub fn insert(&mut self, node: Node) -> Result<(), GraphError> {
        self.insert_in(None, node)
    }

    /// Adds a node to this level only; the caller keeps ids unique across the document.
    fn insert_local(&mut self, node: Node) -> Result<(), GraphError> {
        if self.nodes.len() >= limits::MAX_NODES {
            return Err(GraphError::Full("nodes"));
        }
        if self.nodes.contains_key(&node.id) {
            return Err(GraphError::Duplicate(node.id));
        }
        let node = checked(node)?;
        self.next_id = self.next_id.max(node.id.0.saturating_add(1));
        if node.subgraph.is_some() {
            self.subs.insert(node.id);
        }
        self.nodes.insert(node.id, node);
        Ok(())
    }

    /// Removes a node, at any depth, and every wire touching it. A subgraph's inputs and outputs
    /// node stays: its ports are removed instead.
    pub fn remove_node(&mut self, id: NodeId) -> Result<Removed, GraphError> {
        let parent = self.parent_of(id).ok_or(GraphError::NoNode(id))?;
        if let Some(p) = parent
            && self.node(p).and_then(|n| n.subgraph.as_deref()).is_some_and(|s| s.is_port_node(id))
        {
            return Err(GraphError::Invalid("a subgraph's inputs or outputs node: remove its ports instead"));
        }
        let mut removed = self.scope_mut(parent)?.remove_local(id)?;
        removed.parent = parent;
        Ok(removed)
    }

    fn remove_local(&mut self, id: NodeId) -> Result<Removed, GraphError> {
        let node = self.nodes.remove(&id).ok_or(GraphError::NoNode(id))?;
        self.subs.remove(&id);
        let (edges, keep): (Vec<Edge>, Vec<Edge>) = self.edges.iter().partition(|e| e.from.node == id || e.to.node == id);
        self.edges = keep;
        Ok(Removed { node, edges, parent: None })
    }

    /// Connects an output to an input of a node in the same graph (at any depth). The kinds must
    /// match ([`DataKind::feeds`]); an input takes one wire. Wires may cross clocks: the
    /// scheduler buffers them (docs/SPEC.md §2).
    pub fn connect(&mut self, edge: Edge) -> Result<(), GraphError> {
        if self.total_edges() >= limits::MAX_EDGES {
            return Err(GraphError::Full("wires"));
        }
        self.holder_mut(edge.from.node).ok_or(GraphError::NoNode(edge.from.node))?.connect_local(edge)
    }

    fn connect_local(&mut self, edge: Edge) -> Result<(), GraphError> {
        if edge.from.node == edge.to.node {
            return Err(GraphError::SelfLoop);
        }
        if self.edges.len() >= limits::MAX_EDGES {
            return Err(GraphError::Full("wires"));
        }
        let out = self.port(edge.from, false)?.kind;
        let inp = self.port(edge.to, true)?.kind;
        if !out.feeds(inp) {
            return Err(GraphError::KindMismatch(out, inp));
        }
        if self.edges.iter().any(|e| e.to == edge.to) {
            return Err(GraphError::InputTaken);
        }
        self.edges.push(edge);
        Ok(())
    }

    /// Removes one wire, at any depth.
    pub fn disconnect(&mut self, edge: Edge) -> Result<(), GraphError> {
        let g = self.holder_mut(edge.from.node).ok_or(GraphError::NoEdge)?;
        let at = g.edges.iter().position(|e| *e == edge).ok_or(GraphError::NoEdge)?;
        g.edges.remove(at);
        Ok(())
    }

    /// Sets one parameter (`None` clears it) and returns its value before.
    pub fn set_param(&mut self, id: NodeId, key: &str, value: Option<f64>) -> Result<Option<f64>, GraphError> {
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        let key = clean_name(key);
        if key.is_empty() {
            return Err(GraphError::Invalid("parameter name"));
        }
        match value {
            Some(v) if !v.is_finite() => Err(GraphError::Invalid("parameter value")),
            Some(v) => {
                if !node.params.contains_key(&key) && node.params.len() >= limits::MAX_PARAMS {
                    return Err(GraphError::Full("parameters"));
                }
                Ok(node.params.insert(key, v))
            }
            None => Ok(node.params.remove(&key)),
        }
    }

    /// Sets (or with `None` removes) a text parameter and returns the previous text. Control
    /// characters other than line breaks and tabs are dropped and the text is cut to
    /// [`limits::MAX_TEXT`] characters.
    pub fn set_text(&mut self, id: NodeId, key: &str, value: Option<&str>) -> Result<Option<String>, GraphError> {
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        let key = clean_name(key);
        if key.is_empty() {
            return Err(GraphError::Invalid("text name"));
        }
        match value {
            Some(v) => {
                if !node.texts.contains_key(&key) && node.texts.len() >= limits::MAX_TEXTS {
                    return Err(GraphError::Full("texts"));
                }
                Ok(node.texts.insert(key, clean_text(v)))
            }
            None => Ok(node.texts.remove(&key)),
        }
    }

    /// Moves a node in the editor and returns where it was.
    pub fn move_node(&mut self, id: NodeId, pos: [f32; 2]) -> Result<[f32; 2], GraphError> {
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        Ok(std::mem::replace(&mut node.pos, finite_pos(pos)))
    }

    fn port(&self, s: Socket, input: bool) -> Result<&Port, GraphError> {
        let node = self.nodes.get(&s.node).ok_or(GraphError::NoNode(s.node))?;
        let ports = if input { &node.inputs } else { &node.outputs };
        ports.get(usize::from(s.port)).ok_or(GraphError::NoPort(s.node, s.port))
    }

    /// Rebuilds a graph read from a file: every node and wire goes through the same checks as an
    /// edit, so a hostile file cannot hold what an edit could not make. Subgraphs nested deeper
    /// than [`limits::MAX_SUBGRAPH_DEPTH`], an id used twice at any depth, and more nodes or
    /// wires in all than the limits are refused before anything is built.
    pub fn sanitized(self) -> Result<Graph, GraphError> {
        let mut survey = subgraph::Survey::default();
        survey.graph(&self, 0)?;
        let top = survey.ids.last().copied();
        let mut g = self.sanitized_local()?;
        if let Some(t) = top {
            g.next_id = g.next_id.max(t.saturating_add(1));
        }
        Ok(g)
    }

    /// [`Graph::sanitized`] for one level, after the whole tree was surveyed.
    fn sanitized_local(self) -> Result<Graph, GraphError> {
        let mut g = Graph { next_id: self.next_id, ..Graph::default() };
        for (id, node) in self.nodes {
            if id != node.id {
                return Err(GraphError::Invalid("node id"));
            }
            g.insert_local(node)?;
        }
        for e in self.edges {
            g.connect_local(e)?;
        }
        Ok(g)
    }
}

fn finite_pos(p: [f32; 2]) -> [f32; 2] {
    let f = |v: f32| if v.is_finite() { v.clamp(-1.0e7, 1.0e7) } else { 0.0 };
    [f(p[0]), f(p[1])]
}

fn checked(mut node: Node) -> Result<Node, GraphError> {
    node.kind = clean_name(&node.kind);
    node.name = clean_name(&node.name);
    if node.kind.is_empty() {
        return Err(GraphError::Invalid("node type"));
    }
    if node.inputs.len() > limits::MAX_PORTS || node.outputs.len() > limits::MAX_PORTS {
        return Err(GraphError::Full("ports"));
    }
    if node.params.len() > limits::MAX_PARAMS {
        return Err(GraphError::Full("parameters"));
    }
    if node.params.values().any(|v| !v.is_finite()) {
        return Err(GraphError::Invalid("parameter value"));
    }
    if node.texts.len() > limits::MAX_TEXTS {
        return Err(GraphError::Full("texts"));
    }
    node.texts = node.texts.into_iter().map(|(k, v)| (clean_name(&k), clean_text(&v))).filter(|(k, _)| !k.is_empty()).collect();
    for p in node.inputs.iter_mut().chain(node.outputs.iter_mut()) {
        p.name = clean_name(&p.name);
    }
    node.pos = finite_pos(node.pos);
    node.size = node.size.map(layout::clean_size);
    if let Some(sub) = node.subgraph.take() {
        node.subgraph = Some(Box::new((*sub).checked(&mut node)?));
    }
    Ok(node)
}

/// The transport every clock shares.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transport {
    pub sample_rate: u32,
    pub frame_rate: f64,
    pub bpm: f64,
}

impl Default for Transport {
    fn default() -> Self {
        Transport { sample_rate: 48_000, frame_rate: 60.0, bpm: 120.0 }
    }
}

impl Transport {
    /// A transport with every value inside its bounds.
    pub fn sanitized(self) -> Transport {
        let d = Transport::default();
        let sample_rate = if limits::SAMPLE_RATES.contains(&self.sample_rate) { self.sample_rate } else { d.sample_rate };
        let frame_rate = if limits::FRAME_RATES.contains(&self.frame_rate) { self.frame_rate } else { d.frame_rate };
        let bpm = if self.bpm.is_finite() && (20.0..=999.0).contains(&self.bpm) { self.bpm } else { d.bpm };
        Transport { sample_rate, frame_rate, bpm }
    }
}

/// One WeaveCraft document: the graph every workspace edits, the transport, and the workspace it
/// was last shown in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    #[serde(default)]
    pub transport: Transport,
    #[serde(default)]
    pub workspace: Workspace,
    #[serde(default)]
    pub graph: Graph,
    /// Macros, bookmarks, snapshots, favourites and media (see [`Extras`]).
    #[serde(default, skip_serializing_if = "Extras::is_empty")]
    pub extras: Extras,
}

impl Document {
    /// An empty document.
    pub fn new(title: &str) -> Self {
        Document { title: clean_name(title), ..Document::default() }
    }

    /// The document with every part checked (see [`Graph::sanitized`]).
    pub fn sanitized(self) -> Result<Document, GraphError> {
        Ok(Document {
            title: clean_name(&self.title),
            transport: self.transport.sanitized(),
            workspace: self.workspace,
            graph: self.graph.sanitized()?,
            extras: self.extras.sanitized(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_bounded_cleaned_and_kept_on_save() {
        let mut g = Graph::new();
        let a = g.add_node(osc()).unwrap();
        assert_eq!(g.set_text(a, "prompt", Some("a red\u{7}\nfox")).unwrap(), None);
        assert_eq!(g.node(a).unwrap().texts["prompt"], "a red\nfox", "line breaks stay, bells go");
        let long = "x".repeat(limits::MAX_TEXT * 2);
        g.set_text(a, "long", Some(&long)).unwrap();
        assert!(g.node(a).unwrap().texts["long"].chars().count() <= limits::MAX_TEXT);
        assert!(g.set_text(a, "", Some("x")).is_err());
        assert!(g.set_text(NodeId(99), "k", Some("x")).is_err());
        for k in 0..limits::MAX_TEXTS {
            let _ = g.set_text(a, &format!("t{k}"), Some("x"));
        }
        assert!(g.set_text(a, "one-too-many", Some("x")).is_err());
        assert_eq!(g.set_text(a, "prompt", None).unwrap().as_deref(), Some("a red\nfox"));
        // A node read from a file with hostile texts is cleaned on the way in.
        let mut n = g.node(a).unwrap().clone();
        n.texts = [("bad\u{0}".to_string(), "\u{1b}[31mx".to_string())].into_iter().collect();
        n.id = NodeId(500);
        let mut h = Graph::new();
        h.insert(n).unwrap();
        assert_eq!(h.node(NodeId(500)).unwrap().texts.get("bad").map(String::as_str), Some("[31mx"));
    }

    fn osc() -> NodeSpec {
        NodeSpec {
            kind: "live.osc".into(),
            name: "Osc".into(),
            clock: Clock::Audio,
            inputs: vec![Port::new("freq", DataKind::Control)],
            outputs: vec![Port::new("out", DataKind::Audio)],
            params: BTreeMap::new(),
            pos: [0.0, 0.0],
        }
    }

    fn out() -> NodeSpec {
        NodeSpec { kind: "live.out".into(), name: "Out".into(), inputs: vec![Port::new("in", DataKind::Audio)], outputs: vec![], ..osc() }
    }

    #[test]
    fn connects_matching_kinds_once() {
        let mut g = Graph::new();
        let a = g.add_node(osc()).unwrap();
        let b = g.add_node(out()).unwrap();
        let e = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } };
        g.connect(e).unwrap();
        assert_eq!(g.connect(e), Err(GraphError::InputTaken));
        let selfloop = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: a, port: 0 } };
        assert_eq!(g.connect(selfloop), Err(GraphError::SelfLoop));
        let c = g.add_node(osc()).unwrap();
        let mismatch = Edge { from: Socket { node: c, port: 0 }, to: Socket { node: a, port: 0 } };
        assert_eq!(g.connect(mismatch), Err(GraphError::KindMismatch(DataKind::Audio, DataKind::Control)));
    }

    #[test]
    fn removal_takes_the_wires_and_insert_puts_them_back() {
        let mut g = Graph::new();
        let a = g.add_node(osc()).unwrap();
        let b = g.add_node(out()).unwrap();
        let e = Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } };
        g.connect(e).unwrap();
        let before = g.clone();
        let removed = g.remove_node(a).unwrap();
        assert_eq!(removed.edges, vec![e]);
        assert!(g.edges().is_empty());
        g.insert(removed.node).unwrap();
        for e in removed.edges {
            g.connect(e).unwrap();
        }
        assert_eq!(g, before);
        // ids are never reused
        let c = g.add_node(osc()).unwrap();
        assert!(c.0 > b.0);
    }

    #[test]
    fn hostile_values_are_refused_or_cleaned() {
        let mut g = Graph::new();
        let a = g.add_node(osc()).unwrap();
        assert!(g.set_param(a, "gain", Some(f64::NAN)).is_err());
        assert!(g.set_param(a, "", Some(1.0)).is_err());
        assert_eq!(g.set_param(a, "gain", Some(0.5)), Ok(None));
        assert_eq!(g.move_node(a, [f32::INFINITY, 3.0]), Ok([0.0, 0.0]));
        assert_eq!(g.node(a).map(|n| n.pos), Some([0.0, 3.0]));
        assert!(g.add_node(NodeSpec { kind: String::new(), ..osc() }).is_err());
    }

    #[test]
    fn sanitize_refuses_what_an_edit_could_not_make() {
        let mut g = Graph::new();
        let a = g.add_node(osc()).unwrap();
        g.edges.push(Edge { from: Socket { node: a, port: 0 }, to: Socket { node: NodeId(99), port: 0 } });
        assert!(g.sanitized().is_err());
        let t = Transport { sample_rate: 1, frame_rate: f64::NAN, bpm: -3.0 }.sanitized();
        assert_eq!(t, Transport::default());
    }
}
