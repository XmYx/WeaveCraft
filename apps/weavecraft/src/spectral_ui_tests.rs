//! UI tests for the Spectral workspace's clip panes: note detection and hand correction by
//! click and key, and stems with mute and solo. The accessibility check is on.

use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { workspace: Some(Workspace::Spectral), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// Runs frames until the clip job is done.
fn settle(h: &mut Harness<'static, WeaveApp>) {
    // the spinner repaints while a job runs, so step frame by frame until it is done
    for _ in 0..3000 {
        h.step();
        if h.state().clip.busy().is_none() {
            h.run();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the clip job did not finish");
}

#[test]
fn notes_are_detected_selected_and_corrected_by_keys() {
    let mut h = harness();
    h.get_by_label("Notes").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.get_by_label("Detect notes").click();
    settle(&mut h);
    let count = h.state().clip.notes.as_ref().map_or(0, |n| n.notes.len());
    assert!(count >= 4, "{count} notes");
    // click the first note, then reject it with R and move the selection with the arrows
    let first = h.state().clip.notes.as_ref().and_then(|n| n.notes.first().map(|n| n.id));
    h.query_all_by_label_contains("Note A3").next().expect("the first note is a button").click();
    h.run();
    assert_eq!(h.state().clip.selected, first);
    h.key_press(Key::R);
    h.run();
    let n = h.state().clip.notes.as_ref().and_then(|n| n.notes.first().cloned()).unwrap();
    assert!(!n.active, "R rejects the note");
    h.key_press(Key::ArrowRight);
    h.run();
    assert_ne!(h.state().clip.selected, first);
    h.key_press(Key::ArrowUp);
    h.run();
    let sel = h.state().clip.selected.unwrap();
    let edited = h.state().clip.notes.as_ref().and_then(|n| n.get(sel)).map(|n| n.edit.pitch).unwrap();
    assert_eq!(edited, 1.0);
    h.get_by_label("Undo note edit").click();
    h.run();
    assert_eq!(h.state().clip.notes.as_ref().and_then(|n| n.get(sel)).map(|n| n.edit.pitch), Some(0.0));
}

#[test]
fn stems_separate_and_mute() {
    let mut h = harness();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.query_all_by_label("Separate").next().expect("the separate button").click();
    settle(&mut h);
    assert_eq!(h.state().clip.stems.as_ref().map(|s| s.stems.len()), Some(4));
    assert!(h.query_all_by_label("Vocals lane").next().is_some());
    h.query_all_by_label("Mute").next().expect("a mute toggle").click();
    h.run();
    assert_eq!(h.state().clip.mute.first(), Some(&true));
    let mix = h.state().clip.mix();
    let full = h.state().clip.stems.as_ref().map(|s| s.mix(&[], &[])).unwrap();
    assert_ne!(mix, full, "muting a stem changes the mix");
}

/// A device name no machine has, so these tests never make a sound and always see the refusal.
const NO_DEVICE: &str = "weavecraft-no-such-device-for-tests";

#[test]
fn with_no_audio_device_play_says_why_by_keyboard_and_the_exports_write_files() {
    use weavecraft_nodes::analysis::select::Selection;
    let dir = std::env::temp_dir().join(format!("weavecraft-spectral-ui-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = harness();
    h.state_mut().spectral.playback.device = Some(NO_DEVICE.into());
    h.state_mut().clip.playback.device = Some(NO_DEVICE.into());
    let tone: Vec<f32> = (0..96_000).map(|k| 0.4 * (std::f32::consts::TAU * 330.0 * k as f32 / 48_000.0).sin()).collect();
    h.state_mut().spectral.load(tone, 48_000);
    h.state_mut().spectral.select(Selection::new(0.2, 1.4, 0.0, 24_000.0));
    h.run();
    // Space on the focused Play button plays; with no device it says why and nothing plays
    h.get_by_label("Play Selection").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().status.starts_with("Could not play"), "{}", h.state().status);
    assert!(h.state().spectral.playback.playing().is_none());
    assert_eq!(h.get_by_label("Play Selection").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "not playing reads as not playing");
    assert!(h.query_all_by_label("Play Recording").next().is_some());
    // an empty path is refused with a message; a typed one is written
    h.get_by_label("Export Selection").click();
    h.run();
    assert!(h.state().status.starts_with("Not exported"), "{}", h.state().status);
    h.state_mut().spectral.export_path = dir.join("selection.wav").display().to_string();
    h.get_by_label("Export Selection").click();
    h.run();
    assert!(dir.join("selection.wav").exists(), "{}", h.state().status);
    // the Modules pane: its controls keep their names, the new ones have their own
    h.get_by_label("Modules").click();
    h.run();
    for control in ["Bypass", "Listen to removed", "Loop", "Apply", "Play Preview", "Result file", "Export Result"] {
        let _ = h.get_by_label(control);
    }
    h.state_mut().spectral.mods.choose("gain");
    h.state_mut().spectral.mods.values.insert("gain".into(), -12.0);
    h.state_mut().spectral.result_path = dir.join("result").display().to_string();
    h.get_by_label("Export Result").click();
    h.run();
    assert!(dir.join("result.wav").exists(), "{}", h.state().status);
    h.get_by_label("Play Preview").click();
    h.run();
    assert!(h.state().status.starts_with("Could not play"), "{}", h.state().status);
    // the clip panes: the mix and each stem by its own name
    h.get_by_label("Layers").click();
    h.run();
    h.query_all_by_label("Demo clip").next().expect("a demo clip button").click();
    h.run();
    h.query_all_by_label("Separate").next().expect("the separate button").click();
    settle(&mut h);
    let _ = h.get_by_label("Play Mix");
    h.get_by_label("Play Vocals").click();
    h.run();
    assert!(h.state().clip.message.starts_with("Could not play"), "{}", h.state().clip.message);
    h.state_mut().clip.stems_dir = dir.join("stems").display().to_string();
    // by keyboard: the pointer still rests on Play Vocals, whose tooltip may cover this row
    h.get_by_label("Export Stems").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(dir.join("stems/vocals.wav").exists(), "{}", h.state().clip.message);
    let _ = std::fs::remove_dir_all(dir);
}
