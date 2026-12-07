//! UI tests for the third parity pass: the Perform panel and the control-app view. Keys are
//! pressed as keys; the accessibility check is on.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_graph::PerformSource;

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

/// The value of the Perform control on `key` of the node it moves.
fn param_of(h: &Harness<'static, WeaveApp>, index: usize) -> f64 {
    let doc = h.state().session.document();
    let Some(PerformSource::Param { node, key }) = doc.extras.perform.get(index).map(|c| c.source.clone()) else { panic!("no param control") };
    let n = doc.graph.node(node).unwrap();
    let def = weavecraft_nodes::def(&n.kind).unwrap();
    n.params.get(&key).copied().unwrap_or_else(|| def.params.iter().find(|p| p.key == key).unwrap().default)
}

#[test]
fn a_perform_control_is_a_slider_the_keyboard_moves_as_undo_steps() {
    let mut h = harness(Cli { template: Some("synth".into()), panel: Some(Pane::Perform), ..Cli::default() });
    let control = h.get_by_label("Resonance, perform control");
    assert_eq!(control.accesskit_node().role(), Role::Slider);
    let before = param_of(&h, 0);
    let shown = control.accesskit_node().numeric_value();
    assert!(shown.is_some_and(|v| (v - before).abs() < 1.0e-6), "the slider exposes the parameter's value");
    control.focus();
    h.run();
    h.key_press(Key::End);
    h.run();
    let top = param_of(&h, 0);
    assert!(top > before, "End moves the control to the top of its range");
    h.key_press(Key::ArrowLeft);
    h.run();
    assert!(param_of(&h, 0) < top, "an arrow key steps it down");
    assert!(h.state().can_undo());
    h.state_mut().undo();
    assert!((param_of(&h, 0) - top).abs() < 1.0e-9, "each key press is one undo step");
}

#[test]
fn the_control_app_view_shows_only_the_controls_and_comes_back_by_keyboard() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    assert!(!h.state().session.document().extras.app_mode);
    h.key_press(Key::F11);
    h.run();
    assert!(h.state().session.document().extras.app_mode, "F11 marks the document as a control app");
    assert!(h.query_all_by_label("Graph").next().is_none(), "the editor's panels are gone");
    assert!(h.query_by_label("Echo Mix, perform control").is_some(), "the Perform controls are there");
    let back = h.get_by_label("Control App View");
    back.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(!h.state().session.document().extras.app_mode, "the switch brings the editor back");
}

/// The text field named `label` (its visible label carries the same name).
fn text_field<'a>(h: &'a Harness<'static, WeaveApp>, label: &'a str) -> egui_kittest::Node<'a> {
    let found = h.query_all_by_label(label).find(|n| matches!(n.accesskit_node().role(), Role::TextInput | Role::MultilineTextInput));
    found.unwrap()
}

#[test]
fn learn_finds_node_help_by_words_and_opens_an_example_by_keyboard() {
    let mut h = harness(Cli { panel: Some(Pane::Learn), ..Cli::default() });
    text_field(&h, "Search help").focus();
    h.run();
    text_field(&h, "Search help").type_text("echo feedback");
    h.run();
    assert!(h.query_by_label("Help: Echo").is_some(), "the node whose name and description hold both words");
    assert!(h.query_by_label("Help: Filter").is_none(), "a node that does not match is left out");
    let tip = h.state().ui.learn.tip;
    h.get_by_label("Next Tip").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_ne!(h.state().ui.learn.tip, tip, "Next Tip shows another tip");
    h.get_by_label("Open Example Step Synth").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().session.document().graph.node_count() > 0, "the example document is open");
}

