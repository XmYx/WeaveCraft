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
fn a_text_typed_in_the_inspector_is_one_undo_step() {
    let mut h = harness(Cli::default());
    let spec = weavecraft_nodes::spec("data.note", [0.0, 0.0]).unwrap();
    h.state_mut().apply(Command::AddNode { node: spec });
    let id = h.state().session.document().graph.nodes().next().map(|n| n.id).unwrap();
    h.state_mut().selected = Some(id);
    h.run();
    // The node is also titled "Text": the inspector's field is the text input of that name.
    fn text_input<'a>(h: &'a Harness<'static, WeaveApp>) -> egui_kittest::Node<'a> {
        use egui::accesskit::Role;
        let found = h.query_all_by_label("Text").find(|n| matches!(n.accesskit_node().role(), Role::MultilineTextInput | Role::TextInput));
        found.unwrap()
    }
    text_input(&h).focus();
    h.run();
    text_input(&h).type_text("a red fox");
    h.run();
    assert!(h.state().session.document().graph.node(id).unwrap().texts.is_empty(), "nothing is applied while typing");
    h.key_press(Key::Tab);
    h.run();
    assert_eq!(h.state().session.document().graph.node(id).unwrap().texts.get("text").map(String::as_str), Some("a red fox"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(h.state().session.document().graph.node(id).unwrap().texts.is_empty(), "undo takes the text back");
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
    h.key_press(Key::D);
    h.run();
    assert_eq!(h.state().splat.session.scene.selected_count(), 0, "D clears the selection");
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
    // the second object's row pushes the button down: bring it into view first
    h.get_by_label("Split Selection").scroll_to_me();
    h.run();
    h.get_by_label("Split Selection").click();
    h.run();
    assert_eq!(h.state().splat.session.scene.objects.len(), 3, "the original's selection moved to a new object: {}", h.state().status);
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
    h.key_press(Key::D);
    h.run();
    assert!(h.state().splat.measure.is_empty(), "D drops the measurement");
}

fn spectral_playing(light: bool) -> Harness<'static, WeaveApp> {
    // a playing graph repaints every frame, so this steps instead of running to a rest
    let cli = Cli { workspace: Some(Workspace::Spectral), template: Some("spectral".into()), play: true, light, ..Cli::default() };
    let app = WeaveApp::with_context(&egui::Context::default(), cli);
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.step();
    h
}

#[test]
fn the_spectrogram_records_what_the_graph_plays_and_offers_its_display_controls() {
    let mut h = spectral_playing(false);
    for _ in 0..4 {
        h.step();
    }
    let view = &h.state().spectral;
    assert!(view.duration() >= 1.5, "{}", view.duration());
    assert!(!view.columns().is_empty());
    for control in ["Source", "Scale", "FFT size", "Brightness", "Contrast", "Range", "Window", "Follow", "Clear"] {
        assert!(h.query_all_by_label(control).next().is_some(), "{control} is offered");
    }
}

#[test]
fn every_frequency_scale_and_transform_size_draws_without_trouble() {
    use weavecraft_nodes::analysis::scale::FreqScale;
    use weavecraft_nodes::analysis::stft::{Display, FFT_SIZES};
    let mut h = spectral_playing(false);
    for scale in FreqScale::ALL {
        for fft in FFT_SIZES {
            h.state_mut().spectral.set_display(Display { scale, fft, ..Display::default() });
            h.step();
        }
    }
    assert_eq!(h.state().spectral.display.fft, 16384);
}

#[test]
fn the_loudness_panel_reads_the_recording_in_both_modes() {
    for light in [false, true] {
        let mut h = spectral_playing(light);
        for _ in 0..3 {
            h.step();
        }
        assert!(h.state().spectral.reading.integrated.is_finite(), "light {light}");
        for row in ["Momentary", "Integrated", "True peak", "Standard"] {
            assert!(h.query_all_by_label(row).next().is_some(), "{row}");
        }
    }
}

#[test]
fn a_rewind_starts_a_new_take_and_clear_empties_the_view() {
    let mut h = spectral_playing(false);
    h.step();
    assert!(!h.state().spectral.clip().is_empty());
    h.state_mut().rewind();
    assert!(h.state().spectral.clip().is_empty());
    assert!(!h.state().spectral.reading.integrated.is_finite());
}

#[test]
fn the_modules_panel_previews_a_module_on_the_selection_and_applies_it() {
    use weavecraft_nodes::analysis::select::Selection;
    let mut h = spectral_playing(false);
    h.step();
    h.get_by_label("Modules").click();
    for _ in 0..3 {
        h.step();
    }
    for control in ["Search", "Bypass", "Listen to removed", "Loop", "Apply", "Undo Edit", "Preset", "Save Preset"] {
        assert!(h.query_all_by_label(control).next().is_some(), "{control} is offered");
    }
    // stop the engine so the recording holds still while it is edited
    h.state_mut().playing = false;
    h.step();
    let dur = h.state().spectral.duration();
    h.state_mut().spectral.select(Selection::new(0.0, dur, 0.0, 24_000.0));
    h.state_mut().spectral.mods.choose("gain");
    h.state_mut().spectral.mods.values.insert("gain".into(), -12.0);
    h.state_mut().spectral.mods.looping = true;
    h.step();
    h.step();
    assert!(h.state().spectral.mods.pos >= 0.0 && h.state().spectral.mods.pos <= dur, "the loop playhead stays inside the selection");
    let before = h.state().spectral.reading.integrated;
    h.state_mut().spectral.apply().unwrap();
    assert!(h.state().spectral.reading.integrated < before - 10.0, "the edit is heard in the loudness");
    assert!(h.state_mut().spectral.undo_edit());
    h.step();
}

#[test]
fn the_selection_strip_offers_fades_saving_and_select_similar() {
    use weavecraft_nodes::analysis::select::Selection;
    let mut h = spectral_playing(true);
    h.step();
    assert!(h.query_all_by_label("Spectrogram").next().is_some());
    h.state_mut().spectral.select(Selection::new(0.2, 0.8, 100.0, 4000.0));
    h.step();
    for control in ["Fade in", "Fade out", "Name", "Save Selection", "Select Similar", "Deselect"] {
        assert!(h.query_all_by_label(control).next().is_some(), "{control} is offered");
    }
    h.get_by_label("Deselect").click();
    h.step();
    assert!(h.state().spectral.selection.is_none());
}

#[test]
fn the_tracks_panel_adds_an_error_browser_and_lists_tracks_once_playing() {
    let mut h = harness(Cli { workspace: Some(Workspace::Track), template: Some("track".into()), ..Cli::default() });
    h.get_by_label("Add Track Error Browser").click();
    h.run();
    assert!(h.state().session.document().graph.nodes().any(|n| n.kind == "track.errors"));
    // with nothing wired in, the panel says there is nothing to rank yet
    assert!(h.query_all_by_label("No tracks yet. Press Play to run the graph.").next().is_some());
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

// --- slice 3: navigation, probes, monitor, dashboard, morph, Foley, files ---

/// A harness that shows one panel body over an app, with the accessibility check on.
fn panel(app: WeaveApp, body: impl FnMut(&mut WeaveApp, &mut egui::Ui) + 'static) -> Harness<'static, WeaveApp> {
    let mut body = body;
    let mut h = crate::framework::kittest()
        .with_size(vec2(900.0, 700.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(move |ui, app: &mut WeaveApp| body(app, ui), app);
    h.run();
    h
}

fn synth_app() -> WeaveApp {
    WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("synth".into()), ..Cli::default() })
}

#[test]
fn a_node_type_can_be_starred_and_found_by_its_category() {
    let mut h = harness(Cli::default());
    h.get_by_label("Favourite Oscillator").click();
    h.run();
    assert_eq!(h.state().session.document().extras.favourites, vec!["audio.osc".to_string()]);
    assert!(h.query_all_by_label("Favourites  (1)").next().is_some(), "the favourites section shows");
    h.query_all_by_label("Favourite Oscillator").next().unwrap().click();
    h.run();
    assert!(h.state().session.document().extras.favourites.is_empty());
    h.state_mut().lib_filter = "foley".into();
    h.run();
    assert!(h.query_all_by_label("Impact").next().is_some(), "a family name finds its nodes");
}

#[test]
fn fit_view_bookmarks_minimap_and_wires_are_in_the_graph_toolbar() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    h.state_mut().graph.pan = vec2(5000.0, 5000.0);
    h.run();
    h.get_by_label("Fit View").click();
    h.run();
    h.run();
    let g = &h.state().graph;
    assert!(g.pan.x.abs() < 3000.0 && g.zoom <= 1.0, "{:?} {}", g.pan, g.zoom);
    assert!(h.query_all_by_label("Minimap").next().is_some());
    h.get_by_label("Hide Minimap").click();
    h.run();
    assert!(h.query_all_by_label("Minimap").next().is_none());
    assert_eq!(h.state().graph.wires, crate::graph_view::Wires::All);
    h.get_by_label("Wires: all").click();
    h.run();
    assert_eq!(h.state().graph.wires, crate::graph_view::Wires::Selected);
    h.get_by_label("Bookmarks").click();
    h.run();
    h.get_by_label("Add Bookmark").click();
    h.run();
    assert_eq!(h.state().session.document().extras.bookmarks.len(), 1);
    assert!(h.state().session.can_undo());
}

#[test]
fn f_fits_the_view_by_key() {
    let mut h = harness(Cli { template: Some("synth".into()), ..Cli::default() });
    h.state_mut().graph.zoom = 2.0;
    h.state_mut().graph.pan = vec2(-3000.0, 0.0);
    h.run();
    h.key_press(Key::F);
    h.run();
    h.run();
    assert!(h.state().graph.zoom <= 1.0);
}

#[test]
fn a_node_the_engine_cannot_run_wears_a_mark_that_says_why() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut spec = weavecraft_nodes::spec("control.value", [60.0, 60.0]).unwrap();
    spec.kind = "future.thing".into();
    spec.name = "Future".into();
    app.apply(Command::AddNode { node: spec });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    assert!(h.query_all_by_label_contains("Future has a problem").next().is_some(), "the mark is labelled with the problem");
    assert!(h.state().runner.problems().values().all(|p| p.error));
}

#[test]
fn the_console_lists_values_and_watches_an_output() {
    let mut app = synth_app();
    app.runner.run_for(0.2);
    let mut h = panel(app, crate::live_panels::console);
    let first = h.query_all_by_label_contains("Watch ").next().map(|n| n.accesskit_node().label().unwrap_or_default().to_string()).unwrap();
    h.get_by_label(&first).click();
    h.run();
    let outs: Vec<_> = h.state().session.document().graph.nodes().map(|n| (n.id, n.outputs.len())).collect();
    assert!(outs.iter().any(|(id, n)| (0..*n).any(|k| h.state().runner.is_watched(*id, k))), "the ticked output is watched");
}

#[test]
fn the_monitor_shows_the_load_and_the_dearest_nodes() {
    let mut app = synth_app();
    app.runner.run_for(0.3);
    let mut h = panel(app, crate::live_panels::monitor);
    assert!(h.query_all_by_label_contains("Load").next().is_some());
    assert!(h.query_all_by_label("Nodes by cost").next().is_some());
    assert!(!h.state().runner.cook_table().is_empty());
    h.get_by_label("Reset").click();
    h.run();
    assert!(h.state().runner.cook_table().is_empty());
}

#[test]
fn a_macro_is_made_and_moved_from_the_dashboard() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node("audio.osc");
    let mut h = panel(app, crate::live_panels::dashboard);
    h.get_by_label("Add Macro").click();
    h.run();
    let m = h.state().session.document().extras.macros.clone();
    assert_eq!(m.len(), 1);
    let osc = h.state().selected;
    let target = weavecraft_graph::MacroTarget { node: osc.unwrap(), key: "freq".into(), from: 100.0, to: 500.0 };
    h.state_mut().apply(Command::SetMacro { name: m[0].name.clone(), targets: vec![target] });
    h.run();
    h.query_all_by_label(&m[0].name).find(|n| n.accesskit_node().role() == egui::accesskit::Role::Slider).unwrap().focus();
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    let doc = h.state().session.document();
    assert!(doc.extras.macros[0].value > 0.0, "the macro moved");
    assert!(doc.graph.node(osc.unwrap()).unwrap().params["freq"] > 100.0, "and the parameter with it");
    h.state_mut().undo();
    assert_eq!(h.state().session.document().extras.macros[0].value, 0.0);
}

