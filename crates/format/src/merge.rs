//! A three-way merge of documents for version control: two people change the same `.weave` file
//! from a common base and the merge keeps both sets of changes node by node and wire by wire,
//! naming what it could not join. Used as a merge driver by `weavecraft-cli merge`.
//!
//! The rules: a node, wire, setting or extra changed on one side only takes that side's change;
//! the same change on both sides is taken once; different changes to the same thing keep ours
//! and are reported. Nodes both sides added under the same id keep theirs under a new id.

use std::collections::{BTreeMap, BTreeSet};

use weavecraft_graph::{Document, Edge, Graph, Node, NodeId};

/// The merged document and what conflicted (empty for a clean merge).
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    pub doc: Document,
    pub conflicts: Vec<String>,
}

/// Three-way choice for one value: `None` means both sides changed it differently (ours kept).
fn pick<T: Clone + PartialEq>(base: &T, ours: &T, theirs: &T) -> (T, bool) {
    if ours == base || ours == theirs {
        (theirs.clone(), false)
    } else if theirs == base {
        (ours.clone(), false)
    } else {
        (ours.clone(), true)
    }
}

/// Merges `ours` and `theirs`, both changed from `base`.
pub fn merge(base: &Document, ours: &Document, theirs: &Document) -> Merged {
    let mut conflicts = Vec::new();
    let map = |d: &Document| -> BTreeMap<NodeId, Node> { d.graph.nodes().map(|n| (n.id, n.clone())).collect() };
    let (b, o, t) = (map(base), map(ours), map(theirs));
    let mut nodes = o.clone();
    // theirs' ids that land on another id in the result
    let mut renumber: BTreeMap<NodeId, NodeId> = BTreeMap::new();
    // above every id on every side, inside subgraphs too (a subgraph node merges as one value)
    let deep = |d: &Document| d.graph.all_nodes().into_iter().map(|n| n.id.0).max();
    let mut next = [deep(base), deep(ours), deep(theirs)].into_iter().flatten().max().map_or(0, |m| m.saturating_add(1));
    for (id, tn) in &t {
        match (b.get(id), o.get(id)) {
            (Some(bn), Some(on)) => {
                let (n, clash) = pick(bn, on, tn);
                if clash {
                    conflicts.push(format!("node {} ({}) changed on both sides; ours is kept", id.0, on.name));
                }
                nodes.insert(*id, n);
            }
            (Some(bn), None) => {
                if tn != bn {
                    conflicts.push(format!("node {} ({}) was deleted here and changed there; it stays deleted", id.0, tn.name));
                }
            }
            (None, Some(on)) if on != tn => {
                let fresh = NodeId(next);
                next = next.saturating_add(1);
                renumber.insert(*id, fresh);
                nodes.insert(fresh, Node { id: fresh, ..tn.clone() });
            }
            (None, Some(_)) => {}
            (None, None) => {
                nodes.insert(*id, tn.clone());
            }
        }
    }
    for (id, bn) in &b {
        if t.contains_key(id) {
            continue;
        }
        // theirs deleted it
        match o.get(id) {
            Some(on) if on == bn => {
                nodes.remove(id);
            }
            Some(on) => conflicts.push(format!("node {} ({}) was changed here and deleted there; ours is kept", id.0, on.name)),
            None => {}
        }
    }
    // wires: ours, plus what theirs added, less what theirs removed
    let re = |e: &Edge| -> Edge {
        let mut e = *e;
        if let Some(n) = renumber.get(&e.from.node) {
            e.from.node = *n;
        }
        if let Some(n) = renumber.get(&e.to.node) {
            e.to.node = *n;
        }
        e
    };
    let set =
        |d: &Document| -> BTreeSet<(u64, u16, u64, u16)> { d.graph.edges().iter().map(|e| (e.from.node.0, e.from.port, e.to.node.0, e.to.port)).collect() };
    let (be, te) = (set(base), set(theirs));
    let mut edges: Vec<Edge> = ours
        .graph
        .edges()
        .iter()
        .filter(|e| {
            !(be.contains(&(e.from.node.0, e.from.port, e.to.node.0, e.to.port)) && !te.contains(&(e.from.node.0, e.from.port, e.to.node.0, e.to.port)))
        })
        .copied()
        .collect();
    for e in theirs.graph.edges() {
        if !be.contains(&(e.from.node.0, e.from.port, e.to.node.0, e.to.port)) {
            let e = re(e);
            if !edges.contains(&e) {
                edges.push(e);
            }
        }
    }
    let mut graph = Graph::new();
    for n in nodes.into_values() {
        let (id, name) = (n.id, n.name.clone());
        if let Err(e) = graph.insert(n) {
            conflicts.push(format!("node {} ({name}) could not be kept: {e}", id.0));
        }
    }
    for e in edges {
        if graph.node(e.from.node).is_none() || graph.node(e.to.node).is_none() {
            continue; // a wire to a node that is gone goes with it
        }
        if let Err(err) = graph.connect(e) {
            conflicts.push(format!("a wire from node {} to node {} could not be kept: {err}", e.from.node.0, e.to.node.0));
        }
    }
    let mut doc = Document { graph, ..ours.clone() };
    let mut field = |what: &str, clash: bool| {
        if clash {
            conflicts.push(format!("the {what} changed on both sides; ours is kept"));
        }
    };
    let (title, c) = pick(&base.title, &ours.title, &theirs.title);
    doc.title = title;
    field("title", c);
    let (transport, c) = pick(&base.transport, &ours.transport, &theirs.transport);
    doc.transport = transport;
    field("transport", c);
    let (workspace, c) = pick(&base.workspace, &ours.workspace, &theirs.workspace);
    doc.workspace = workspace;
    field("workspace", c);
    let (extras, c) = pick(&base.extras, &ours.extras, &theirs.extras);
    doc.extras = extras;
    field("macros, snapshots, links and other extras", c);
    Merged { doc, conflicts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_core::{Clock, DataKind};
    use weavecraft_graph::{NodeSpec, Port, Socket};

    fn add(d: &mut Document, kind: &str) -> NodeId {
        let spec = NodeSpec {
            kind: kind.into(),
            name: kind.into(),
            clock: Clock::Control,
            inputs: vec![Port::new("in", DataKind::Control)],
            outputs: vec![Port::new("out", DataKind::Control)],
            params: Default::default(),
            pos: [0.0, 0.0],
        };
        d.graph.add_node(spec).unwrap()
    }

    fn wire(d: &mut Document, a: NodeId, b: NodeId) {
        d.graph.connect(Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } }).unwrap();
    }

    fn base() -> (Document, NodeId, NodeId) {
        let mut d = Document::new("Set");
        let a = add(&mut d, "control.lfo");
        let b = add(&mut d, "control.map");
        (d, a, b)
    }

    #[test]
    fn changes_on_different_things_are_all_kept() {
        let (base, a, b) = base();
        let mut ours = base.clone();
        ours.graph.set_param(a, "rate", Some(2.0)).unwrap();
        wire(&mut ours, a, b);
        let mut theirs = base.clone();
        theirs.graph.set_param(b, "out_max", Some(9.0)).unwrap();
        theirs.title = "Renamed".into();
        let c = add(&mut theirs, "control.smooth");
        wire(&mut theirs, b, c);
        let m = merge(&base, &ours, &theirs);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        let g = &m.doc.graph;
        assert_eq!(g.node(a).and_then(|n| n.params.get("rate")), Some(&2.0));
        assert_eq!(g.node(b).and_then(|n| n.params.get("out_max")), Some(&9.0));
        assert!(g.node(c).is_some());
        assert_eq!(g.edges().len(), 2);
        assert_eq!(m.doc.title, "Renamed");
    }

    #[test]
    fn both_sides_adding_a_node_keep_both_and_rewire_theirs() {
        let (base, a, _) = base();
        let mut ours = base.clone();
        let x = add(&mut ours, "control.value");
        let mut theirs = base.clone();
        let y = add(&mut theirs, "control.smooth");
        wire(&mut theirs, a, y);
        assert_eq!(x, y, "both sides handed out the same new id");
        let m = merge(&base, &ours, &theirs);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        assert_eq!(m.doc.graph.node_count(), 4);
        let smooth = m.doc.graph.nodes().find(|n| n.kind == "control.smooth").unwrap().id;
        assert_ne!(smooth, x);
        assert_eq!(m.doc.graph.edges()[0].to.node, smooth, "their wire follows their node");
    }

    #[test]
    fn clashing_changes_keep_ours_and_are_named() {
        let (base, a, b) = base();
        let mut ours = base.clone();
        ours.graph.set_param(a, "rate", Some(2.0)).unwrap();
        ours.graph.set_param(b, "in_max", Some(4.0)).unwrap();
        let mut theirs = base.clone();
        theirs.graph.set_param(a, "rate", Some(3.0)).unwrap();
        theirs.graph.remove_node(b).unwrap();
        let m = merge(&base, &ours, &theirs);
        assert_eq!(m.conflicts.len(), 2, "{:?}", m.conflicts);
        assert_eq!(m.doc.graph.node(a).and_then(|n| n.params.get("rate")), Some(&2.0));
        assert!(m.doc.graph.node(b).is_some());
        // a deletion on one side and no change on the other is clean
        let mut theirs = base.clone();
        theirs.graph.remove_node(b).unwrap();
        let m = merge(&base, &base, &theirs);
        assert!(m.conflicts.is_empty() && m.doc.graph.node(b).is_none());
    }
}

