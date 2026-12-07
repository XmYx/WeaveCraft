//! Reusable components: a subgraph node saved on its own, with the parameters it shows on its
//! panel, to be put into any document again.
//!
//! A component file (`.weavecomp`) is JSON: a name, a line about it, the subgraph node (with its
//! whole inner graph) and its panel. Putting one in gives every node inside fresh ids, so the same
//! component can be used many times in one document; the panel follows the new ids. A module's
//! panel is document data ([`ModulePanel`] in [`crate::Extras::panels`]): the Inspector shows
//! those inner parameters when the module is selected, without opening it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

use crate::{Edge, Graph, GraphError, Node, NodeId, SUBGRAPH, Subgraph};

/// Parameters one module panel shows.
pub const MAX_PANEL: usize = 64;
/// Module panels one document keeps.
pub const MAX_PANELS: usize = 256;
/// The longest component file read, in bytes.
pub const MAX_COMPONENT_BYTES: u64 = 16 << 20;
/// The extension component files use.
pub const EXTENSION: &str = "weavecomp";

/// One parameter on a module's panel: an inner node's parameter and the name it shows under.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelParam {
    pub node: NodeId,
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// The panel of a module (a subgraph node): the inner parameters it shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModulePanel {
    pub node: NodeId,
    #[serde(default)]
    pub params: Vec<PanelParam>,
}

/// A component, as saved in a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Component {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// The subgraph node, with its inner graph.
    pub node: Node,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel: Vec<PanelParam>,
}

impl Component {
    /// Checks a component read from a file: a named subgraph node, its panel held to bounds and to
    /// parameters that are inside it.
    pub fn checked(mut self) -> Result<Component, GraphError> {
        self.name = clean_name(self.name.trim());
        if self.name.is_empty() {
            return Err(GraphError::Invalid("component name"));
        }
        self.about = self.about.chars().filter(|c| !c.is_control()).take(1024).collect();
        if self.node.kind != SUBGRAPH || self.node.subgraph.is_none() {
            return Err(GraphError::Invalid("a component is a subgraph node"));
        }
        // the inner graph is checked the way a document's is, on a scratch graph
        let mut scratch = Graph::default();
        scratch.insert(self.node.clone())?;
        let top = self.node.id;
        self.panel = sanitized_params(std::mem::take(&mut self.panel)).into_iter().filter(|p| p.node != top && scratch.node(p.node).is_some()).collect();
        Ok(self)
    }
}

/// Panel parameters held to their bounds: one per parameter, keys cleaned.
pub fn sanitized_params(params: Vec<PanelParam>) -> Vec<PanelParam> {
    let mut out: Vec<PanelParam> = Vec::new();
    for mut p in params.into_iter().take(MAX_PANEL * 4) {
        p.key = clean_name(&p.key);
        p.label = clean_name(&p.label);
        if !p.key.is_empty() && out.len() < MAX_PANEL && !out.iter().any(|q| q.node == p.node && q.key == p.key) {
            out.push(p);
        }
    }
    out
}

/// Module panels held to their bounds: one per module.
pub fn sanitized_panels(panels: Vec<ModulePanel>) -> Vec<ModulePanel> {
    let mut out: Vec<ModulePanel> = Vec::new();
    for mut m in panels.into_iter().take(MAX_PANELS * 4) {
        m.params = sanitized_params(std::mem::take(&mut m.params));
        if out.len() < MAX_PANELS && !out.iter().any(|k| k.node == m.node) {
            out.push(m);
        }
    }
    out
}

impl Graph {
    /// A copy of `node` with fresh ids for it and every node inside it (wires and port nodes
    /// follow), placed at `pos`, and the map from old ids to new. Nothing is added yet.
    pub fn renumbered(&self, node: &Node, pos: [f32; 2]) -> (Node, BTreeMap<NodeId, NodeId>) {
        let mut next = self.next_id;
        let mut map = BTreeMap::new();
        let mut copy = renumber(node, &mut next, &mut map);
        copy.pos = pos;
        (copy, map)
    }
}