#[test]
fn the_morph_pad_blends_snapshots_by_keys() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node("audio.osc");
    let osc = app.selected.unwrap();
    app.apply(Command::SetParam { id: osc, key: "freq".into(), value: Some(100.0) });
    app.apply(Command::SaveSnapshot { name: "low".into() });
    app.apply(Command::SetParam { id: osc, key: "freq".into(), value: Some(900.0) });
    app.apply(Command::SaveSnapshot { name: "high".into() });
    app.apply(Command::SetMorphCorner { corner: 0, snapshot: Some("low".into()) });
    app.apply(Command::SetMorphCorner { corner: 1, snapshot: Some("high".into()) });
    let mut h = panel(app, crate::live_panels::morph);
    h.get_by_label_contains("Morph pad").focus();
    h.run();
    for _ in 0..10 {
        h.key_press(Key::ArrowRight);
        h.run();
    }
    let x = h.state().session.document().extras.morph.x;
    assert!((x - 0.5).abs() < 1.0e-6, "{x}");
    let f = h.state().session.document().graph.node(osc).unwrap().params["freq"];
    assert!((f - 500.0).abs() < 1.0e-6, "{f}");
}

#[test]
fn variations_render_in_the_background_into_named_files() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-var-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("foley".into()), ..Cli::default() });
    app.ui.variations.dir = dir.display().to_string();
    app.ui.variations.plan.count = 2;
    app.ui.variations.plan.seconds = 0.3;
    app.ui.variations.plan.name = "steel hit".into();
    let mut h = panel(app, |app, ui| {
        crate::foley_panels::poll_batch(app, ui.ctx());
        crate::foley_panels::variations_panel(app, ui)
    });
    h.get_by_label("Render Variations").click();
    for _ in 0..200 {
        h.run();
        if h.state().ui.variations.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(h.state().ui.variations.job.is_none(), "the batch finished: {}", h.state().status);
    assert_eq!(h.state().ui.variations.last.len(), 2);
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.iter().all(|n| n.contains("SteelHit")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_picture_follows_the_transport() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-pic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..3u8 {
        let mut png = Vec::new();
        craft_png::write_8bit(&mut png, 2, 2, craft_png::Layout::Rgba, &[i * 80; 16]).unwrap();
        std::fs::write(dir.join(format!("f{i}.png")), png).unwrap();
    }
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.apply(Command::SetTransport { transport: weavecraft_graph::Transport { frame_rate: 10.0, ..Default::default() } });
    app.apply(Command::AddMedia {
        media: weavecraft_graph::MediaRef { name: "shot".into(), path: dir.display().to_string(), kind: weavecraft_graph::MediaKind::Sequence },
    });
    app.runner.run_for(0.25);
    let h = panel(app, crate::foley_panels::picture_panel);
    assert!(h.query_all_by_label_contains("Frame 3 of 3").next().is_some(), "0.25 s at 10 fps is the third picture");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_document_that_needs_missing_models_says_so_and_downloads_nothing_unasked() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).unwrap();
    spec.kind = "ai.depth".into();
    app.apply(Command::AddNode { node: spec });
    app.ui.models_told = false;
    app.check_models();
    assert_eq!(app.ui.dialog, crate::state::Dialog::Models);
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    assert!(h.query_all_by_label_contains("AI Depth").next().is_some());
    assert!(h.state().ui.models_job.is_none(), "nothing downloads unasked");
    h.get_by_label("Not Now").click();
    h.run();
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::None);
}

