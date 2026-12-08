//! UI tests for the node search at the pointer and the search after a wire let go on empty
//! canvas. The pointer moves and keys are pressed as events; the accessibility check is on.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::NodeId;

use crate::Cli;
use crate::app::WeaveApp;
use crate::node_search::Loose;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn add(h: &mut Harness<'static, WeaveApp>, kind: &str, pos: [f32; 2]) -> NodeId {
    let spec = weavecraft_nodes::spec(kind, pos).unwrap();
    let Some(Applied::Node(id)) = h.state_mut().apply(Command::AddNode { node: spec }) else { panic!("no node") };
    h.run();
    id
}

/// A point on the editor's canvas, `by` from its top left corner.
fn on_canvas(h: &Harness<'static, WeaveApp>, by: [f32; 2]) -> Pos2 {
    h.get_by_label("Node graph").rect().min + vec2(by[0], by[1])
}

/// Drags with the primary button from `from` to `to` and lets go there.
fn drag(h: &mut Harness<'static, WeaveApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for t in [0.25, 0.5, 0.75, 1.0] {
        h.hover_at(from + (to - from) * t);
        h.run();
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
}

/// Tab would open the search now; says why not when it would not.
fn ready(h: &Harness<'static, WeaveApp>) {
    let focused = h.ctx.memory(|m| m.focused());
    let wants = h.ctx.egui_wants_keyboard_input();
    let hover = h.ctx.pointer_hover_pos();
    assert!(h.state().ui.node_search.ready(), "not ready: {:?}, focused {focused:?}, keyboard taken {wants}, pointer {hover:?}", h.state().ui.node_search);
}

/// Presses Tab the way the app gets it: the raw input passes the app's raw-input hook first.
fn press_tab(h: &mut Harness<'static, WeaveApp>) {
    let key = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let mut raw = egui::RawInput { events: vec![key(true), key(false)], ..Default::default() };
    h.state_mut().ui.node_search.take_tab(&mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
}

fn type_keys(h: &mut Harness<'static, WeaveApp>, text: &str) {
    h.event(Event::Text(text.into()));
    h.run();
}

#[test]
fn tab_over_the_editor_opens_the_search_at_the_pointer_and_enter_places_the_type_there() {
    let mut h = harness();
    let p = on_canvas(&h, [420.0, 260.0]);
    h.hover_at(p);
    h.run();
    ready(&h);
    press_tab(&mut h);
    assert!(h.state().ui.node_search.is_open(), "Tab over the canvas opens the search");
    assert!(h.query_all_by_label("Find Node").next().is_some(), "the search names itself");
    // the field has the keyboard: typed text lands in it without clicking
    type_keys(&mut h, "lfo");
    h.key_press(Key::Enter);
    h.run();
    assert!(!h.state().ui.node_search.is_open());
    let min = h.get_by_label("Node graph").rect().min;
    let app = h.state();
    let n = app.session.document().graph.nodes().next().cloned().unwrap();
    assert!(n.kind.ends_with("lfo"), "{}", n.kind);
    let at = app.graph.editor_point(min, p);
    assert!((n.pos[0] - at[0]).abs() < 60.0 && (n.pos[1] - at[1]).abs() < 60.0, "placed by the pointer: {:?} vs {at:?}", n.pos);
}

#[test]
fn escape_closes_the_search_and_the_next_tab_moves_the_keyboard_on() {
    let mut h = harness();
    h.hover_at(on_canvas(&h, [400.0, 300.0]));
    h.run();
    ready(&h);
    press_tab(&mut h);
    assert!(h.state().ui.node_search.is_open());
    h.key_press(Key::ArrowDown);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().ui.node_search.is_open());
    assert!(h.state().session.document().graph.is_empty(), "nothing was added");
    // no trap: with the pointer still, Tab goes back to moving the keyboard through the window
    press_tab(&mut h);
    assert!(!h.state().ui.node_search.is_open());
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "Tab focused a control");
}

