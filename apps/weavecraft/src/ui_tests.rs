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

#[test]
fn a_template_opens_with_its_nodes_in_the_graph() {
    let h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    assert!(h.state().session.document().graph.node_count() >= 8);
    assert!(h.query_all_by_label("Poly Synth node").next().is_some(), "the synth is drawn in the graph");
}

#[test]
fn the_library_adds_a_node_and_ports_wire_by_clicks() {
    let mut h = harness(Cli::default());
    h.get_by_label("Oscillator").click();
    h.run();
    h.get_by_label("Audio Out").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 2);
    h.get_by_label("Oscillator output out").click();
    h.run();
    h.get_by_label("Audio Out input in").click();
    h.run();
    assert_eq!(h.state().session.document().graph.edges().len(), 1, "{}", h.state().status);
    // one undo step takes the wire back
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(h.state().session.document().graph.edges().is_empty());
}

#[test]
fn delete_removes_the_selected_node() {
    let mut h = harness(Cli::default());
    h.get_by_label("LFO").click();
    h.run();
    assert_eq!(h.state().session.document().graph.node_count(), 1);
    assert!(h.state().selected.is_some(), "a new node is selected");
    h.key_press(Key::Delete);
    h.run();
    assert!(h.state().session.document().graph.is_empty());
}

#[test]
fn playing_runs_the_engine_and_fills_the_preview() {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("visuals".into()), play: true, ..Cli::default() });
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().runner.time() >= 1.5);
    assert!(h.state().runner.frame().is_some(), "the texture output has a frame");
    assert!(h.state().runner.warnings().is_empty(), "{:?}", h.state().runner.warnings());
}

#[test]
fn the_footage_view_draws_tracks_and_offers_the_camera_export() {
    let app = WeaveApp::with_context(
        &egui::Context::default(),
        Cli { template: Some("solve".into()), workspace: Some(Workspace::Track), play: true, ..Cli::default() },
    );
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    for _ in 0..4 {
        h.step();
    }
    let footage = h.query_all_by_label_contains("tracked points").next().map(|n| n.accesskit_node().label().unwrap_or_default());
    let label = footage.unwrap_or_default();
    assert!(label.starts_with("Footage with") && !label.starts_with("Footage with 0 "), "{label}");
    // the export waits for the solve; the overlay toggles from the keyboard
    assert!(h.query_all_by_label("Export cameras").next().is_some());
    // the graph plays, so the harness steps instead of waiting to settle
    let toggle = h.get_by_label("Show tracks");
    toggle.focus();
    h.step();
    h.key_press(Key::Space);
    h.step();
    h.step();
    assert!(!h.state().footage_overlay);
}

#[test]
fn the_capture_panel_reports_a_missing_folder() {
    let mut h = harness(Cli { workspace: Some(Workspace::Splat), ..Cli::default() });
    h.get_by_label("Capture").click();
    h.run();
    // nothing to start from yet: the start button waits for a folder
    assert!(h.query_all_by_label("Pose and train").next().is_some());
    h.state_mut().capture.folder = "/no/such/capture/folder".into();
    h.run();
    let start = h.get_by_label("Pose and train");
    start.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    for _ in 0..200 {
        if matches!(h.state().capture.stage(), crate::capture_panel::Stage::Failed(_)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run();
    }
    assert!(matches!(h.state().capture.stage(), crate::capture_panel::Stage::Failed(_)), "{:?}", h.state().capture.stage());
    // the panel shows the reason and is ready to start again
    h.run();
    assert!(h.query_all_by_label("Pose and train").next().is_some());
}