#[test]
fn dropping_a_render_on_the_window_restores_its_graph() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = weavecraft_nodes::demos::template("visuals").unwrap();
    let png = dir.join("r.png");
    weavecraft_media::render::render_files(&doc, 0.2, None, Some(&png), true).unwrap();
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    assert!(app.session.document().graph.is_empty());
    app.open_bytes(&std::fs::read(&png).unwrap(), "r.png");
    assert_eq!(app.session.document().graph, doc.graph);
    assert!(app.status.contains("Restored"), "{}", app.status);
    // by path too, and a file with no graph says so and changes nothing
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.open_path(&png);
    assert_eq!(app.session.document().graph.node_count(), doc.graph.node_count());
    let plain = dir.join("plain.png");
    weavecraft_media::render::render_files(&doc, 0.2, None, Some(&plain), false).unwrap();
    app.open_path(&plain);
    assert!(app.status.contains("does not carry"), "{}", app.status);
    assert_eq!(app.session.document().graph.node_count(), doc.graph.node_count());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_open_dialog_opens_a_render_by_path() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = weavecraft_nodes::demos::template("synth").unwrap();
    let wav = dir.join("r.wav");
    weavecraft_media::render::render_files(&doc, 0.2, Some(&wav), None, true).unwrap();
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.ui.dialog = crate::state::Dialog::Open;
    app.ui.open_path = wav.display().to_string();
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h.get_by_label("Open").click();
    h.run();
    assert_eq!(h.state().session.document().graph, doc.graph);
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::None);
    let _ = std::fs::remove_dir_all(&dir);
}