fn renumber(node: &Node, next: &mut u64, map: &mut BTreeMap<NodeId, NodeId>) -> Node {
    let id = NodeId(*next);
    *next = next.saturating_add(1);
    map.insert(node.id, id);
    let subgraph = node.subgraph.as_ref().map(|s| {
        let mut inner = Graph::default();
        for n in s.graph.nodes.values() {
            let c = renumber(n, next, map);
            if c.subgraph.is_some() {
                inner.subs.insert(c.id);
            }
            inner.nodes.insert(c.id, c);
        }
        let new = |old: NodeId| map.get(&old).copied().unwrap_or(old);
        inner.edges = s
            .graph
            .edges
            .iter()
            .map(|e| {
                let mut e: Edge = *e;
                e.from.node = new(e.from.node);
                e.to.node = new(e.to.node);
                e
            })
            .collect();
        inner.next_id = *next;
        Box::new(Subgraph { graph: inner, inputs: new(s.inputs), outputs: new(s.outputs) })
    });
    Node { id, subgraph, ..node.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeSpec, Port, Socket};
    use weavecraft_core::{Clock, DataKind};

    fn module() -> (Graph, NodeId, NodeId) {
        let mut g = Graph::default();
        let spec = |kind: &str| NodeSpec {
            kind: kind.into(),
            name: kind.into(),
            clock: Clock::Control,
            inputs: vec![Port::new("in", DataKind::Control)],
            outputs: vec![Port::new("out", DataKind::Control)],
            params: [("gain".to_string(), 0.5)].into_iter().collect(),
            pos: [0.0, 0.0],
        };
        let a = g.add_node(spec("control.value")).unwrap();
        let b = g.add_node(spec("control.math")).unwrap();
        g.connect(Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } }).unwrap();
        let s = g.collapse(&[a, b], "Module").unwrap();
        (g, s, a)
    }

    fn inner_edges(g: &Graph, s: NodeId) -> usize {
        g.node(s).and_then(|n| n.subgraph.as_ref()).map_or(0, |x| x.graph.edges().len())
    }

    #[test]
    fn a_component_goes_in_twice_with_fresh_ids_and_its_wires_and_panel_follow() {
        let (mut g, s, a) = module();
        let node = g.node(s).cloned().unwrap();
        let c = Component { name: "Module".into(), about: String::new(), node, panel: vec![PanelParam { node: a, key: "gain".into(), label: "Gain".into() }] }
            .checked()
            .unwrap();
        assert_eq!(c.panel.len(), 1, "the panel names a parameter inside");
        let before = g.total_nodes();
        for k in 0..2 {
            let (copy, map) = g.renumbered(&c.node, [100.0 * k as f32, 0.0]);
            let id = copy.id;
            g.insert(copy).unwrap();
            assert!(map.get(&a).is_some_and(|n| g.node(*n).is_some()), "the panel's node is found under its new id");
            assert_eq!(inner_edges(&g, id), inner_edges(&g, s), "the wires inside came along");
        }
        assert_eq!(g.total_nodes(), before * 3, "two more copies, every node in them new");
    }

    #[test]
    fn a_component_that_is_not_a_module_or_names_outside_parameters_is_refused_or_trimmed() {
        let (g, s, a) = module();
        let node = g.node(s).cloned().unwrap();
        let plain = g.node(a).cloned().unwrap();
        assert!(Component { name: "x".into(), about: String::new(), node: plain, panel: vec![] }.checked().is_err());
        assert!(Component { name: " ".into(), about: String::new(), node: node.clone(), panel: vec![] }.checked().is_err());
        let c = Component {
            name: "x".into(),
            about: "\u{1}fine".into(),
            node,
            panel: vec![PanelParam { node: NodeId(999), key: "k".into(), label: String::new() }],
        }
        .checked()
        .unwrap();
        assert!(c.panel.is_empty() && c.about == "fine");
    }
}
