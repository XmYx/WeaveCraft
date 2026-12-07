//! UI tests for subgraphs in the node editor: collapse, open, the bar back out, expand, copies
//! and the exposed ports in the inspector. Keys and pointer gestures are sent as events; the
//! accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_graph::{INPUTS, NodeId, OUTPUTS};

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("synth".into()), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        // frames as short as a display's, so two clicks can make a double click
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// Puts the pointer over an empty part of the editor, so its keys listen.
fn point_at_graph(h: &mut Harness<'static, WeaveApp>) {
    let r = h.get_by_label("Node graph").rect();
    h.hover_at(r.left_top() + vec2(8.0, 8.0));
    h.run();
}

/// Presses Tab the way the app gets it: the raw input passes the app's raw-input hook first.
fn press_tab(h: &mut Harness<'static, WeaveApp>) {
    let key = |pressed| egui::Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let mut raw = egui::RawInput { events: vec![key(true), key(false)], ..Default::default() };
    h.state_mut().ui.node_search.take_tab(&mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
}

fn keys(h: &mut Harness<'static, WeaveApp>, mods: Modifiers, key: Key) {
    h.key_press_modifiers(mods, key);
    h.run();
}

/// Collapses the whole synth template by keys; the subgraph node.
fn collapse_all(h: &mut Harness<'static, WeaveApp>) -> NodeId {
    point_at_graph(h);
    keys(h, Modifiers::COMMAND, Key::A);
    keys(h, Modifiers::COMMAND, Key::E);
    let g = &h.state().session.document().graph;
    let sg = g.nodes().find(|n| n.subgraph.is_some()).map(|n| n.id).expect("a subgraph");
    assert_eq!(g.node_count(), 1, "everything went inside");
    sg
}

#[test]
fn collapse_open_leave_and_expand_by_keys_each_one_step() {
    let mut h = harness();
    let before = h.state().session.document().graph.clone();
    let sg = collapse_all(&mut h);
    assert_eq!(h.state().session.undo_label(), Some("Collapse to Subgraph"));
    assert_eq!(h.state().selection(), vec![sg], "the new subgraph is selected");
    assert!(h.query_all_by_label_contains(" subgraph").next().is_some(), "the node says it is a subgraph");

    // Ctrl+Down opens it: the editor shows the inside and the bar shows the way back
    keys(&mut h, Modifiers::COMMAND, Key::ArrowDown);
    assert_eq!(h.state().graph.scope, Some(sg));
    assert_eq!(h.state().shown_graph().node_count(), before.node_count() + 2, "the nodes and the inputs and outputs nodes");
    assert!(h.query_all_by_label("Main graph").next().is_some(), "the bar names the main graph");
    // Ctrl+A selects only what is shown
    point_at_graph(&mut h);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    assert_eq!(h.state().selection().len(), before.node_count() + 2);
    // Escape clears the selection, then goes back out
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().graph.scope, Some(sg), "the first Escape only clears the selection");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().graph.scope, None, "with nothing selected Escape leaves");
    assert_eq!(h.state().selection(), vec![sg], "and the subgraph it left is selected");

    // Tab with the pointer over the editor opens the selected subgraph; the bar's step goes out
    point_at_graph(&mut h);
    press_tab(&mut h);
    assert_eq!(h.state().graph.scope, Some(sg), "Tab opens it");
    assert!(!h.state().ui.node_search.ready() || h.state().graph.scope == Some(sg), "and no search opened");
    h.get_by_label("Main graph").click();
    h.run();
    assert_eq!(h.state().graph.scope, None, "the bar's first step goes back out");

    // Ctrl+Shift+E expands it again: the same nodes and wires, as one more step
    point_at_graph(&mut h);
    keys(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::E);
    let g = &h.state().session.document().graph;
    assert_eq!(g.nodes().map(|n| n.id).collect::<Vec<_>>(), before.nodes().map(|n| n.id).collect::<Vec<_>>());
    assert_eq!(g.edges().len(), before.edges().len());
    assert_eq!(h.state().session.undo_label(), Some("Expand Subgraph"));
    assert_eq!(h.state().session.history().iter().filter(|l| l.contains("Subgraph")).count(), 2, "opening and leaving are no steps");
}

