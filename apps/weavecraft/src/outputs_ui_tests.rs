//! UI tests for the show's outputs: the Outputs window adds output windows, and a mapping's warp
//! points move by keyboard as undo steps. Keys are pressed as keys; the accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_engine::Command;

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("visuals".into()), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

#[test]
fn the_outputs_window_opens_by_key_and_adds_output_windows_as_undo_steps() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::U);
    h.run();
    assert!(h.state().ui.output_window.panel, "Ctrl+Shift+U opens the Outputs window");
    h.get_by_label("Add Output").click();
    h.run();
    h.get_by_label("Add Output").click();
    h.run();
    let outs = &h.state().session.document().extras.outputs;
    assert_eq!(outs.len(), 2);
    assert!(outs.iter().all(|o| o.enabled) && outs[0].display != outs[1].display, "each opens on a display of its own");
    assert!(h.query_by_label("Output picture, Output 1").is_some() && h.query_by_label("Output picture, Output 2").is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().session.document().extras.outputs.len(), 1, "adding one is one undo step");
    assert!(h.query_by_label("Output picture, Output 2").is_none());
}

#[test]
fn a_warp_point_moves_with_the_arrow_keys_and_each_move_is_one_undo_step() {
    let mut h = harness();
    let mut out = weavecraft_graph::Output::new("Wall", 0);
    out.mapping = out.mapping.with_grid(3, 3);
    h.state_mut().apply(Command::SetOutputs { outputs: vec![out] });
    h.state_mut().ui.output_window.panel = true;
    h.run();
    h.get_by_label("Edit Mapping").click();
    h.run();
    h.state_mut().ui.output_window.panel = false;
    h.run();
    let before = h.state().session.document().extras.outputs[0].mapping.points[4];
    h.get_by_label("Warp point 5 of 9, row 2, column 2").click();
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowLeft);
    h.run();
    h.key_press(Key::ArrowDown);
    h.run();
    let after = h.state().session.document().extras.outputs[0].mapping.points[4];
    assert!(after[0] < before[0] && after[1] > before[1], "{before:?} -> {after:?}");
    let picture = h.state().session.document().extras.outputs[0].mapping.warp(0.5, 0.5);
    assert!(picture[0] < 0.5, "the picture's centre follows the point");
    h.state_mut().undo();
    h.state_mut().undo();
    h.run();
    assert_eq!(h.state().session.document().extras.outputs[0].mapping.points[4], before, "two key presses, two steps");
}
