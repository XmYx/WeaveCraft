//! How nodes sit in the node editor beyond their position: the size a user dragged a node to,
//! groups (titled, coloured frames around nodes) and the batch moves the editor's selection and
//! its align tools make. Plain data with bounds, like the rest of the document.

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

use crate::{Graph, GraphError, NodeId, finite_pos};

/// The smallest side a node or a group may have, in editor units. The editor keeps its own,
/// larger minimum from a node's ports; this one only keeps a hostile file sane.
pub const MIN_SIDE: f32 = 16.0;
/// The largest side a node or a group may have, in editor units.
pub const MAX_SIDE: f32 = 20_000.0;
/// Groups in one document.
pub const MAX_GROUPS: usize = 256;
/// The group colours: an index into the theme's group swatches, so every theme can draw them.
pub const GROUP_COLOURS: u8 = 8;

/// A size held to [`MIN_SIDE`]..[`MAX_SIDE`], non-finite sides made the smallest.
pub fn clean_size(s: [f32; 2]) -> [f32; 2] {
    let f = |v: f32| if v.is_finite() { v.clamp(MIN_SIDE, MAX_SIDE) } else { MIN_SIDE };
    [f(s[0]), f(s[1])]
}

/// A group's id, unique within its document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupId(pub u32);

/// A titled, coloured frame in the node editor. The nodes inside it move with it; which those
/// are is decided by where they sit when it moves, so a group never holds a stale node id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// Given by the engine when the group is added.
    #[serde(default)]
    pub id: GroupId,
    pub name: String,
    /// One of [`GROUP_COLOURS`] theme swatches.
    #[serde(default)]
    pub colour: u8,
    /// The top left corner, in editor units.
    pub pos: [f32; 2],
    pub size: [f32; 2],
}

impl Group {
    /// The group with its name cleaned, its colour a swatch and its box finite and bounded.
    pub fn sanitized(mut self) -> Group {
        self.name = clean_name(&self.name);
        self.colour %= GROUP_COLOURS;
        self.pos = finite_pos(self.pos);
        self.size = clean_size(self.size);
        self
    }

    /// Whether the editor point `p` is inside the frame.
    pub fn contains(&self, p: [f32; 2]) -> bool {
        p[0] >= self.pos[0] && p[1] >= self.pos[1] && p[0] <= self.pos[0] + self.size[0] && p[1] <= self.pos[1] + self.size[1]
    }
}

/// One node's new place, for a move of several nodes as one step.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeMove {
    pub id: NodeId,
    pub pos: [f32; 2],
}

/// One node's new place and size, for resizing and the align tools; `size: None` fits the node
/// to its content.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeFrame {
    pub id: NodeId,
    pub pos: [f32; 2],
    #[serde(default)]
    pub size: Option<[f32; 2]>,
}

impl Graph {
    /// Sets a node's size (`None`: fit its content) and returns the size it had.
    pub fn set_size(&mut self, id: NodeId, size: Option<[f32; 2]>) -> Result<Option<[f32; 2]>, GraphError> {
        let node = self.nodes.get_mut(&id).ok_or(GraphError::NoNode(id))?;
        Ok(std::mem::replace(&mut node.size, size.map(clean_size)))
    }

    /// Puts each node at its frame; all or nothing. Returns what each was, in the same order.
    pub fn set_frames(&mut self, frames: &[NodeFrame]) -> Result<Vec<NodeFrame>, GraphError> {
        if let Some(f) = frames.iter().find(|f| !self.nodes.contains_key(&f.id)) {
            return Err(GraphError::NoNode(f.id));
        }
        let mut before = Vec::with_capacity(frames.len());
        for f in frames {
            if let Some(node) = self.nodes.get_mut(&f.id) {
                before.push(NodeFrame { id: f.id, pos: node.pos, size: node.size });
                node.pos = finite_pos(f.pos);
                node.size = f.size.map(clean_size);
            }
        }
        Ok(before)
    }

    /// Moves each node; all or nothing. Returns where each was, in the same order.
    pub fn move_nodes(&mut self, moves: &[NodeMove]) -> Result<Vec<NodeMove>, GraphError> {
        if let Some(m) = moves.iter().find(|m| !self.nodes.contains_key(&m.id)) {
            return Err(GraphError::NoNode(m.id));
        }
        let mut before = Vec::with_capacity(moves.len());
        for m in moves {
            if let Some(node) = self.nodes.get_mut(&m.id) {
                before.push(NodeMove { id: m.id, pos: node.pos });
                node.pos = finite_pos(m.pos);
            }
        }
        Ok(before)
    }
}

/// Groups with bounds held: at most [`MAX_GROUPS`], each sanitized, ids unique (a repeated id
/// gets a fresh one).
pub fn sanitized_groups(groups: Vec<Group>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for mut g in groups.into_iter().take(MAX_GROUPS).map(Group::sanitized) {
        if out.iter().any(|o| o.id == g.id) {
            g.id = next_group_id(&out);
        }
        out.push(g);
    }
    out
}

/// An id no group in `groups` has.
pub fn next_group_id(groups: &[Group]) -> GroupId {
    GroupId(groups.iter().map(|g| g.id.0.saturating_add(1)).max().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeSpec;
    use weavecraft_core::Clock;

    fn node(g: &mut Graph) -> NodeId {
        g.add_node(NodeSpec {
            kind: "t.n".into(),
            name: "n".into(),
            clock: Clock::Control,
            inputs: vec![],
            outputs: vec![],
            params: Default::default(),
            pos: [0.0, 0.0],
        })
        .unwrap()
    }

    #[test]
    fn hostile_sizes_and_groups_are_held_to_bounds() {
        let mut g = Graph::new();
        let a = node(&mut g);
        g.set_size(a, Some([f32::NAN, 1.0e12])).unwrap();
        let s = g.node(a).unwrap().size.unwrap();
        assert!(s[0] >= MIN_SIDE && s[1] <= MAX_SIDE, "{s:?}");
        let groups = vec![
            Group { id: GroupId(3), name: "a\u{7}".into(), colour: 200, pos: [f32::INFINITY, 0.0], size: [-5.0, 5.0] },
            Group { id: GroupId(3), name: "b".into(), ..Group::default() },
        ];
        let out = sanitized_groups(groups);
        assert_ne!(out[0].id, out[1].id, "ids stay unique");
        assert!(out[0].colour < GROUP_COLOURS && out[0].pos[0].is_finite() && out[0].size[0] >= MIN_SIDE);
        assert!(sanitized_groups(vec![Group::default(); MAX_GROUPS + 5]).len() <= MAX_GROUPS);
    }

    #[test]
    fn a_batch_move_naming_a_missing_node_changes_nothing() {
        let mut g = Graph::new();
        let a = node(&mut g);
        let before = g.clone();
        assert!(g.move_nodes(&[NodeMove { id: a, pos: [5.0, 5.0] }, NodeMove { id: NodeId(99), pos: [1.0, 1.0] }]).is_err());
        assert!(g.set_frames(&[NodeFrame { id: a, pos: [5.0, 5.0], size: None }, NodeFrame { id: NodeId(99), pos: [0.0, 0.0], size: None }]).is_err());
        assert_eq!(g, before);
    }
}