#[test]
fn node_help_in_the_inspector_brings_up_the_learn_panel() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    let filter = h.state().session.document().graph.nodes().find(|n| n.kind == "audio.filter").map(|n| n.id);
    h.state_mut().selected = filter;
    h.state_mut().docks.set_visible(weavecraft_core::Workspace::Live, Pane::Learn, false).unwrap();
    h.run();
    h.get_by_label("Node Help").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().docks.shows(weavecraft_core::Workspace::Live, Pane::Learn), "the Learn panel is up");
    assert!(h.query_by_label("Help: Filter").is_some());
}

#[test]
fn a_watchpoint_on_a_wire_stops_the_engine_and_a_step_runs_one_block() {
    let app =
        WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("synth".into()), panel: Some(Pane::Console), play: true, ..Cli::default() });
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    let lfo = h.state().session.document().graph.nodes().find(|n| n.kind == "control.lfo").map(|n| n.id).unwrap();
    assert!(h.state_mut().runner.watch(lfo, 0));
    for _ in 0..3 {
        h.step();
    }
    let stop = h.get_by_label("Stop at LFO value");
    assert_eq!(stop.accesskit_node().role(), Role::CheckBox);
    stop.focus();
    h.step();
    h.key_press(Key::Space);
    for _ in 0..4 {
        h.step();
    }
    assert!(crate::debugger::get(h.state(), lfo, 0).is_some(), "Space set the watchpoint");
    assert!(!h.state().playing, "the LFO's value passed the limit and the engine stopped");
    assert!(h.state().status.contains("watchpoint"), "{}", h.state().status);
    let at = h.state().runner.time();
    h.key_press(Key::F8);
    h.step();
    assert!(h.state().runner.time() > at, "F8 ran the stopped engine one block");
    assert!(!h.state().playing);
}

#[test]
fn the_output_window_opens_from_the_view_menu_action_and_goes_full_screen() {
    let mut h = harness(Cli { template: Some("visuals".into()), ..Cli::default() });
    let ctx = h.ctx.clone();
    h.state_mut().act(&ctx, crate::actions::Action::OutputWindow);
    h.run();
    assert!(h.state().ui.output_window.open);
    assert!(h.query_by_label("Output picture, full window").is_some(), "the window shows the output picture");
    h.state_mut().act(&ctx, crate::actions::Action::OutputFullscreen);
    assert!(h.state().ui.output_window.fullscreen && h.state().ui.output_window.open);
    h.state_mut().act(&ctx, crate::actions::Action::OutputWindow);
    h.run();
    assert!(h.query_by_label("Output picture, full window").is_none(), "closed again");
}

/// The keys of the first Curve node.
fn curve_keys(h: &Harness<'static, WeaveApp>) -> Vec<(f64, f64)> {
    let doc = h.state().session.document();
    let n = doc.graph.nodes().find(|n| n.kind == "control.curve").unwrap();
    let text = n.texts.get("keys").cloned().unwrap_or_else(|| "0 0\n1 1\n2 0".into());
    weavecraft_nodes::curve::Keys::parse(&text, 1).keys
}

#[test]
fn the_curve_editor_adds_a_curve_and_edits_its_keys_by_keyboard() {
    let mut h = harness(Cli { panel: Some(Pane::Curves), ..Cli::default() });
    h.get_by_label("Add Curve Node").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let before = curve_keys(&h);
    let name = format!("Curve keys, {} keys, no key picked", before.len());
    let canvas = h.get_by_label(&name);
    assert_eq!(canvas.accesskit_node().role(), Role::Canvas);
    canvas.focus();
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    let after = curve_keys(&h);
    assert!(after[0].1 > before[0].1, "Up raised the picked key: {before:?} -> {after:?}");
    h.key_press(Key::Insert);
    h.run();
    assert_eq!(curve_keys(&h).len(), before.len() + 1, "Insert added a key after it");
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(curve_keys(&h).len(), before.len(), "Backspace took it out again");
    assert!(h.state().session.document().graph.nodes().any(|n| n.kind == "control.curve"), "the node itself is still there");
    h.get_by_label("Draw Curve").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().ui.curve.draw, "the draw tool is on");
}
