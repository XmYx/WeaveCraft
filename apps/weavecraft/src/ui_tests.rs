//! UI tests for the shell: the workspace switcher, the workspaces' panels and undo by keys. Keys
//! are pressed as keys; the accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;
use weavecraft_engine::Command;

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

#[test]
fn the_workspace_keys_switch_workspaces() {
    let mut h = harness(Cli::default());
    assert_eq!(h.state().workspace, Workspace::Live);
    for (ws, key) in Workspace::ALL.into_iter().zip([Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]).rev() {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run();
        assert_eq!(h.state().workspace, ws);
    }
}

#[test]
fn a_segment_is_a_radio_button_picked_with_space() {
    let mut h = harness(Cli::default());
    let seg = h.get_by_label("Track workspace");
    assert_eq!(seg.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "an unchosen segment reads as not chosen");
    seg.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert_eq!(h.state().workspace, Workspace::Track);
    assert_eq!(h.get_by_label("Track workspace").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the chosen segment reads as chosen");
}

#[test]
fn every_workspace_shows_its_own_main_view() {
    for ws in Workspace::ALL {
        let mut h = harness(Cli { workspace: Some(ws), ..Cli::default() });
        h.run();
        let main = crate::dock::main_view(ws).label();
        assert!(h.query_all_by_label(&main).next().is_some(), "{ws:?}: {main} shown");
    }
}

#[test]
fn undo_by_keys_takes_back_an_engine_command() {
    let mut h = harness(Cli::default());
    h.state_mut().session.apply(Command::Rename { title: "Set".into() }).unwrap();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(!h.state().session.can_undo());
    assert_eq!(h.state().session.document().title, "Untitled");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run();
    assert_eq!(h.state().session.document().title, "Set");
}
