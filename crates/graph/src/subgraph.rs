//! Subgraphs: a node that holds a graph of its own.
//!
//! A subgraph node ([`SUBGRAPH`]) carries a [`Subgraph`]: an inner [`Graph`] with two port nodes
//! in it. The inputs node ([`INPUTS`]) has one output per exposed input of the subgraph node, and
//! the outputs node ([`OUTPUTS`]) one input per exposed output, so a wire into the subgraph node's
//! input `i` carries on from the inputs node's output `i` inside, and whatever feeds the outputs
//! node's input `j` inside leaves through the subgraph node's output `j`. The subgraph node's
//! ports always mirror the two port nodes.
//!
//! Node ids are unique across the whole document. Collapsing nodes into a subgraph keeps their
//! ids, so parameter links, snapshots, Perform controls and a running node's state all follow
//! them inside; expanding keeps them too.
//!
//! The scheduler never sees a subgraph: [`Graph::flattened`] lists the nodes that do work, at
//! every depth, with the wires joined through the subgraph boundaries. That happens when a graph
//! is compiled, never on the audio thread.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use weavecraft_core::{Clock, DataKind, clean_name, limits};

use crate::{Edge, Graph, GraphError, Node, NodeId, NodeSpec, Port, Socket};

/// The node type of a subgraph node.
pub const SUBGRAPH: &str = "graph.subgraph";
/// The node type of the node inside a subgraph whose outputs are the subgraph's inputs.
pub const INPUTS: &str = "graph.inputs";
/// The node type of the node inside a subgraph whose inputs are the subgraph's outputs.
pub const OUTPUTS: &str = "graph.outputs";

/// How far the port nodes sit from the nodes a collapse moved inside, in editor units.
const PORT_NODE_GAP: f32 = 220.0;

/// The graph inside a subgraph node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subgraph {
    pub graph: Graph,
    /// The inputs node inside ([`INPUTS`]).
    pub inputs: NodeId,
    /// The outputs node inside ([`OUTPUTS`]).
    pub outputs: NodeId,
}

impl Subgraph {
    /// Is `id` this subgraph's inputs or outputs node?
    pub fn is_port_node(&self, id: NodeId) -> bool {
        id == self.inputs || id == self.outputs
    }

    /// Checks a subgraph read from a file (or put back by undo) and makes its node's ports
    /// mirror the port nodes.
    pub(crate) fn checked(self, node: &mut Node) -> Result<Subgraph, GraphError> {
        let graph = self.graph.sanitized_local()?;
        if self.inputs == self.outputs {
            return Err(GraphError::Invalid("subgraph port nodes"));
        }
        let pin = graph.nodes.get(&self.inputs).ok_or(GraphError::Invalid("subgraph inputs node"))?;
        let pout = graph.nodes.get(&self.outputs).ok_or(GraphError::Invalid("subgraph outputs node"))?;
        if pin.kind != INPUTS || !pin.inputs.is_empty() || pin.subgraph.is_some() {
            return Err(GraphError::Invalid("subgraph inputs node"));
        }
        if pout.kind != OUTPUTS || !pout.outputs.is_empty() || pout.subgraph.is_some() {
            return Err(GraphError::Invalid("subgraph outputs node"));
        }
        node.kind = SUBGRAPH.to_string();
        node.inputs = pin.outputs.clone();
        node.outputs = pout.inputs.clone();
        Ok(Subgraph { graph, inputs: self.inputs, outputs: self.outputs })
    }
}

/// Counts and ids over a whole tree of graphs, checked against the limits before anything is
/// built from it.
#[derive(Default)]
pub(crate) struct Survey {
    pub ids: BTreeSet<u64>,
    nodes: usize,
    edges: usize,
}

impl Survey {
    /// Surveys `g`, which sits `level` subgraphs deep.
    pub fn graph(&mut self, g: &Graph, level: usize) -> Result<(), GraphError> {
        if level > limits::MAX_SUBGRAPH_DEPTH {
            return Err(GraphError::Full("subgraph depth"));
        }
        self.nodes = self.nodes.saturating_add(g.nodes.len());
        self.edges = self.edges.saturating_add(g.edges.len());
        if self.nodes > limits::MAX_NODES {
            return Err(GraphError::Full("nodes"));
        }
        if self.edges > limits::MAX_EDGES {
            return Err(GraphError::Full("wires"));
        }
        for (id, n) in &g.nodes {
            if *id != n.id {
                return Err(GraphError::Invalid("node id"));
            }
            self.node(n, level)?;
        }
        Ok(())
    }

    /// Surveys one node and its subgraph; the node sits in a graph `level` subgraphs deep. The
    /// node itself is counted by [`Survey::graph`] (or by the caller).
    fn node(&mut self, n: &Node, level: usize) -> Result<(), GraphError> {
        if !self.ids.insert(n.id.0) {
            return Err(GraphError::Duplicate(n.id));
        }
        if let Some(s) = n.subgraph.as_deref() {
            self.graph(&s.graph, level.saturating_add(1))?;
        }
        Ok(())
    }
}

/// The graph as the scheduler runs it: every node that does work, at any depth, and the wires
/// between them with the subgraph boundaries joined through.
#[derive(Debug, Default)]
pub struct Flat<'a> {
    pub nodes: BTreeMap<NodeId, &'a Node>,
    pub edges: Vec<Edge>,
}

fn port_name(output: bool, n: usize) -> String {
    format!("{} {}", if output { "out" } else { "in" }, n.saturating_add(1))
}

/// A node with no ports, parameters or texts, on no clock of its own.
fn shell(id: NodeId, kind: &str, name: &str, pos: [f32; 2]) -> Node {
    Node {
        id,
        kind: kind.to_string(),
        name: name.to_string(),
        clock: Clock::Event,
        inputs: Vec::new(),
        outputs: Vec::new(),
        params: BTreeMap::new(),
        texts: BTreeMap::new(),
        pos,
        size: None,
        subgraph: None,
    }
}