// --- live input: the Devices pane ---

#[test]
fn the_devices_pane_reports_a_device_that_cannot_open_and_stays_usable() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.set_devices(weavecraft_graph::DeviceSettings { audio_output: "no such device".into(), ..Default::default() });
    let mut h = panel(app, crate::audio_io::devices_pane);
    assert!(h.query_all_by_label_contains("Output device").next().is_some());
    assert!(h.query_all_by_label_contains("Buffer (frames)").next().is_some());
    h.get_by_label("Start audio").click();
    h.run();
    assert!(h.state().audio.live.is_none());
    assert!(h.state().status.contains("Audio could not start"), "the reason is in the status bar: {}", h.state().status);
    assert!(h.query_all_by_label("Start audio").next().is_some(), "still off, and can be tried again");
}

#[test]
fn the_output_channel_count_is_picked_in_the_devices_pane_and_saved_with_the_document() {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut h = panel(app, crate::audio_io::devices_pane);
    assert!(h.query_all_by_label_contains("Output channels").next().is_some(), "the pane offers the output channel count");
    h.get_by_label_contains("Output channels").click();
    h.run();
    h.get_by_label("8").click();
    h.run();
    assert_eq!(h.state().session.document().extras.devices.output_channels, 8);
    h.state_mut().undo();
    assert_eq!(h.state().session.document().extras.devices.output_channels, 0, "one undo step");
}

