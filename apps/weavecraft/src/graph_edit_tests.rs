//! UI tests for the node editor's selection box, multi-selection, resizing, the arrange tools,
//! the clipboard and groups. Pointer gestures and keys are sent as events; the accessibility
//! check is on.

use egui::{Event, Key, Modifiers, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::NodeId;

use crate::Cli;
use crate::app::WeaveApp;

fn harness(cli: Cli) -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), cli);
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn add(h: &mut Harness<'static, WeaveApp>, pos: [f32; 2]) -> NodeId {
    let node = weavecraft_nodes::spec("data.note", pos).unwrap();
    match h.state_mut().apply(Command::AddNode { node }) {
        Some(Applied::Node(id)) => id,
        other => panic!("no node: {other:?}"),
    }
}

/// The window point of the editor point `p`.
fn screen(h: &Harness<'static, WeaveApp>, p: [f32; 2]) -> Pos2 {
    let r = h.get_by_label("Node graph").rect();
    let g = &h.state().graph;
    r.min + g.pan + vec2(p[0], p[1]) * g.zoom
}

/// The node's box in window points, as the editor draws it.
fn node_rect(h: &Harness<'static, WeaveApp>, id: NodeId) -> egui::Rect {
    let n = h.state().session.document().graph.node(id).cloned().unwrap();
    let min = screen(h, n.pos);
    egui::Rect::from_min_size(min, crate::graph_view::node_dims(&n) * h.state().graph.zoom)
}

fn pos(h: &Harness<'static, WeaveApp>, id: NodeId) -> [f32; 2] {
    h.state().session.document().graph.node(id).unwrap().pos
}

/// Presses at `from`, moves to `to` and lets go, with `mods` held.
fn drag(h: &mut Harness<'static, WeaveApp>, from: Pos2, to: Pos2, mods: Modifiers) {
    h.event(Event::ModifiersChanged(mods));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    h.hover_at(from.lerp(to, 0.5));
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

/// Puts the pointer over an empty part of the editor, so its keys listen.
fn point_at_graph(h: &mut Harness<'static, WeaveApp>) {
    let r = h.get_by_label("Node graph").rect();
    h.hover_at(r.left_top() + vec2(8.0, 8.0));
    h.run();
}

fn three_nodes(h: &mut Harness<'static, WeaveApp>) -> [NodeId; 3] {
    [add(h, [40.0, 140.0]), add(h, [440.0, 164.0]), add(h, [100.0, 440.0])]
}

#[test]
fn a_box_on_the_background_selects_what_it_touches_shift_adds_and_ctrl_toggles() {
    let mut h = harness(Cli::default());
    let [a, b, c] = three_nodes(&mut h);
    h.run();
    // a box over the first node only
    let (from, to) = (screen(&h, [10.0, 110.0]), screen(&h, [120.0, 160.0]));
    drag(&mut h, from, to, Modifiers::NONE);
    assert_eq!(h.state().selection(), vec![a]);
    // Shift adds the third
    let (from, to) = (screen(&h, [60.0, 420.0]), screen(&h, [160.0, 460.0]));
    drag(&mut h, from, to, Modifiers::SHIFT);
    assert_eq!(h.state().selection(), vec![a, c]);
    // Ctrl toggles: the first goes, the second comes
    let (from, to) = (screen(&h, [10.0, 110.0]), screen(&h, [470.0, 180.0]));
    drag(&mut h, from, to, Modifiers::COMMAND);
    assert_eq!(h.state().selection(), vec![b, c]);
    assert!(h.state().session.history().iter().all(|l| *l == "Add Node"), "selecting is not an undo step");
}

#[test]
fn select_all_and_none_by_keys_and_delete_takes_the_selection_as_one_step() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    let count = h.state().session.document().graph.node_count();
    point_at_graph(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    assert_eq!(h.state().selection().len(), count);
    h.key_press(Key::Escape);
    h.run();
    let focus = h.ctx.memory(|m| m.focused());
    assert!(
        h.state().selection().is_empty(),
        "Escape clears the selection (status {:?}, focus {focus:?}, wire {:?})",
        h.state().status,
        h.state().graph.pending
    );
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.document().graph.is_empty());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), count, "one undo brings every node back");
}

#[test]
fn dragging_one_selected_node_moves_the_whole_selection_as_one_step() {
    let mut h = harness(Cli::default());
    let [a, b, c] = three_nodes(&mut h);
    h.state_mut().set_selection([a, b]);
    h.run();
    let before = h.state().session.history().len();
    let (pa, pb, pc) = (pos(&h, a), pos(&h, b), pos(&h, c));
    let head = node_rect(&h, a).left_top() + vec2(40.0, 10.0);
    drag(&mut h, head, head + vec2(96.0, 48.0), Modifiers::NONE);
    let (na, nb) = (pos(&h, a), pos(&h, b));
    assert!(na[0] > pa[0] && na[1] > pa[1], "the grabbed node moved");
    assert!(((na[0] - pa[0]) - (nb[0] - pb[0])).abs() < 1e-3 && ((na[1] - pa[1]) - (nb[1] - pb[1])).abs() < 1e-3, "both by the same amount");
    assert_eq!(pos(&h, c), pc, "the unselected node stays");
    assert_eq!(h.state().session.history().len(), before + 1, "one step");
    assert_eq!(h.state().session.undo_label(), Some("Move Nodes"));
}