fn port_index(i: usize) -> Result<u16, GraphError> {
    u16::try_from(i).map_err(|_| GraphError::Full("ports"))
}

impl Graph {
    /// This level's subgraphs.
    pub(crate) fn subgraphs(&self) -> impl Iterator<Item = &Subgraph> {
        self.subs.iter().filter_map(|id| self.nodes.get(id)).filter_map(|n| n.subgraph.as_deref())
    }

    /// The subgraph node on this level whose graph holds `id`, at any depth.
    fn sub_holding(&self, id: NodeId) -> Option<NodeId> {
        self.subs.iter().copied().find(|s| self.nodes.get(s).and_then(|n| n.subgraph.as_deref()).is_some_and(|sub| sub.graph.node(id).is_some()))
    }

    /// A node at any depth, to change.
    pub(crate) fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        if self.nodes.contains_key(&id) {
            return self.nodes.get_mut(&id);
        }
        let s = self.sub_holding(id)?;
        self.nodes.get_mut(&s)?.subgraph.as_deref_mut()?.graph.node_mut(id)
    }

    /// The graph that holds `id` directly, at any depth.
    pub(crate) fn holder_mut(&mut self, id: NodeId) -> Option<&mut Graph> {
        if self.nodes.contains_key(&id) {
            return Some(self);
        }
        let s = self.sub_holding(id)?;
        self.nodes.get_mut(&s)?.subgraph.as_deref_mut()?.graph.holder_mut(id)
    }

    /// The subgraph that holds `id`: `Some(None)` for a node at the top level, `None` when there
    /// is no such node.
    pub fn parent_of(&self, id: NodeId) -> Option<Option<NodeId>> {
        if self.nodes.contains_key(&id) {
            return Some(None);
        }
        let s = self.sub_holding(id)?;
        let inner = self.nodes.get(&s)?.subgraph.as_deref()?.graph.parent_of(id)?;
        Some(Some(inner.unwrap_or(s)))
    }

    /// The graph inside subgraph `scope`, or this graph for `None`.
    pub fn scope(&self, scope: Option<NodeId>) -> Option<&Graph> {
        match scope {
            None => Some(self),
            Some(s) => self.node(s)?.subgraph.as_deref().map(|sub| &sub.graph),
        }
    }

    pub(crate) fn scope_mut(&mut self, scope: Option<NodeId>) -> Result<&mut Graph, GraphError> {
        match scope {
            None => Ok(self),
            Some(s) => {
                self.node_mut(s).ok_or(GraphError::NoNode(s))?.subgraph.as_deref_mut().map(|sub| &mut sub.graph).ok_or(GraphError::Invalid("not a subgraph"))
            }
        }
    }

    /// The subgraphs from the top level down to `scope`, `scope` last (empty for the top level);
    /// `None` when `scope` is not a subgraph. A breadcrumb bar shows this.
    pub fn path(&self, scope: Option<NodeId>) -> Option<Vec<NodeId>> {
        let Some(mut at) = scope else { return Some(Vec::new()) };
        self.node(at)?.subgraph.as_ref()?;
        let mut out = vec![at];
        while let Some(p) = self.parent_of(at)? {
            out.push(p);
            at = p;
            if out.len() > limits::MAX_SUBGRAPH_DEPTH.saturating_add(1) {
                return None;
            }
        }
        out.reverse();
        Some(out)
    }

    /// Every node at every depth, subgraph and port nodes included, each level before the levels
    /// inside it.
    pub fn all_nodes(&self) -> Vec<&Node> {
        let mut out: Vec<&Node> = self.nodes.values().collect();
        let mut at = 0;
        while let Some(n) = out.get(at).copied() {
            at += 1;
            if let Some(s) = n.subgraph.as_deref() {
                out.extend(s.graph.nodes.values());
            }
        }
        out
    }

    /// Nodes at every depth.
    pub fn total_nodes(&self) -> usize {
        self.nodes.len().saturating_add(self.subgraphs().map(|s| s.graph.total_nodes()).fold(0, usize::saturating_add))
    }

    /// Wires at every depth.
    pub fn total_edges(&self) -> usize {
        self.edges.len().saturating_add(self.subgraphs().map(|s| s.graph.total_edges()).fold(0, usize::saturating_add))
    }

    /// The same graph with every level's wires in one order (by output, then input), so a file
    /// saved twice with the same wires reads the same line by line: what a merge in version
    /// control needs.
    pub fn canonical(&self) -> Graph {
        let mut g = self.clone();
        g.sort_wires();
        g
    }

    fn sort_wires(&mut self) {
        self.edges.sort();
        for n in self.nodes.values_mut() {
            if let Some(sub) = n.subgraph.as_mut() {
                sub.graph.sort_wires();
            }
        }
    }

    /// How many subgraphs deep this graph goes (0 without subgraphs).
    pub fn depth(&self) -> usize {
        self.subgraphs().map(|s| s.graph.depth().saturating_add(1)).max().unwrap_or(0)
    }

    /// A fresh id, unique across the document: no node has had it.
    pub fn alloc(&mut self) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// `node` with fresh ids, unique across the document, for every node inside it and the
    /// wires between them, ready to go into subgraph `parent` (or the top level for `None`); its
    /// own id is the caller's. A copied subgraph node goes through this so the copy and the
    /// original share no ids. A tree too deep or too big for the limits is refused before any id
    /// is handed out.
    pub fn fresh_inside(&mut self, mut node: Node, parent: Option<NodeId>) -> Result<Node, GraphError> {
        let level = self.path(parent).ok_or(GraphError::Invalid("not a subgraph"))?.len();
        let mut survey = Survey::default();
        survey.node(&node, level)?;
        if let Some(sub) = node.subgraph.take() {
            node.subgraph = Some(Box::new(self.fresh_sub(*sub)?));
        }
        Ok(node)
    }

    /// The graph inside a subgraph with fresh ids; the depth was checked by the caller.
    fn fresh_sub(&mut self, sub: Subgraph) -> Result<Subgraph, GraphError> {
        let Subgraph { graph, inputs, outputs } = sub;
        let mut map: BTreeMap<NodeId, NodeId> = BTreeMap::new();
        let mut inner = Graph::new();
        for (old, mut n) in graph.nodes {
            let id = self.alloc();
            map.insert(old, id);
            n.id = id;
            if let Some(s) = n.subgraph.take() {
                n.subgraph = Some(Box::new(self.fresh_sub(*s)?));
                inner.subs.insert(id);
            }
            inner.nodes.insert(id, n);
        }
        for e in graph.edges {
            if let (Some(&from), Some(&to)) = (map.get(&e.from.node), map.get(&e.to.node)) {
                inner.edges.push(Edge { from: Socket { node: from, ..e.from }, to: Socket { node: to, ..e.to } });
            }
        }
        inner.next_id = self.next_id;
        let new = |id: NodeId| map.get(&id).copied().ok_or(GraphError::Invalid("subgraph port nodes"));
        Ok(Subgraph { graph: inner, inputs: new(inputs)?, outputs: new(outputs)? })
    }

    /// Adds a node to the top level (`None`) or inside subgraph `parent` and returns its new id,
    /// unique across the document. A [`SUBGRAPH`] node arrives as an empty subgraph whose exposed
    /// ports are the spec's; the port node types cannot be added by hand.
    pub fn add_node_in(&mut self, parent: Option<NodeId>, spec: NodeSpec) -> Result<NodeId, GraphError> {
        let kind = clean_name(&spec.kind);
        if kind == INPUTS || kind == OUTPUTS {
            return Err(GraphError::Invalid("node type: a subgraph's inputs and outputs nodes come with it"));
        }
        let mut node = Node {
            id: NodeId(self.next_id),
            kind: spec.kind,
            name: spec.name,
            clock: spec.clock,
            inputs: spec.inputs,
            outputs: spec.outputs,
            params: spec.params,
            texts: BTreeMap::new(),
            pos: spec.pos,
            size: None,
            subgraph: None,
        };
        if kind == SUBGRAPH {
            let base = self.next_id;
            let (pin, pout) = (NodeId(base.saturating_add(1)), NodeId(base.saturating_add(2)));
            let mut inner = Graph::new();
            let mut i = shell(pin, INPUTS, "Inputs", [node.pos[0] - PORT_NODE_GAP, node.pos[1]]);
            i.outputs = node.inputs.clone();
            let mut o = shell(pout, OUTPUTS, "Outputs", [node.pos[0] + PORT_NODE_GAP, node.pos[1]]);
            o.inputs = node.outputs.clone();
            inner.insert_local(i)?;
            inner.insert_local(o)?;
            node.subgraph = Some(Box::new(Subgraph { graph: inner, inputs: pin, outputs: pout }));
        }
        let id = node.id;
        self.insert_in(parent, node)?;
        Ok(id)
    }

    /// Puts a node back with its own id (and the ids inside it, for a subgraph) at the top level
    /// (`None`) or inside subgraph `parent`. Ids must stay unique across the document.
    pub fn insert_in(&mut self, parent: Option<NodeId>, node: Node) -> Result<(), GraphError> {
        let level = self.path(parent).ok_or(GraphError::Invalid("not a subgraph"))?.len();
        let mut survey = Survey::default();
        survey.node(&node, level)?;
        if self.total_nodes().saturating_add(survey.nodes).saturating_add(1) > limits::MAX_NODES {
            return Err(GraphError::Full("nodes"));
        }
        if self.total_edges().saturating_add(survey.edges) > limits::MAX_EDGES {
            return Err(GraphError::Full("wires"));
        }
        if let Some(clash) = survey.ids.iter().map(|i| NodeId(*i)).find(|i| self.node(*i).is_some()) {
            return Err(GraphError::Duplicate(clash));
        }
        let top = survey.ids.last().copied().unwrap_or(node.id.0);
        self.scope_mut(parent)?.insert_local(node)?;
        self.next_id = self.next_id.max(top.saturating_add(1));
        Ok(())
    }

    /// Renames a node and returns its old name.
    pub fn rename_node(&mut self, id: NodeId, name: &str) -> Result<String, GraphError> {
        let name = clean_name(name);
        if name.is_empty() {
            return Err(GraphError::Invalid("node name"));
        }
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        Ok(std::mem::replace(&mut node.name, name))
    }

    /// Moves `ids` (all in one graph, at any depth) into a new subgraph node in their place and
    /// returns its id. Every wire that crossed the selection's edge goes through a new exposed
    /// port: one input per outside output that fed the selection (one output can feed several
    /// nodes inside), one output per inside output that fed the rest of the graph. A refused
    /// collapse changes nothing.
    pub fn collapse(&mut self, ids: &[NodeId], name: &str) -> Result<NodeId, GraphError> {
        if ids.len() > limits::MAX_NODES {
            return Err(GraphError::Full("nodes"));
        }
        let set: BTreeSet<NodeId> = ids.iter().copied().collect();
        let first = *set.iter().next().ok_or(GraphError::Invalid("selection: no nodes"))?;
        let scope = self.parent_of(first).ok_or(GraphError::NoNode(first))?;
        for id in &set {
            match self.parent_of(*id) {
                None => return Err(GraphError::NoNode(*id)),
                Some(p) if p != scope => return Err(GraphError::Invalid("selection: nodes from more than one graph")),
                Some(_) => {}
            }
        }
        if let Some(p) = scope
            && self.node(p).and_then(|n| n.subgraph.as_deref()).is_some_and(|s| set.iter().any(|id| s.is_port_node(*id)))
        {
            return Err(GraphError::Invalid("selection: a subgraph's inputs and outputs nodes stay where they are"));
        }
        let level = self.path(scope).map_or(0, |p| p.len());
        let inner_depth =
            set.iter().filter_map(|id| self.node(*id)).filter_map(|n| n.subgraph.as_deref()).map(|s| s.graph.depth().saturating_add(1)).max().unwrap_or(0);
        if level.saturating_add(1).saturating_add(inner_depth) > limits::MAX_SUBGRAPH_DEPTH {
            return Err(GraphError::Full("subgraph depth"));
        }
        if self.total_nodes().saturating_add(3) > limits::MAX_NODES {
            return Err(GraphError::Full("nodes"));
        }
        let backup = self.clone();
        let done = self.collapse_in(scope, &set, name);
        if done.is_err() {
            *self = backup;
        }
        done
    }

    fn collapse_in(&mut self, scope: Option<NodeId>, set: &BTreeSet<NodeId>, name: &str) -> Result<NodeId, GraphError> {
        let (sid, pin, pout) = (self.alloc(), self.alloc(), self.alloc());
        let g = self.scope_mut(scope)?;
        let inside = |s: &Socket| set.contains(&s.node);
        let mut incoming: Vec<Edge> = g.edges.iter().filter(|e| !inside(&e.from) && inside(&e.to)).copied().collect();
        let mut outgoing: Vec<Edge> = g.edges.iter().filter(|e| inside(&e.from) && !inside(&e.to)).copied().collect();
        let internal: Vec<Edge> = g.edges.iter().filter(|e| inside(&e.from) && inside(&e.to)).copied().collect();
        incoming.sort_by_key(|e| (e.to, e.from));
        outgoing.sort_by_key(|e| (e.from, e.to));
        // exposed inputs: one per outside output feeding the selection
        let mut in_src: Vec<Socket> = Vec::new();
        let mut in_ports: Vec<Port> = Vec::new();
        for e in &incoming {
            if !in_src.contains(&e.from) {
                let kind = g.port(e.from, false)?.kind;
                let name = g.port(e.to, true)?.name.clone();
                in_src.push(e.from);
                in_ports.push(Port { name, kind });
            }
        }
        // exposed outputs: one per inside output feeding the rest
        let mut out_src: Vec<Socket> = Vec::new();
        let mut out_ports: Vec<Port> = Vec::new();
        for e in &outgoing {
            if !out_src.contains(&e.from) {
                let p = g.port(e.from, false)?;
                out_ports.push(p.clone());
                out_src.push(e.from);
            }
        }
        if in_ports.len() > limits::MAX_PORTS || out_ports.len() > limits::MAX_PORTS {
            return Err(GraphError::Full("ports"));
        }
        let mut moved = Vec::with_capacity(set.len());
        for id in set {
            moved.push(g.remove_local(*id)?.node);
        }
        let (mut lo, mut hi, mut sum) = ([f32::MAX; 2], [f32::MIN; 2], [0.0f64; 2]);
        for n in &moved {
            for k in 0..2 {
                lo[k] = lo[k].min(n.pos[k]);
                hi[k] = hi[k].max(n.pos[k]);
                sum[k] += f64::from(n.pos[k]);
            }
        }
        let count = moved.len().max(1) as f64;
        let centre = [(sum[0] / count) as f32, (sum[1] / count) as f32];
        let mid = (lo[1] + hi[1]) * 0.5;
        let mut inner = Graph::new();
        for n in moved {
            inner.insert_local(n)?;
        }
        let mut i = shell(pin, INPUTS, "Inputs", [lo[0] - PORT_NODE_GAP, mid]);
        i.outputs = in_ports.clone();
        let mut o = shell(pout, OUTPUTS, "Outputs", [hi[0] + PORT_NODE_GAP, mid]);
        o.inputs = out_ports.clone();
        inner.insert_local(i)?;
        inner.insert_local(o)?;
        for e in internal {
            inner.connect_local(e)?;
        }
        for e in &incoming {
            let at = in_src.iter().position(|s| *s == e.from).ok_or(GraphError::NoEdge)?;
            inner.connect_local(Edge { from: Socket { node: pin, port: port_index(at)? }, to: e.to })?;
        }
        for (at, s) in out_src.iter().enumerate() {
            inner.connect_local(Edge { from: *s, to: Socket { node: pout, port: port_index(at)? } })?;
        }
        let title = clean_name(name);
        let mut node = shell(sid, SUBGRAPH, if title.is_empty() { "Subgraph" } else { &title }, centre);
        node.inputs = in_ports;
        node.outputs = out_ports;
        node.subgraph = Some(Box::new(Subgraph { graph: inner, inputs: pin, outputs: pout }));
        g.insert_local(node)?;
        for (at, s) in in_src.iter().enumerate() {
            g.connect_local(Edge { from: *s, to: Socket { node: sid, port: port_index(at)? } })?;
        }
        for e in &outgoing {
            let at = out_src.iter().position(|s| *s == e.from).ok_or(GraphError::NoEdge)?;
            g.connect_local(Edge { from: Socket { node: sid, port: port_index(at)? }, to: e.to })?;
        }
        Ok(sid)
    }

    /// Puts a subgraph's nodes back in its place (keeping their ids, centred where the subgraph
    /// node was) and joins the wires through its ports; returns the nodes that came out. A wire
    /// that cannot be joined (an exposed port of the Any kind between two kinds that do not
    /// match) refuses the expand and changes nothing.
    pub fn expand(&mut self, id: NodeId) -> Result<Vec<NodeId>, GraphError> {
        let scope = self.parent_of(id).ok_or(GraphError::NoNode(id))?;
        if self.node(id).and_then(|n| n.subgraph.as_deref()).is_none() {
            return Err(GraphError::Invalid("not a subgraph"));
        }
        let backup = self.clone();
        let done = self.expand_in(scope, id);
        if done.is_err() {
            *self = backup;
        }
        done
    }

    fn expand_in(&mut self, scope: Option<NodeId>, id: NodeId) -> Result<Vec<NodeId>, GraphError> {
        let g = self.scope_mut(scope)?;
        let removed = g.remove_local(id)?;
        let at = removed.node.pos;
        let sub = removed.node.subgraph.ok_or(GraphError::Invalid("not a subgraph"))?;
        let ext_in: Vec<Edge> = removed.edges.iter().filter(|e| e.to.node == id).copied().collect();
        let ext_out: Vec<Edge> = removed.edges.iter().filter(|e| e.from.node == id).copied().collect();
        let Subgraph { graph: inner, inputs: pin, outputs: pout } = *sub;
        let (mut sx, mut sy, mut count) = (0.0f64, 0.0f64, 0usize);
        for n in inner.nodes.values().filter(|n| n.id != pin && n.id != pout) {
            sx += f64::from(n.pos[0]);
            sy += f64::from(n.pos[1]);
            count += 1;
        }
        let count = count.max(1) as f64;
        let shift = [at[0] - (sx / count) as f32, at[1] - (sy / count) as f32];
        let mut out = Vec::new();
        let Graph { nodes, edges, .. } = inner;
        for (nid, mut n) in nodes {
            if nid == pin || nid == pout {
                continue;
            }
            n.pos = [n.pos[0] + shift[0], n.pos[1] + shift[1]];
            out.push(nid);
            g.insert_local(n)?;
        }
        let feeding = |port: u16| ext_in.iter().filter(move |x| x.to.port == port).map(|x| x.from);
        let fed = |port: u16| ext_out.iter().filter(move |w| w.from.port == port).map(|w| w.to);
        let mut join: Vec<Edge> = Vec::new();
        for e in edges {
            match (e.from.node == pin, e.to.node == pout) {
                (true, true) => {
                    for from in feeding(e.from.port) {
                        join.extend(fed(e.to.port).map(|to| Edge { from, to }));
                    }
                }
                (true, false) => join.extend(feeding(e.from.port).map(|from| Edge { from, to: e.to })),
                (false, true) => join.extend(fed(e.to.port).map(|to| Edge { from: e.from, to })),
                (false, false) => join.push(e),
            }
        }
        for e in join {
            g.connect_local(e)?;
        }
        Ok(out)
    }

    /// Adds an exposed port to subgraph `id` (an input, or an output when `output`) at the end
    /// and returns its index. An empty name gets `in N` / `out N`.
    pub fn add_port(&mut self, id: NodeId, output: bool, name: &str, kind: DataKind) -> Result<u16, GraphError> {
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        let len = if output { node.outputs.len() } else { node.inputs.len() };
        if len >= limits::MAX_PORTS {
            return Err(GraphError::Full("ports"));
        }
        let mut name = clean_name(name);
        if name.is_empty() {
            name = port_name(output, len);
        }
        let port = Port { name, kind };
        let sub = node.subgraph.as_deref_mut().ok_or(GraphError::Invalid("not a subgraph"))?;
        let proxy = sub.graph.nodes.get_mut(if output { &sub.outputs } else { &sub.inputs }).ok_or(GraphError::Invalid("subgraph port node"))?;
        if output {
            proxy.inputs.push(port.clone());
            node.outputs.push(port);
        } else {
            proxy.outputs.push(port.clone());
            node.inputs.push(port);
        }
        port_index(len)
    }

    /// Removes exposed port `index` of subgraph `id` with the wires on it, inside and outside;
    /// the ports after it move up one.
    pub fn remove_port(&mut self, id: NodeId, output: bool, index: u16) -> Result<(), GraphError> {
        let scope = self.parent_of(id).ok_or(GraphError::NoNode(id))?;
        let at = usize::from(index);
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        let len = if output { node.outputs.len() } else { node.inputs.len() };
        if at >= len {
            return Err(GraphError::NoPort(id, index));
        }
        let sub = node.subgraph.as_deref_mut().ok_or(GraphError::Invalid("not a subgraph"))?;
        let proxy_id = if output { sub.outputs } else { sub.inputs };
        let proxy = sub.graph.nodes.get_mut(&proxy_id).ok_or(GraphError::Invalid("subgraph port node"))?;
        if output {
            proxy.inputs.remove(at);
        } else {
            proxy.outputs.remove(at);
        }
        // inside, the port node's side is the other one: an exposed input is an output there
        retire(&mut sub.graph.edges, proxy_id, !output, index);
        if output {
            node.outputs.remove(at);
        } else {
            node.inputs.remove(at);
        }
        retire(&mut self.scope_mut(scope)?.edges, id, output, index);
        Ok(())
    }

    /// Renames exposed port `index` of subgraph `id` and returns its old name.
    pub fn rename_port(&mut self, id: NodeId, output: bool, index: u16, name: &str) -> Result<String, GraphError> {
        let name = clean_name(name);
        if name.is_empty() {
            return Err(GraphError::Invalid("port name"));
        }
        let at = usize::from(index);
        let node = self.node_mut(id).ok_or(GraphError::NoNode(id))?;
        let sub = node.subgraph.as_deref_mut().ok_or(GraphError::Invalid("not a subgraph"))?;
        let proxy = sub.graph.nodes.get_mut(if output { &sub.outputs } else { &sub.inputs }).ok_or(GraphError::Invalid("subgraph port node"))?;
        let inner = if output { proxy.inputs.get_mut(at) } else { proxy.outputs.get_mut(at) }.ok_or(GraphError::NoPort(id, index))?;
        inner.name = name.clone();
        let outer = if output { node.outputs.get_mut(at) } else { node.inputs.get_mut(at) }.ok_or(GraphError::NoPort(id, index))?;
        Ok(std::mem::replace(&mut outer.name, name))
    }

    /// The nodes that do work at every depth and the wires between them, joined through the
    /// subgraph boundaries (see the module docs). A wire into an exposed port that nothing feeds,
    /// or out of one that feeds nothing, is left out.
    pub fn flattened(&self) -> Flat<'_> {
        let mut holder: BTreeMap<NodeId, Option<NodeId>> = BTreeMap::new();
        let mut subs: BTreeMap<NodeId, &Subgraph> = BTreeMap::new();
        let mut inbound: BTreeMap<Option<NodeId>, BTreeMap<Socket, Socket>> = BTreeMap::new();
        let mut scopes: Vec<(Option<NodeId>, &Graph)> = vec![(None, self)];
        let mut at = 0;
        while let Some(&(owner, g)) = scopes.get(at) {
            at += 1;
            let map = inbound.entry(owner).or_default();
            for e in &g.edges {
                map.insert(e.to, e.from);
            }
            for n in g.nodes.values() {
                holder.insert(n.id, owner);
                if let Some(s) = n.subgraph.as_deref() {
                    subs.insert(n.id, s);
                    scopes.push((Some(n.id), &s.graph));
                }
            }
        }
        let port_node = |id: NodeId| holder.get(&id).copied().flatten().and_then(|p| subs.get(&p)).is_some_and(|s| s.is_port_node(id));
        let mut flat = Flat::default();
        for (_, g) in &scopes {
            for n in g.nodes.values() {
                if !subs.contains_key(&n.id) && !port_node(n.id) {
                    flat.nodes.insert(n.id, n);
                }
            }
        }
        // each step crosses one boundary; a loop through pass-through ports ends here
        let budget = holder.len().saturating_add(1);
        let resolve = |mut s: Socket| -> Option<Socket> {
            for _ in 0..budget {
                if let Some(sub) = subs.get(&s.node) {
                    s = *inbound.get(&Some(s.node))?.get(&Socket { node: sub.outputs, port: s.port })?;
                    continue;
                }
                match holder.get(&s.node).copied().flatten() {
                    Some(p) if subs.get(&p).is_some_and(|x| x.inputs == s.node) => {
                        let outer = holder.get(&p).copied()?;
                        s = *inbound.get(&outer)?.get(&Socket { node: p, port: s.port })?;
                    }
                    _ => return Some(s),
                }
            }
            None
        };
        for (_, g) in &scopes {
            for e in &g.edges {
                if !flat.nodes.contains_key(&e.to.node) {
                    continue;
                }
                if let Some(from) = resolve(e.from).filter(|f| flat.nodes.contains_key(&f.node)) {
                    flat.edges.push(Edge { from, to: e.to });
                }
            }
        }
        flat
    }
}