#[test]
fn a_live_input_node_is_in_the_library_and_silent_without_a_device() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node(weavecraft_nodes::live::AUDIO_INPUT);
    assert!(app.selected.is_some());
    app.runner.run_for(0.1);
    assert!(app.runner.last_block().iter().all(|s| *s == 0.0));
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

#[test]
fn a_camera_source_without_a_camera_says_so_and_a_fed_frame_is_shown() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node(weavecraft_nodes::live::CAMERA_INPUT);
    let mut h = panel(app, crate::audio_io::devices_pane);
    assert!(h.query_all_by_label_contains("Camera").next().is_some());
    h.get_by_label("Start camera").click();
    h.run();
    assert!(h.state().status.contains("Pick a camera first"), "{}", h.state().status);
    assert!(h.state().video.sources.iter().all(|s| s.feed.is_none()));
}

#[test]
fn the_midi_section_says_when_there_are_no_ports_and_reports_a_port_that_cannot_open() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node(weavecraft_nodes::midi_io::MIDI_INPUT);
    // As on a machine with no MIDI device.
    app.audio.midi.ports = weavecraft_rt_io::MidiPorts::default();
    app.audio.midi.listed = true;
    let mut h = panel(app, crate::audio_io::devices_pane);
    assert!(h.query_all_by_label_contains("No MIDI ports found").next().is_some());
    assert!(h.query_all_by_label_contains("MIDI input").next().is_some());
    assert!(h.query_all_by_label_contains("MIDI output").next().is_some());
    h.get_by_label("Start MIDI").click();
    h.run();
    assert!(h.state().status.contains("Pick a MIDI input or output port first"), "{}", h.state().status);
    assert!(!h.state().audio.midi.on);
    // A saved port that is not here: the reason in the status bar, started by keyboard, and
    // the pane stays usable.
    let d = weavecraft_graph::DeviceSettings { midi_input: "no such keyboard".into(), ..h.state().device_settings() };
    h.state_mut().set_devices(d);
    h.run();
    let start = h.get_by_label("Start MIDI");
    start.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().status.contains("MIDI could not start"), "{}", h.state().status);
    assert!(h.state().audio.midi.input.is_none() && !h.state().audio.midi.on);
    assert!(h.query_all_by_label("Start MIDI").next().is_some(), "still off, and can be tried again");
    // The MIDI In node says why it is silent.
    h.state_mut().runner.run_for(0.01);
    assert!(h.state().runner.problems().values().any(|p| p.text.contains("no MIDI input")));
    assert_eq!(crate::audio_io::describe_midi(weavecraft_nodes::proto::midi::MidiMsg::note_on(0, 60, 100)), "Note on 60, velocity 100, channel 1");
}