#[test]
fn dragging_a_corner_resizes_a_node_down_to_its_minimum_and_undo_puts_it_back() {
    let mut h = harness(Cli::default());
    let [a, _, _] = three_nodes(&mut h);
    h.run();
    let r = node_rect(&h, a);
    drag(&mut h, r.right_bottom(), r.right_bottom() + vec2(120.0, 60.0), Modifiers::NONE);
    let n = h.state().session.document().graph.node(a).cloned().unwrap();
    let size = n.size.expect("a size is stored in the document");
    assert!(size[0] > r.width() && size[1] > r.height(), "{size:?} grew from {r:?}");
    assert_eq!(h.state().session.undo_label(), Some("Resize Node"));
    // far past the top left: held at the smallest its ports allow
    let r = node_rect(&h, a);
    drag(&mut h, r.right_bottom(), r.left_top() - vec2(200.0, 200.0), Modifiers::NONE);
    let n = h.state().session.document().graph.node(a).cloned().unwrap();
    assert_eq!(crate::graph_view::node_dims(&n), crate::graph_view::min_dims(&n));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().session.document().graph.node(a).unwrap().size, None, "two undos: the size it had");
}

#[test]
fn align_and_size_keys_act_on_the_selection_as_one_step_each() {
    let mut h = harness(Cli::default());
    let ids = three_nodes(&mut h);
    h.state_mut().set_selection(ids);
    point_at_graph(&mut h);
    let wires = h.state().graph.wires;
    // one node wider than the others, so matching widths has something to do
    let at = pos(&h, ids[1]);
    h.state_mut().apply(Command::ResizeNode { id: ids[1], pos: at, size: Some([260.0, 60.0]) });
    h.run();
    let before = h.state().session.history().len();
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowLeft);
    h.run();
    let xs = ids.map(|id| pos(&h, id)[0]);
    assert!(xs.iter().all(|v| *v == xs[0]), "one left edge: {xs:?}");
    h.key_press_modifiers(Modifiers::ALT, Key::W);
    h.run();
    h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowRight);
    h.run();
    let widths: Vec<f32> = ids.iter().map(|id| crate::graph_view::node_dims(h.state().session.document().graph.node(*id).unwrap()).x).collect();
    assert!(widths.iter().all(|w| *w == widths[0]), "matched, then grown together: {widths:?}");
    assert_eq!(h.state().session.history().len(), before + 3, "one step per key");
    assert_eq!(h.state().graph.wires, wires, "Alt+W did not also cycle the wires");
}

#[test]
fn copy_and_paste_by_keys_bring_the_wires_between_the_copied_nodes() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    let e = h.state().session.document().graph.edges()[0];
    h.state_mut().set_selection([e.from.node, e.to.node]);
    point_at_graph(&mut h);
    let (nodes, wires) = {
        let g = &h.state().session.document().graph;
        (g.node_count(), g.edges().len())
    };
    h.key_press_modifiers(Modifiers::COMMAND, Key::C);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::V);
    h.run();
    let g = &h.state().session.document().graph;
    assert_eq!(g.node_count(), nodes + 2);
    assert_eq!(g.edges().len(), wires + 1, "the wire between them is copied, the others not");
    assert_eq!(h.state().selection().len(), 2, "the copies are selected");
    assert!(!h.state().selection().contains(&e.from.node));
    assert_eq!(h.state().session.undo_label(), Some("Paste Nodes"));
}

#[test]
fn a_group_made_by_keys_moves_its_nodes_by_its_title_and_ungroups() {
    let mut h = harness(Cli::default());
    let [a, b, c] = three_nodes(&mut h);
    h.state_mut().set_selection([a, b]);
    point_at_graph(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    h.run();
    let g = h.state().session.document().extras.groups.first().cloned().expect("a group");
    assert_eq!(h.state().graph.group, Some(g.id), "the new group is selected");
    assert!(h.query_all_by_label(&format!("{} group", g.name)).next().is_some(), "its title is a labelled control");
    let (pa, pc) = (pos(&h, a), pos(&h, c));
    let title = screen(&h, [g.pos[0] + 40.0, g.pos[1] + 10.0]);
    drag(&mut h, title, title + vec2(120.0, 0.0), Modifiers::NONE);
    assert!(pos(&h, a)[0] > pa[0], "a node inside moved with the group");
    assert_eq!(pos(&h, c), pc, "a node outside did not");
    assert!(h.state().session.document().extras.groups[0].pos[0] > g.pos[0]);
    assert_eq!(h.state().session.undo_label(), Some("Move Group"));
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::G);
    h.run();
    assert!(h.state().session.document().extras.groups.is_empty(), "ungrouped");
    assert!(h.state().session.document().graph.node(a).is_some(), "its nodes stay");
}