#[test]
fn a_wire_let_go_on_empty_canvas_lists_fitting_types_and_wires_the_pick_in_one_step() {
    let mut h = harness();
    let osc = add(&mut h, "audio.osc", [40.0, 40.0]);
    let port = h.query_all_by_label_contains("Oscillator output").next().map(|n| n.rect().center()).unwrap();
    let steps = h.state().session.history().len();
    let to = on_canvas(&h, [600.0, 320.0]);
    drag(&mut h, port, to);
    assert!(matches!(h.state().ui.node_search.wire(), Some(Loose::Output(s, _)) if s.node == osc), "the search is for the wire");
    assert!(h.query_all_by_label_contains("Nodes that take").next().is_some(), "the title says which way the wire goes");
    type_keys(&mut h, "audio out");
    h.key_press(Key::Enter);
    h.run();
    let g = &h.state().session.document().graph;
    assert_eq!(g.node_count(), 2);
    let e = g.edges().first().copied().unwrap();
    assert_eq!(e.from.node, osc);
    assert_eq!(g.node(e.to.node).map(|n| n.kind.as_str()), Some("audio.out"));
    assert_eq!(h.state().session.history().len(), steps + 1, "added and wired in one undo step");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    let g = &h.state().session.document().graph;
    assert_eq!((g.node_count(), g.edges().len()), (1, 0), "one undo takes back the node and its wire");
}

#[test]
fn a_wire_dragged_from_an_input_and_let_go_lists_types_that_feed_it() {
    let mut h = harness();
    let out = add(&mut h, "audio.out", [500.0, 40.0]);
    let name = h.state().session.document().graph.node(out).map(|n| n.name.clone()).unwrap();
    let port = h.query_all_by_label_contains(&format!("{name} input")).next().map(|n| n.rect().center()).unwrap();
    let to = on_canvas(&h, [200.0, 360.0]);
    drag(&mut h, port, to);
    assert!(matches!(h.state().ui.node_search.wire(), Some(Loose::Input(s, _)) if s.node == out));
    type_keys(&mut h, "oscillator");
    h.key_press(Key::Enter);
    h.run();
    let g = &h.state().session.document().graph;
    let e = g.edges().first().copied().unwrap();
    assert_eq!(e.to.node, out, "the pick feeds the input the wire came from");
    let new = g.node(e.from.node).unwrap();
    assert_eq!(new.kind, "audio.osc");
    assert!(new.pos[0] < g.node(out).unwrap().pos[0], "the upstream node sits to the left");
}

#[test]
fn a_wire_let_go_on_a_node_opens_nothing() {
    let mut h = harness();
    add(&mut h, "audio.osc", [40.0, 40.0]);
    let lfo_id = add(&mut h, "control.lfo", [40.0, 260.0]);
    let lfo_name = h.state().session.document().graph.node(lfo_id).map(|n| n.name.clone()).unwrap();
    let port = h.query_all_by_label_contains("Oscillator output").next().map(|n| n.rect().center()).unwrap();
    let lfo = h.get_by_label(&format!("{lfo_name} node")).rect().center();
    drag(&mut h, port, lfo);
    assert!(!h.state().ui.node_search.is_open());
    assert!(h.state().session.document().graph.edges().is_empty());
}

#[test]
fn a_node_type_dragged_from_the_browser_lands_where_it_is_let_go() {
    let mut h = harness();
    let steps = h.state().session.history().len();
    let row = h.get_by_label("LFO").rect().center();
    let to = on_canvas(&h, [520.0, 300.0]);
    drag(&mut h, row, to);
    let min = h.get_by_label("Node graph").rect().min;
    let app = h.state();
    let g = &app.session.document().graph;
    assert_eq!(g.node_count(), 1, "the dragged type was added");
    let n = g.nodes().next().cloned().unwrap();
    assert!(n.kind.ends_with("lfo"), "{}", n.kind);
    let at = app.graph.editor_point(min, to);
    assert!((n.pos[0] - at[0]).abs() < 60.0 && (n.pos[1] - at[1]).abs() < 60.0, "placed where it was let go: {:?} vs {at:?}", n.pos);
    assert_eq!(app.session.history().len(), steps + 1, "one undo step");
    assert_eq!(app.selected, Some(n.id));
}