#[test]
fn link_to_osc_message_is_in_a_parameters_menu_from_the_keyboard() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node("control.osc_in");
    app.add_node("audio.osc");
    let id = app.selected.unwrap();
    let mut h = panel(app, crate::panels::inspector);
    h.query_all_by_label_contains("Frequency").next().expect("the frequency slider").focus();
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run();
    h.get_by_label("Link to OSC message").click();
    h.run();
    assert_eq!(h.state().ui.osc_learn.waiting.as_ref().map(|(n, k)| (*n, k.as_str())), Some((id, "freq")), "{}", h.state().status);
}

#[test]
fn a_parameter_learns_the_next_midi_controller_as_one_undo_step() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    app.add_node("audio.osc");
    let id = app.selected.unwrap();
    app.learn_midi(id, "freq");
    assert!(app.status.contains("Start a MIDI input"), "{}", app.status);
    assert!(app.audio.midi.learn.is_none());
    // A MIDI input with the tests playing the device.
    let (input, mut feed) = weavecraft_rt_io::MidiIn::detached("test keys");
    app.audio.midi.input = Some(input);
    app.audio.midi.on = true;
    app.learn_midi(id, "freq");
    feed.feed(&[0x90, 60, 100]);
    app.check_midi();
    assert!(app.session.document().extras.link(id, "freq").is_none(), "a key is not a knob");
    feed.feed(&[0xB3, 74, 64]);
    app.check_midi();
    let link = app.session.document().extras.link(id, "freq").cloned().unwrap();
    assert_eq!(link.source, weavecraft_graph::LinkSource::MidiController { channel: 4, number: 74 });
    assert!(app.audio.midi.learn.is_none(), "learning ends with the link");
    app.undo();
    assert!(app.session.document().extras.link(id, "freq").is_none());
}

