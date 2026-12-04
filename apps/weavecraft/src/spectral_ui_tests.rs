//! UI tests for the Spectral workspace's clip panes: note detection and hand correction by
//! click and key, and stems with mute and solo. The accessibility check is on.

use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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
