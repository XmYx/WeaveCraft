//! UI tests for the Perform panel's control styles: a toggle played by keyboard and a pad dragged
//! with the pointer. Keys are pressed as keys; the accessibility check is on.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_engine::Command;
use weavecraft_graph::NodeId;
use weavecraft_graph::extras::PerformStyle;

use crate::Cli;
use crate::app::WeaveApp;
use crate::dock::Pane;

/// An app on the Perform panel with one LFO whose `phase` is the only Perform control, in
/// `style`, with the LFO's `width` as its up-and-down target.
fn app_with_lfo(style: PerformStyle) -> (WeaveApp, NodeId) {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli { panel: Some(Pane::Perform), ..Cli::default() });
    app.add_node("control.lfo");
    let lfo = app.selected.unwrap_or(NodeId(0));
    app.apply(Command::AddPerformControl { control: super::param_control(lfo, "phase") });
    let y = super::param_control(lfo, "width").source;
    let control = weavecraft_graph::PerformControl { style, y: Some(y), ..super::param_control(lfo, "phase") };
    app.apply(Command::SetPerformControl { index: 0, control });
    (app, lfo)
}

fn harness(app: WeaveApp) -> Harness<'static, WeaveApp> {
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1400.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn param(h: &Harness<'static, WeaveApp>, id: NodeId, key: &str) -> f64 {
    h.state().session.document().graph.node(id).and_then(|n| n.params.get(key).copied()).unwrap_or(f64::NAN)
}

/// `key`'s place 0..1 in its range.
fn place(h: &Harness<'static, WeaveApp>, id: NodeId, key: &str) -> f64 {
    let def = weavecraft_nodes::def("control.lfo").unwrap();
    let p = def.params.iter().find(|p| p.key == key).unwrap();
    super::to_unit(param(h, id, key), p.min, p.max, p.log)
}

#[test]
fn a_toggle_flips_its_parameter_between_the_ends_of_its_range_on_space() {
    let (app, lfo) = app_with_lfo(PerformStyle::Toggle);
    let mut h = harness(app);
    assert_eq!(h.state().session.document().extras.perform[0].style, PerformStyle::Toggle, "the style change was applied");
    let toggle = h.get_all_by_label_contains("perform control").find(|n| n.accesskit_node().role() == Role::CheckBox).expect("the toggle");
    toggle.focus();
    h.run();
    let start = place(&h, lfo, "phase");
    h.key_press(Key::Space);
    h.run();
    let flipped = place(&h, lfo, "phase");
    assert!((flipped - 1.0).abs() < 1.0e-9 || flipped.abs() < 1.0e-9, "it lands on an end of the range");
    assert!((flipped - start).abs() > 0.5, "Space flipped it to the other end");
    h.key_press(Key::Space);
    h.run();
    assert!((place(&h, lfo, "phase") - flipped).abs() > 0.5, "Space again flips it back");
    h.state_mut().undo();
    h.run();
    assert!((place(&h, lfo, "phase") - flipped).abs() < 1.0e-9, "each flip is one undo step");
}

#[test]
fn a_pad_moves_both_of_its_parameters_by_keys_as_one_undo_step() {
    let (app, lfo) = app_with_lfo(PerformStyle::Pad);
    let mut h = harness(app);
    let pad = h.get_all_by_label_contains("perform control").find(|n| n.accesskit_node().role() == Role::Slider).expect("the pad");
    pad.focus();
    h.run();
    let (x0, y0) = (place(&h, lfo, "phase"), place(&h, lfo, "width"));
    h.key_press(Key::ArrowRight);
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    let (x1, y1) = (place(&h, lfo, "phase"), place(&h, lfo, "width"));
    assert!(x1 > x0, "right moved the across parameter up: {x0} → {x1}");
    assert!(y1 > y0, "up moved the up-and-down parameter up: {y0} → {y1}");
    h.state_mut().undo();
    h.run();
    assert!((place(&h, lfo, "phase") - x1).abs() < 1.0e-9, "an undo takes back one key, not both");
    assert!(place(&h, lfo, "width") < y1, "the last key's step is undone, both parameters together");
}