/// Drops the wires on port `index` of `node` (its outputs when `output`, else its inputs) and
/// moves the wires on later ports up one.
fn retire(edges: &mut Vec<Edge>, node: NodeId, output: bool, index: u16) {
    edges.retain(|e| {
        let s = if output { e.from } else { e.to };
        !(s.node == node && s.port == index)
    });
    for e in edges.iter_mut() {
        let s = if output { &mut e.from } else { &mut e.to };
        if s.node == node && s.port > index {
            s.port -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn spec(name: &str, kind: DataKind) -> NodeSpec {
        NodeSpec {
            kind: "control.math".into(),
            name: name.into(),
            clock: Clock::Control,
            inputs: vec![Port::new("a", kind), Port::new("b", kind)],
            outputs: vec![Port::new("x", kind), Port::new("y", kind)],
            params: BTreeMap::new(),
            pos: [0.0, 0.0],
        }
    }

    fn wire(g: &mut Graph, a: NodeId, ap: u16, b: NodeId, bp: u16) {
        g.connect(Edge { from: Socket { node: a, port: ap }, to: Socket { node: b, port: bp } }).unwrap();
    }

    fn edge_set(edges: &[Edge]) -> BTreeSet<Edge> {
        edges.iter().copied().collect()
    }

    /// a → b → c, a → c; b is collapsed.
    fn chain() -> (Graph, [NodeId; 3]) {
        let mut g = Graph::new();
        let ids = [0, 1, 2].map(|i| g.add_node(NodeSpec { pos: [i as f32 * 100.0, 0.0], ..spec("n", DataKind::Control) }).unwrap());
        wire(&mut g, ids[0], 0, ids[1], 0);
        wire(&mut g, ids[1], 0, ids[2], 0);
        wire(&mut g, ids[0], 0, ids[2], 1);
        (g, ids)
    }

    #[test]
    fn collapse_keeps_ids_and_what_runs_and_expand_puts_it_back() {
        let (mut g, [a, b, c]) = chain();
        let before = g.clone();
        let s = g.collapse(&[b], "Mid").unwrap();
        assert_eq!(g.parent_of(b), Some(Some(s)), "b keeps its id inside");
        assert!(g.node(b).is_some() && g.nodes().all(|n| n.id != b));
        assert_eq!(g.node(s).map(|n| (n.inputs.len(), n.outputs.len())), Some((1, 1)));
        assert_eq!(edge_set(&g.flattened().edges), edge_set(before.edges()), "the flat graph is what ran before");
        let fresh = g.add_node(spec("new", DataKind::Control)).unwrap();
        assert!(g.all_nodes().iter().all(|n| n.id.0 < fresh.0 || n.id == fresh), "new ids stay above the ids inside");
        g.remove_node(fresh).unwrap();
        let out = g.expand(s).unwrap();
        assert_eq!(out, vec![b]);
        assert_eq!(edge_set(g.edges()), edge_set(before.edges()));
        assert_eq!(g.node(b).map(|n| n.pos), before.node(b).map(|n| n.pos), "the node lands where it was");
        assert!(g.node(a).is_some() && g.node(c).is_some() && g.node(s).is_none());
    }

    #[test]
    fn one_outside_output_feeding_two_inside_inputs_is_one_port() {
        let (mut g, [a, b, c]) = chain();
        let s = g.collapse(&[b, c], "").unwrap();
        let n = g.node(s).unwrap();
        assert_eq!(n.inputs.len(), 1, "a's output feeds b and c through one exposed input");
        assert_eq!(n.outputs.len(), 0);
        assert_eq!(n.name, "Subgraph");
        assert_eq!(g.edges().len(), 1);
        assert_eq!(g.edges()[0].from.node, a);
    }

    #[test]
    fn refused_collapses_change_nothing() {
        let (mut g, [a, b, _]) = chain();
        let s = g.collapse(&[b], "S").unwrap();
        let before = g.clone();
        assert!(g.collapse(&[], "x").is_err(), "nothing selected");
        assert!(g.collapse(&[a, b], "x").is_err(), "two graphs");
        assert!(g.collapse(&[NodeId(999)], "x").is_err());
        let sub = g.node(s).unwrap().subgraph.as_deref().unwrap();
        let (pin, pout) = (sub.inputs, sub.outputs);
        assert!(g.collapse(&[pin, b], "x").is_err(), "the port nodes stay");
        assert!(g.remove_node(pout).is_err(), "the port nodes cannot be deleted");
        assert!(g.add_node(NodeSpec { kind: INPUTS.into(), ..spec("p", DataKind::Control) }).is_err());
        assert_eq!(g, before);
        // nested collapse inside the subgraph works and stays inside it
        let inner = g.collapse(&[b], "Deeper").unwrap();
        assert_eq!(g.path(Some(inner)), Some(vec![s, inner]));
        assert_eq!(g.depth(), 2);
    }

    #[test]
    fn ports_add_rename_and_remove_on_both_sides() {
        let (mut g, [a, b, c]) = chain();
        let s = g.collapse(&[b], "S").unwrap();
        let k = g.add_port(s, false, "", DataKind::Audio).unwrap();
        assert_eq!(k, 1);
        let sub = g.node(s).unwrap().subgraph.as_deref().unwrap();
        assert_eq!(sub.graph.node(sub.inputs).unwrap().outputs.len(), 2, "the inputs node grows with it");
        assert_eq!(g.rename_port(s, false, 1, "pitch").unwrap(), "in 2");
        assert!(g.rename_port(s, false, 9, "x").is_err());
        // removing exposed input 0 takes a's wire into it and b's wire from the inputs node
        g.remove_port(s, false, 0).unwrap();
        let n = g.node(s).unwrap();
        assert_eq!(n.inputs.len(), 1);
        assert_eq!(n.inputs[0].name, "pitch");
        assert!(g.edges().iter().all(|e| e.to.node != s));
        assert!(g.flattened().edges.iter().all(|e| e.to.node != b), "b is fed by nothing now");
        assert!(g.flattened().edges.iter().any(|e| e.from.node == b && e.to.node == c));
        assert!(g.add_port(a, false, "x", DataKind::Control).is_err(), "not a subgraph");
    }

    #[test]
    fn a_pass_through_joins_the_outside_wires_and_a_port_loop_ends() {
        let mut g = Graph::new();
        let a = g.add_node(spec("a", DataKind::Control)).unwrap();
        let z = g.add_node(spec("z", DataKind::Control)).unwrap();
        let s = g
            .add_node(NodeSpec {
                kind: SUBGRAPH.into(),
                inputs: vec![Port::new("i", DataKind::Control)],
                outputs: vec![Port::new("o", DataKind::Control)],
                ..spec("s", DataKind::Control)
            })
            .unwrap();
        let sub = g.node(s).unwrap().subgraph.as_deref().unwrap();
        let (pin, pout) = (sub.inputs, sub.outputs);
        wire(&mut g, pin, 0, pout, 0);
        wire(&mut g, a, 0, s, 0);
        wire(&mut g, s, 0, z, 0);
        assert_eq!(g.flattened().edges, vec![Edge { from: Socket { node: a, port: 0 }, to: Socket { node: z, port: 0 } }]);
        // two pass-through subgraphs feeding each other in a ring resolve to nothing, not forever
        let t = g
            .add_node(NodeSpec {
                kind: SUBGRAPH.into(),
                inputs: vec![Port::new("i", DataKind::Control)],
                outputs: vec![Port::new("o", DataKind::Control)],
                ..spec("t", DataKind::Control)
            })
            .unwrap();
        let sub = g.node(t).unwrap().subgraph.as_deref().unwrap();
        let (tin, tout) = (sub.inputs, sub.outputs);
        wire(&mut g, tin, 0, tout, 0);
        g.disconnect(Edge { from: Socket { node: a, port: 0 }, to: Socket { node: s, port: 0 } }).unwrap();
        wire(&mut g, t, 0, s, 0);
        wire(&mut g, s, 0, t, 0);
        assert!(g.flattened().edges.is_empty());
        // expanding joins the pass-through too
        let mut h = Graph::new();
        let a = h.add_node(spec("a", DataKind::Control)).unwrap();
        let z = h.add_node(spec("z", DataKind::Control)).unwrap();
        let s = h
            .add_node(NodeSpec {
                kind: SUBGRAPH.into(),
                inputs: vec![Port::new("i", DataKind::Control)],
                outputs: vec![Port::new("o", DataKind::Control)],
                ..spec("s", DataKind::Control)
            })
            .unwrap();
        let sub = h.node(s).unwrap().subgraph.as_deref().unwrap();
        let (pin, pout) = (sub.inputs, sub.outputs);
        wire(&mut h, pin, 0, pout, 0);
        wire(&mut h, a, 0, s, 0);
        wire(&mut h, s, 0, z, 0);
        h.expand(s).unwrap();
        assert_eq!(h.edges(), &[Edge { from: Socket { node: a, port: 0 }, to: Socket { node: z, port: 0 } }]);
    }

    #[test]
    fn an_expand_that_cannot_join_a_wire_is_refused_whole() {
        let mut g = Graph::new();
        let a = g.add_node(spec("a", DataKind::Audio)).unwrap();
        let z = g.add_node(spec("z", DataKind::Control)).unwrap();
        let s = g
            .add_node(NodeSpec { kind: SUBGRAPH.into(), inputs: vec![Port::new("i", DataKind::Any)], outputs: vec![], ..spec("s", DataKind::Control) })
            .unwrap();
        g.add_port(s, true, "o", DataKind::Any).unwrap();
        let sub = g.node(s).unwrap().subgraph.as_deref().unwrap();
        let (pin, pout) = (sub.inputs, sub.outputs);
        wire(&mut g, pin, 0, pout, 0);
        wire(&mut g, a, 0, s, 0);
        wire(&mut g, s, 0, z, 0);
        let before = g.clone();
        assert!(matches!(g.expand(s), Err(GraphError::KindMismatch(DataKind::Audio, DataKind::Control))));
        assert_eq!(g, before);
    }

    #[test]
    fn hostile_trees_are_refused_on_load() {
        // a subgraph nested one level deeper than the limit
        let mut g = Graph::new();
        let mut scope = None;
        for _ in 0..limits::MAX_SUBGRAPH_DEPTH {
            scope = Some(g.add_node_in(scope, NodeSpec { kind: SUBGRAPH.into(), ..spec("s", DataKind::Control) }).unwrap());
        }
        assert_eq!(g.depth(), limits::MAX_SUBGRAPH_DEPTH);
        let ok = serde_json::to_string(&g).unwrap();
        assert!(serde_json::from_str::<Graph>(&ok).unwrap().sanitized().is_ok());
        assert!(g.add_node_in(scope, NodeSpec { kind: SUBGRAPH.into(), ..spec("s", DataKind::Control) }).is_err(), "an edit cannot go deeper");
        let leaf = g.add_node_in(scope, spec("leaf", DataKind::Control)).unwrap();
        assert!(g.collapse(&[leaf], "x").is_err(), "nor can a collapse");
        // a file can say anything: nest the deepest graph once more by hand
        let mut v: serde_json::Value = serde_json::from_str(&ok).unwrap();
        let copy = v.clone();
        let mut at = &mut v;
        for _ in 0..limits::MAX_SUBGRAPH_DEPTH {
            let (_, node) = at["nodes"].as_object_mut().unwrap().iter_mut().find(|(_, n)| n.get("subgraph").is_some()).unwrap();
            at = &mut node["subgraph"]["graph"];
        }
        let deepest = at.clone();
        at["nodes"]["9999"] = serde_json::json!({"id": 9999, "kind": SUBGRAPH, "name": "x", "clock": "event",
            "subgraph": {"graph": deepest, "inputs": 0, "outputs": 0}});
        assert!(matches!(serde_json::from_value::<Graph>(v).unwrap().sanitized(), Err(GraphError::Full("subgraph depth"))));
        // an id used at two depths
        let mut w = copy;
        let top = w["nodes"].as_object().unwrap().keys().next().unwrap().clone();
        let inner = w["nodes"][&top]["subgraph"]["graph"]["nodes"].as_object_mut().unwrap();
        let first = inner.keys().next().unwrap().clone();
        let mut dup = inner[&first].clone();
        dup["id"] = serde_json::json!(top.parse::<u64>().unwrap());
        inner.insert(top.clone(), dup);
        assert!(matches!(serde_json::from_value::<Graph>(w).unwrap().sanitized(), Err(GraphError::Duplicate(_))));
    }

    #[test]
    fn ports_follow_the_port_nodes_on_load() {
        let (mut g, [_, b, _]) = chain();
        let s = g.collapse(&[b], "S").unwrap();
        let mut v = serde_json::to_value(&g).unwrap();
        v["nodes"][s.0.to_string()]["inputs"] = serde_json::json!([]);
        v["nodes"][s.0.to_string()]["kind"] = serde_json::json!("audio.osc");
        let back = serde_json::from_value::<Graph>(v).unwrap().sanitized().unwrap();
        assert_eq!(back, g, "the node's ports and type come back from its subgraph");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]

        /// Collapsing any selection (and then part of the rest, around the first subgraph) never
        /// changes the graph that runs, survives a save, and expanding puts the graph back.
        #[test]
        fn collapse_is_invisible_to_what_runs(
            n in 2usize..10,
            wires in proptest::collection::vec((0usize..10, 0u16..2, 0usize..10, 0u16..2), 0..30),
            first in any::<u16>(),
            second in any::<u16>(),
        ) {
            let mut g = Graph::new();
            let ids: Vec<NodeId> = (0..n).map(|i| g.add_node(NodeSpec { pos: [i as f32 * 50.0, (i % 3) as f32 * 40.0], ..spec("n", DataKind::Control) }).unwrap()).collect();
            for (a, ap, b, bp) in wires {
                let _ = g.connect(Edge { from: Socket { node: ids[a % n], port: ap }, to: Socket { node: ids[b % n], port: bp } });
            }
            let before = g.clone();
            let pick = |mask: u16, from: &[NodeId]| -> Vec<NodeId> { from.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, id)| *id).collect() };
            let sel = pick(first, &ids);
            prop_assume!(!sel.is_empty());
            let s = g.collapse(&sel, "S").unwrap();
            prop_assert_eq!(edge_set(&g.flattened().edges), edge_set(before.edges()));
            let mut top: Vec<NodeId> = g.nodes().map(|n| n.id).collect();
            top.sort();
            let again = pick(second, &top);
            let outer = if again.is_empty() { None } else { Some(g.collapse(&again, "T").unwrap()) };
            prop_assert_eq!(edge_set(&g.flattened().edges), edge_set(before.edges()));
            let flat_ids: BTreeSet<NodeId> = g.flattened().nodes.keys().copied().collect();
            prop_assert_eq!(flat_ids, ids.iter().copied().collect::<BTreeSet<_>>());
            let saved = serde_json::to_string(&g).unwrap();
            let loaded = serde_json::from_str::<Graph>(&saved).unwrap().sanitized().unwrap();
            prop_assert_eq!(&loaded, &g);
            if let Some(t) = outer {
                g.expand(t).unwrap();
            }
            g.expand(s).unwrap();
            prop_assert_eq!(edge_set(g.edges()), edge_set(before.edges()));
            for id in &ids {
                let (p, q) = (g.node(*id).unwrap().pos, before.node(*id).unwrap().pos);
                prop_assert!((p[0] - q[0]).abs() < 0.01 && (p[1] - q[1]).abs() < 0.01);
            }
            prop_assert_eq!(g.depth(), 0);
        }
    }
}
