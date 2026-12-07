//! UI tests for the usability pass: the toolbar, Command Search, the node editor's strip and
//! context menus, the output view choices, the Timeline and the Track page. Keys are pressed as
//! keys; the accessibility check is on.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;
use crate::dock::Pane;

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

/// A harness over a document that plays: it never settles, so tests step it.
fn playing(cli: Cli) -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { play: true, ..cli });
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    for _ in 0..4 {
        h.step();
    }
    h
}

/// The text field named `label` (its visible label carries the same name).
fn text_field<'a>(h: &'a Harness<'static, WeaveApp>, label: &'a str) -> egui_kittest::Node<'a> {
    let found = h.query_all_by_label(label).find(|n| matches!(n.accesskit_node().role(), Role::TextInput | Role::MultilineTextInput));
    found.unwrap()
}

#[test]
fn space_plays_and_stops_while_nothing_is_focused() {
    let mut h = harness(Cli::default());
    assert!(!h.state().playing);
    h.key_press(Key::Space);
    h.step();
    assert!(h.state().playing);
    h.key_press(Key::Space);
    h.step();
    assert!(!h.state().playing);
}

#[test]
fn the_toolbar_undoes_by_keyboard_and_says_when_there_is_nothing_to_undo() {
    let mut h = harness(Cli::default());
    assert!(h.get_by_label("Undo").accesskit_node().is_disabled(), "nothing to undo yet");
    h.get_by_label("LFO").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 1);
    let undo = h.get_by_label("Undo");
    assert!(!undo.accesskit_node().is_disabled());
    undo.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().session.document().graph.is_empty(), "Enter on the focused toolbar button undid the node");
}

#[test]
fn command_search_finds_a_node_and_adds_it_from_the_keyboard() {
    let mut h = harness(Cli::default());
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert_eq!(h.state().ui.palette.mode(), Some(crate::palette::Mode::All));
    text_field(&h, "Command Search").type_text("oscillator");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().ui.palette.mode(), None, "running a row closes the search");
    let g = &h.state().session.document().graph;
    assert_eq!(g.node_count(), 1);
    assert!(g.nodes().next().unwrap().name.contains("Oscillator"));
}

#[test]
fn shift_a_opens_the_node_search_and_escape_closes_it() {
    let mut h = harness(Cli::default());
    h.key_press_modifiers(Modifiers::SHIFT, Key::A);
    h.run();
    assert_eq!(h.state().ui.palette.mode(), Some(crate::palette::Mode::Nodes));
    assert!(h.query_all_by_label("Add Node").next().is_some(), "the node search names itself");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().ui.palette.mode(), None);
    assert!(h.state().session.document().graph.is_empty(), "nothing was added");
}

#[test]
fn the_arrow_keys_move_through_the_search_rows() {
    let mut h = harness(Cli::default());
    h.key_press_modifiers(Modifiers::SHIFT, Key::A);
    h.run();
    h.key_press(Key::ArrowDown);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let second = weavecraft_nodes::registry().get(1).map(|d| d.kind.clone()).unwrap();
    assert_eq!(h.state().session.document().graph.nodes().next().map(|n| n.kind.clone()), Some(second), "Down moved to the second node type");
}

#[test]
fn a_nodes_context_menu_opens_from_the_keyboard() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    let wires = h.state().session.document().graph.edges().len();
    assert!(wires > 0);
    h.query_all_by_label("Poly Synth node").next().unwrap().focus();
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run();
    assert!(h.state().selected.is_some(), "asking for a node's menu selects the node");
    // the entry's name carries its shortcut after the label
    h.query_all_by_label_contains("Disconnect All Wires").next().expect("the menu entry").click();
    h.run();
    assert!(h.state().session.document().graph.edges().len() < wires, "the menu entry took the node's wires off");
    assert!(h.state().session.can_undo());
}

#[test]
fn the_inspector_buttons_duplicate_and_delete_the_selected_node() {
    let mut h = harness(Cli::default());
    h.get_by_label("LFO").click();
    h.run();
    h.get_by_label("Duplicate Node").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 2);
    h.get_by_label("Delete Node").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 1);
    assert!(h.state().selected.is_none());
}

#[test]
fn the_output_backdrop_switches_from_the_editor_strip_and_by_key() {
    let mut h = harness(Cli { template: Some("visuals".into()), ..Cli::default() });
    assert!(!h.state().graph.backdrop);
    h.get_by_label("Output Backdrop").click();
    h.run();
    assert!(h.state().graph.backdrop);
    assert_eq!(h.get_by_label("Output Backdrop").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the switch reads as on");
    h.key_press(Key::B);
    h.run();
    assert!(!h.state().graph.backdrop);
    // snapping is a switch of the same strip
    assert!(h.state().graph.snap);
    h.key_press(Key::G);
    h.run();
    assert!(!h.state().graph.snap);
}

#[test]
fn the_editor_keys_zoom_and_frame_the_selection() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    let z = h.state().graph.zoom;
    h.key_press(Key::Minus);
    h.run();
    assert!(h.state().graph.zoom < z);
    h.key_press(Key::Num0);
    h.run();
    assert!((h.state().graph.zoom - 1.0).abs() < 1.0e-3, "0 is actual size");
    let node = h.state().session.document().graph.nodes().last().map(|n| (n.id, n.pos)).unwrap();
    h.state_mut().selected = Some(node.0);
    h.state_mut().graph.pan = vec2(-5000.0, -5000.0);
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::F);
    h.run();
    h.run();
    let c = h.state().graph.centre();
    assert!((c[0] - node.1[0]).abs() < 400.0 && (c[1] - node.1[1]).abs() < 400.0, "the selected node is in the middle: {c:?}");
}