#[test]
fn a_search_result_dragged_onto_an_output_is_added_and_wired() {
    let mut h = harness();
    let osc = add(&mut h, "audio.osc", [40.0, 40.0]);
    let port = h.query_all_by_label_contains("Oscillator output").next().map(|n| n.rect().center()).unwrap();
    h.hover_at(on_canvas(&h, [700.0, 380.0]));
    h.run();
    press_tab(&mut h);
    type_keys(&mut h, "audio out");
    let row = h.query_all_by_label_contains("Audio Out").find(|n| n.rect().width() > 40.0).map(|n| n.rect().center()).unwrap();
    let steps = h.state().session.history().len();
    drag(&mut h, row, port);
    assert!(!h.state().ui.node_search.is_open(), "dropping closes the search");
    let g = &h.state().session.document().graph;
    let e = g.edges().first().copied().unwrap();
    assert_eq!(e.from.node, osc, "wired to the output it was let go on");
    assert_eq!(g.node(e.to.node).map(|n| n.kind.as_str()), Some("audio.out"));
    assert_eq!(h.state().session.history().len(), steps + 1, "added and wired in one undo step");
}

#[test]
fn pixel_map_out_is_found_by_keys_and_its_patch_shows_its_universes() {
    let mut h = harness();
    let p = on_canvas(&h, [420.0, 260.0]);
    h.hover_at(p);
    h.run();
    ready(&h);
    press_tab(&mut h);
    type_keys(&mut h, "pixel map");
    h.key_press(Key::Enter);
    h.run();
    let n = h.state().session.document().graph.nodes().find(|n| n.kind == "data.pixel_map_out").cloned();
    let n = n.expect("Enter adds Pixel Map Out");
    h.state_mut().apply(weavecraft_engine::Command::SetText { id: n.id, key: "patch".into(), value: Some("universe 1 grid 60x6".into()) });
    h.state_mut().runner.run_for(0.1);
    h.run();
    let universes = h.state().runner.output(n.id, 1).and_then(weavecraft_nodes::Value::control);
    assert_eq!(universes, Some(3.0), "360 fixtures fill three universes (dark until a picture comes)");
    assert!(h.state().session.document().graph.node(n.id).is_some_and(|x| x.texts.contains_key("patch")), "the patch is the node's, saved and undone with it");
}

#[test]
fn fulldome_master_is_found_by_keys_and_makes_a_square_master() {
    let mut h = harness();
    let p = on_canvas(&h, [420.0, 260.0]);
    h.hover_at(p);
    h.run();
    ready(&h);
    press_tab(&mut h);
    type_keys(&mut h, "fulldome");
    h.key_press(Key::Enter);
    h.run();
    let dome = h.state().session.document().graph.nodes().find(|n| n.kind == "texture.fulldome").map(|n| n.id).expect("Enter adds Fulldome Master");
    let grad = add(&mut h, "texture.gradient", [0.0, 0.0]);
    let edge = weavecraft_graph::Edge { from: weavecraft_graph::Socket { node: grad, port: 0 }, to: weavecraft_graph::Socket { node: dome, port: 0 } };
    h.state_mut().apply(Command::Connect { edge });
    h.state_mut().runner.run_for(0.1);
    h.run();
    let out = h.state().runner.output(dome, 0).and_then(weavecraft_nodes::Value::texture).map(|t| (t.width, t.height));
    assert!(out.is_some_and(|(w, h)| w == h && w > 0), "a square master: {out:?}");
}

#[test]
fn video_stream_out_is_found_by_keys_and_is_off_until_given_an_address() {
    let mut h = harness();
    let p = on_canvas(&h, [420.0, 260.0]);
    h.hover_at(p);
    h.run();
    ready(&h);
    press_tab(&mut h);
    type_keys(&mut h, "video stream out");
    h.key_press(Key::Enter);
    h.run();
    let id = h.state().session.document().graph.nodes().find(|n| n.kind == "texture.stream_out").map(|n| n.id).expect("Enter adds Video Stream Out");
    h.state_mut().runner.run_for(0.1);
    h.run();
    assert_eq!(h.state().runner.output(id, 0).and_then(weavecraft_nodes::Value::control), Some(0.0), "nobody watches a stream that is not on");
    assert!(h.state().runner.problems().get(&id).is_none(), "an empty address is off, not an error");
}
