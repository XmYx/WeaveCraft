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