/// The name the merge driver goes by in git's configuration.
pub const DRIVER: &str = "weavecraft";

/// Sets a git working copy at `repo` up to merge `.weave` files with this merge: a
/// `.gitattributes` line, and the driver in the repository's own configuration (`.git/config`)
/// running `command` (for example `weavecraft-cli merge %O %A %B`). What is already there is
/// kept; returns the files written.
pub fn install_driver(repo: &std::path::Path, command: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let git = repo.join(".git");
    if !git.is_dir() {
        return Err(format!("{} is not the top of a git working copy (no .git folder)", repo.display()));
    }
    let mut written = Vec::new();
    let attributes = repo.join(".gitattributes");
    let line = format!("*.weave merge={DRIVER}");
    let old = std::fs::read_to_string(&attributes).unwrap_or_default();
    if !old.lines().any(|l| l.trim() == line) {
        let mut new = old.clone();
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str(&line);
        new.push('\n');
        craft_atomic::atomic_write(&attributes, new.as_bytes()).map_err(|e| format!("{}: {e}", attributes.display()))?;
        written.push(attributes);
    }
    let config = git.join("config");
    let old = std::fs::read_to_string(&config).map_err(|e| format!("{}: {e}", config.display()))?;
    let section = format!("[merge \"{DRIVER}\"]");
    if !old.contains(&section) {
        let mut new = old;
        if !new.ends_with('\n') {
            new.push('\n');
        }
        // git reads the driver's command line as given; quotes inside would break it
        let command = command.replace(['"', '\n', '\r'], "");
        new.push_str(&format!("{section}\n\tname = WeaveCraft document merge\n\tdriver = {command}\n"));
        craft_atomic::atomic_write(&config, new.as_bytes()).map_err(|e| format!("{}: {e}", config.display()))?;
        written.push(config);
    }
    Ok(written)
}

#[cfg(test)]
mod driver_tests {
    use super::*;

    #[test]
    fn the_driver_is_set_up_once() {
        let repo = std::env::temp_dir().join(format!("weavecraft-merge-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        assert!(install_driver(&repo, "x").is_err(), "not a git working copy");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        assert_eq!(install_driver(&repo, "weavecraft-cli merge %O %A %B").unwrap().len(), 2);
        assert!(install_driver(&repo, "weavecraft-cli merge %O %A %B").unwrap().is_empty(), "nothing twice");
        let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        assert!(config.contains("driver = weavecraft-cli merge %O %A %B") && config.contains("bare = false"));
        let _ = std::fs::remove_dir_all(&repo);
    }
}