#[test]
fn a_closed_panel_is_reopened_from_the_panels_list() {
    let mut h = harness(Cli::default());
    assert!(h.query_all_by_label("Inspector").next().is_some());
    h.state_mut().docks.set_visible(Workspace::Live, Pane::Inspector, false).unwrap();
    h.run();
    assert!(h.query_all_by_label("Inspector").next().is_none(), "the panel is closed");
    h.state_mut().show_pane(Pane::Inspector);
    h.run();
    assert!(h.query_all_by_label("Inspector").next().is_some(), "and back");
}

#[test]
fn the_output_view_choices_are_switches_that_work_by_keyboard() {
    let mut h = harness(Cli::default());
    assert_eq!(h.state().ui.view.fit, crate::view_options::Fit::Whole);
    h.get_by_label("Fill View").click();
    h.run();
    assert_eq!(h.state().ui.view.fit, crate::view_options::Fit::Fill);
    let guides = h.get_by_label("Framing Guides");
    guides.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().ui.view.guides);
    // the scope can be put away, and the preview is still there
    assert_eq!(h.get_by_label("Show Scope").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "a switch that is on reads as on");
    h.get_by_label("Show Scope").click();
    h.run();
    assert!(!h.state().ui.view.scope);
    assert!(h.query_all_by_label("Output preview").next().is_some());
}

#[test]
fn the_timeline_draws_the_run_and_writes_the_time_three_ways() {
    let mut h = playing(Cli { template: Some("synth".into()), ..Cli::default() });
    assert!(!h.state().ui.timeline.samples().is_empty(), "the run is being kept");
    assert!(h.query_all_by_label_contains("Timeline at").next().is_some(), "the lanes are named with the time");
    h.get_by_label("Bars").click();
    h.step();
    assert_eq!(h.state().ui.timeline.display, crate::timeline::TimeDisplay::Beats);
    // rewinding starts the run over, and its history with it
    h.state_mut().playing = false;
    h.step();
    h.state_mut().rewind();
    assert!(h.state().ui.timeline.samples().is_empty());
}

#[test]
fn the_tempo_field_is_named_and_a_new_tempo_is_one_undo_step() {
    let mut h = harness(Cli::default());
    assert!(h.query_all_by_label("BPM").next().is_some(), "the tempo field is labelled");
    let t = h.state().session.document().transport;
    h.state_mut().apply(weavecraft_engine::Command::SetTransport { transport: weavecraft_graph::Transport { bpm: 90.0, ..t } });
    h.run();
    assert_eq!(h.state().session.document().transport.bpm, 90.0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().session.document().transport.bpm, t.bpm);
}

#[test]
fn the_track_page_switches_trails_by_keyboard_and_lists_its_layers() {
    let mut h = playing(Cli { template: Some("solve".into()), workspace: Some(Workspace::Track), ..Cli::default() });
    assert!(!h.state().ui.track.trails);
    h.get_by_label("Track Trails").focus();
    h.step();
    h.key_press(Key::Space);
    h.step();
    h.step();
    assert!(h.state().ui.track.trails);
    // the Tracks panel lists every track output with a box that hides it in the footage
    let layer = h.query_all_by_label_contains("in the footage").next().map(|n| n.accesskit_node().label().unwrap_or_default());
    assert!(layer.is_some_and(|l| l.starts_with("Show ")), "a layer is listed");
    assert!(h.query_all_by_label("Fit Footage").next().is_some());
}

#[test]
fn the_shortcut_list_opens_with_f1_and_names_the_actions() {
    let mut h = harness(Cli::default());
    h.key_press(Key::F1);
    h.run();
    assert!(h.state().ui.shortcuts_open);
    assert!(h.query_all_by_label("Play or stop, with nothing focused").next().is_some(), "the list is up");
    h.key_press(Key::F1);
    h.run();
    assert!(!h.state().ui.shortcuts_open);
}

#[test]
fn every_workspace_draws_with_the_new_bars_in_both_modes() {
    for ws in Workspace::ALL {
        for light in [false, true] {
            let h = harness(Cli { workspace: Some(ws), light, ..Cli::default() });
            assert!(h.query_all_by_label("Save").next().is_some(), "{ws:?}: the toolbar is there");
        }
    }
}

#[test]
fn clicking_an_older_history_step_goes_back_to_it() {
    let mut h = harness(Cli::default());
    for kind in ["Oscillator", "LFO", "Audio Out"] {
        h.get_by_label(kind).click();
        h.run();
    }
    assert_eq!(h.state().session.document().graph.node_count(), 3);
    h.get_by_label("History").click();
    h.run();
    // three steps are listed, the newest marked as where the document is
    h.get_by_label("1  Add Node").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 1, "back at the first step");
    assert!(h.state().session.can_redo(), "the later steps can come forward again");
}
