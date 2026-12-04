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
