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

fn splat_harness() -> Harness<'static, WeaveApp> {
    harness(Cli { workspace: Some(Workspace::Splat), template: Some("splat".into()), ..Cli::default() })
}

fn hidden(h: &Harness<'static, WeaveApp>) -> usize {
    h.state().splat.session.scene.objects.iter().map(|o| o.count(weavecraft_splat::HIDDEN)).sum()
}

#[test]
fn the_splat_workspace_opens_a_viewer_on_the_sample_scene() {
    let h = splat_harness();
    assert!(h.state().splat.has_scene());
    assert!(h.query_all_by_label("Splat viewport").next().is_some(), "the viewer is the main view");
    assert!(h.query_all_by_label("Select All").next().is_some(), "the selection panel sits beside it");
}

#[test]
fn keys_select_hide_and_undo_in_the_viewer() {
    let mut h = splat_harness();
    let total = h.state().splat.session.scene.splat_count();
    h.key_press(Key::A);
    h.run();
    assert_eq!(h.state().splat.session.scene.selected_count(), total);
    h.key_press(Key::H);
    h.run();
    assert_eq!(hidden(&h), total, "{}", h.state().status);
    assert_eq!(h.state().splat.session.scene.selected_count(), 0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(hidden(&h), 0, "Ctrl+Z takes back the scene edit, not a document one");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run();
    assert_eq!(hidden(&h), total);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(hidden(&h), 0);
    h.key_press(Key::A);
    h.run();
    assert!(h.state().splat.session.scene.selected_count() > 0);
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().splat.session.scene.selected_count(), 0, "Escape clears the selection");
}

#[test]
fn the_panel_hides_locks_splits_and_duplicates_the_selection() {
    let mut h = splat_harness();
    let total = h.state().splat.session.scene.splat_count();
    h.get_by_label("Select All").click();
    h.run();
    h.get_by_label("Duplicate Selection").click();
    h.run();
    assert_eq!(h.state().splat.session.scene.objects.len(), 2);
    assert_eq!(h.state().splat.session.scene.splat_count(), 2 * total);
    h.get_by_label("Split Selection").click();
    h.run();
    assert_eq!(h.state().splat.session.scene.objects.len(), 3, "the original's selection moved to a new object");
    h.get_by_label("Select All").click();
    h.run();
    h.get_by_label("Lock Selection").click();
    h.run();
    let locked: usize = h.state().splat.session.scene.objects.iter().map(|o| o.count(weavecraft_splat::LOCKED)).sum();
    assert!(locked > 0);
    h.get_by_label("Unlock All").click();
    h.run();
    let locked: usize = h.state().splat.session.scene.objects.iter().map(|o| o.count(weavecraft_splat::LOCKED)).sum();
    assert_eq!(locked, 0);
}

#[test]
fn the_display_menu_changes_how_the_scene_is_shown() {
    let mut h = splat_harness();
    assert!(!h.state().splat.settings.show_bounds);
    h.get_by_label("Display").click();
    h.run();
    h.get_by_label("Bounding box").click();
    h.run();
    assert!(h.state().splat.settings.show_bounds);
    h.get_by_label("Camera poses").click();
    h.run();
    assert!(!h.state().splat.settings.show_cameras);
}

#[test]
fn a_splat_file_opens_by_its_path_and_from_the_command_line() {
    let path = std::env::temp_dir().join(format!("weavecraft-ui-{}.spz", std::process::id()));
    weavecraft_splat::export(&weavecraft_splat::demo::scene(), &path).unwrap();
    let mut h = harness(Cli { workspace: Some(Workspace::Splat), ..Cli::default() });
    assert!(!h.state().splat.has_scene());
    assert!(h.query_all_by_label("Open Splat File").next().is_some(), "the empty state offers to open a file");
    h.state_mut().splat.open_path = path.display().to_string();
    h.run();
    h.get_by_label("Open Splat File").click();
    h.run();
    assert!(h.state().splat.has_scene(), "{}", h.state().status);
    let h2 = harness(Cli { splat: Some(path.clone()), ..Cli::default() });
    assert!(h2.state().splat.has_scene());
    assert_eq!(h2.state().workspace, Workspace::Splat);
    std::fs::remove_file(&path).unwrap();
    let bad = harness(Cli { splat: Some("/nonexistent/none.ply".into()), ..Cli::default() });
    assert!(!bad.state().splat.has_scene() && bad.state().status.contains("Could not open"));
}

#[test]
fn the_measure_and_note_tools_are_in_the_toolbar_and_clicks_are_safe() {
    let mut h = splat_harness();
    assert_eq!(h.state().splat.tool, crate::splat_view::Tool::Orbit);
    h.get_by_label("Measure Tool").click();
    h.run();
    assert_eq!(h.state().splat.tool, crate::splat_view::Tool::Measure);
    h.get_by_label("Splat viewport").click();
    h.run();
    let picked = h.state().splat.measure.len();
    assert!(picked <= 1, "one click picks at most one point");
    if picked == 0 {
        assert!(h.state().status.contains("Nothing there"), "{}", h.state().status);
    }
    h.get_by_label("Note Tool").click();
    h.run();
    assert_eq!(h.state().splat.tool, crate::splat_view::Tool::Note);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().splat.measure.is_empty(), "Escape drops the measurement");
}