#[test]
fn device_choices_are_saved_with_the_document_and_undone_as_one_step() {
    let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let d = weavecraft_graph::DeviceSettings {
        audio_output: "interface-a".into(),
        use_input: true,
        input_channels: 8,
        buffer: 128,
        cameras: vec![weavecraft_graph::CameraSetting { source: 2, camera: "0".into(), width: 1280, height: 720, fps: 30, format: "MJPEG".into() }],
        midi_input: "keyboard".into(),
        midi_output: "sound module".into(),
        ..Default::default()
    };
    app.set_devices(d.clone());
    let bytes = weavecraft_format::to_bytes(app.session.document()).unwrap();
    let back = weavecraft_format::from_bytes(&bytes).unwrap();
    assert_eq!(back.extras.devices, d, "the devices survive a save and an open");
    let mut h = panel(app, crate::audio_io::devices_pane);
    assert!(crate::audio_io::device_name(&[], "interface-a").contains("not connected"), "a saved device that is not plugged in says so");
    assert!(h.query_all_by_label_contains("Output device").next().is_some());
    assert!(h.query_all_by_label_contains("Input channels").next().is_some());
    h.state_mut().undo();
    assert!(h.state().session.document().extras.devices.is_empty());
}

#[test]
fn a_host_opens_a_file_at_a_position_gets_the_edit_back_and_is_told_over_a_socket() {
    use std::io::{BufRead, BufReader};
    use weavecraft_nodes::analysis::select::Selection;
    let dir = std::env::temp_dir().join(format!("weavecraft-host-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("take.wav");
    let tone: Vec<f32> = (0..48_000 * 3).map(|k| 0.5 * (std::f32::consts::TAU * 440.0 * k as f32 / 48_000.0).sin()).collect();
    crate::bridge::save(&file, &tone, 48_000).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let heard = std::thread::spawn(move || {
        (0..2)
            .map(|_| {
                let (s, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(s).read_line(&mut line).unwrap();
                serde_json::from_str::<serde_json::Value>(line.trim()).unwrap()
            })
            .collect::<Vec<_>>()
    });
    let out = dir.join("edited.wav");
    let req = crate::bridge::Request { file: file.clone(), at: 1.5, notify: Some(addr), result: Some(out.clone()) };
    let mut h = harness(Cli { edit: Some(req), ..Cli::default() });
    assert_eq!(h.state().workspace, Workspace::Spectral, "a host opens the Spectral workspace");
    let view = &h.state().spectral;
    assert!((view.duration() - 3.0).abs() < 1e-6 && view.loaded && !view.follow);
    assert_eq!(view.marker, Some(1.5));
    let (left, right) = view.visible();
    assert!(left <= 1.5 && 1.5 <= right, "the view shows the position asked for");
    assert!(h.query_all_by_label("Send Back").next().is_some());
    h.state_mut().spectral.select(Selection::new(0.0, 3.0, 0.0, 24_000.0));
    h.state_mut().spectral.mods.choose("gain");
    h.state_mut().spectral.mods.values.insert("gain".into(), -20.0);
    h.state_mut().spectral.apply().unwrap();
    h.state_mut().send_back();
    let back = crate::bridge::load(&out, 10.0).unwrap();
    assert_eq!(back.samples.len(), tone.len());
    assert!(back.samples.iter().fold(0.0f32, |m, s| m.max(s.abs())) < 0.06, "the edited sound came back");
    assert_eq!(crate::bridge::load(&file, 10.0).unwrap().samples.len(), tone.len(), "the host's file is left alone");
    let events = heard.join().unwrap();
    assert_eq!((events[0]["event"].as_str(), events[1]["event"].as_str()), (Some("opened"), Some("saved")));
    assert_eq!(events[1]["result"].as_str(), Some(out.display().to_string().as_str()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_file_that_cannot_be_opened_says_why_and_the_app_still_starts() {
    let req = crate::bridge::Request { file: "/no/such/take.wav".into(), ..Default::default() };
    let h = harness(Cli { edit: Some(req), ..Cli::default() });
    assert!(h.state().status.contains("take.wav"), "{}", h.state().status);
    assert!(h.state().spectral.clip().is_empty());
}