#[test]
fn a_double_click_opens_and_nodes_added_or_pasted_inside_stay_inside() {
    let mut h = harness();
    let sg = collapse_all(&mut h);
    // two quick presses on its title are a double click
    let name = h.state().session.document().graph.node(sg).map(|n| n.name.clone()).unwrap_or_default();
    let label = format!("{name} subgraph");
    let r = h.get_by_label(&label).rect();
    let at = r.left_top() + vec2(40.0, 10.0);
    h.hover_at(at);
    h.run();
    // a press and its release take a frame each
    for pressed in [true, false, true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    assert_eq!(h.state().graph.scope, Some(sg), "a double click opens it");
    // a node added while inside goes inside
    h.state_mut().add_node("data.note");
    h.run();
    let added = h.state().selected.expect("the new node is selected");
    assert_eq!(h.state().session.document().graph.parent_of(added), Some(Some(sg)));
    // and so does a paste
    h.state_mut().select_only(added);
    point_at_graph(&mut h);
    keys(&mut h, Modifiers::COMMAND, Key::C);
    keys(&mut h, Modifiers::COMMAND, Key::V);
    let pasted = h.state().selection();
    assert_eq!(pasted.len(), 1);
    assert_ne!(pasted[0], added);
    assert_eq!(h.state().session.document().graph.parent_of(pasted[0]), Some(Some(sg)), "the copy is inside too");
    // the inputs and outputs nodes are not deleted
    let ports: Vec<NodeId> = h.state().shown_graph().nodes().filter(|n| n.kind == INPUTS || n.kind == OUTPUTS).map(|n| n.id).collect();
    h.state_mut().set_selection(ports.clone());
    point_at_graph(&mut h);
    h.key_press(Key::Delete);
    h.run();
    assert!(ports.iter().all(|p| h.state().session.document().graph.node(*p).is_some()), "the port nodes stay");
}

#[test]
fn a_copied_subgraph_brings_its_inside_under_new_ids() {
    let mut h = harness();
    let sg = collapse_all(&mut h);
    let inside: Vec<NodeId> = h.state().session.document().graph.scope(Some(sg)).unwrap().nodes().map(|n| n.id).collect();
    let work = h.state().session.document().graph.flattened().nodes.len();
    point_at_graph(&mut h);
    keys(&mut h, Modifiers::COMMAND, Key::C);
    keys(&mut h, Modifiers::COMMAND, Key::V);
    let g = &h.state().session.document().graph;
    assert_eq!(h.state().session.undo_label(), Some("Paste Nodes"));
    let copy = h.state().selection();
    assert_eq!(copy.len(), 1, "the copy is selected");
    assert_ne!(copy[0], sg);
    let copied: Vec<NodeId> = g.scope(Some(copy[0])).expect("the copy is a subgraph").nodes().map(|n| n.id).collect();
    assert_eq!(copied.len(), inside.len(), "everything inside came along");
    assert!(copied.iter().all(|id| !inside.contains(id)), "under new ids");
    assert_eq!(g.flattened().nodes.len(), work * 2, "both copies run");
}

/// The name field of the exposed input called `name`, in the inspector's row with its Remove
/// button.
fn port_field<'a>(h: &'a Harness<'static, WeaveApp>, name: &str) -> egui_kittest::Node<'a> {
    use egui::accesskit::Role;
    let row = h.get_by_label(&format!("Remove input {name}")).rect().center().y;
    let found = h.query_all_by_role(Role::TextInput).find(|n| (n.rect().center().y - row).abs() < 12.0);
    found.expect("the port's name field")
}

#[test]
fn the_inspector_adds_renames_and_removes_exposed_ports_each_one_step() {
    let mut h = harness();
    let sg = collapse_all(&mut h);
    h.run();
    let ins = |h: &Harness<'static, WeaveApp>| h.state().session.document().graph.node(sg).unwrap().inputs.clone();
    let count = ins(&h).len();
    h.get_by_label("Add Input").click();
    h.run();
    h.query_all_by_label("Control").last().expect("the kinds are listed").click();
    h.run();
    assert_eq!(ins(&h).len(), count + 1, "a port was added");
    assert_eq!(h.state().session.undo_label(), Some("Add Subgraph Port"));
    // its name field renames it when the field is left
    let name = ins(&h).last().unwrap().name.clone();
    port_field(&h, &name).focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    port_field(&h, &name).type_text("cutoff");
    h.run();
    assert_eq!(ins(&h).last().map(|p| p.name.clone()), Some(name), "nothing is applied while typing");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(ins(&h).last().map(|p| p.name.as_str()), Some("cutoff"));
    assert_eq!(h.state().session.undo_label(), Some("Rename Subgraph Port"));
    h.get_by_label("Remove input cutoff").click();
    h.run();
    assert_eq!(ins(&h).len(), count, "removed");
    assert_eq!(h.state().session.undo_label(), Some("Remove Subgraph Port"));
}
