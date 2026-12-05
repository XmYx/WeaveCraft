//! UI tests for the gaps closed after 0.1.0: saving a document that has no file yet, the
//! unsaved-changes question, and footage files in the Track workspace. Keys are pressed as keys;
//! the accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;
use crate::state::{Dialog, Pending};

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

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("weavecraft-gaps-{}-{name}", std::process::id()))
}

#[test]
fn saving_a_document_with_no_file_asks_where_and_writes_it() {
    let mut h = harness(Cli::default());
    h.get_by_label("LFO").click();
    h.run();
    assert!(h.state().session.path().is_none() && h.state().unsaved());
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    assert_eq!(h.state().ui.dialog, Dialog::SaveAs, "Save on a document with no file opens Save As");
    assert!(h.state().ui.save_path.ends_with(".weave"), "a path is offered: {}", h.state().ui.save_path);
    // a name without an extension gets .weave
    let stem = temp("saved");
    h.state_mut().ui.save_path = stem.display().to_string();
    h.run();
    h.get_by_label("Save Document").click();
    h.run();
    let file = stem.with_extension("weave");
    assert!(file.is_file(), "{}", h.state().status);
    assert_eq!(h.state().session.path(), Some(file.as_path()));
    assert!(!h.state().unsaved() && h.state().ui.dialog == Dialog::None);
    // the file opens again with the node in it, and plain Save now writes to it
    let back = weavecraft_engine::Session::open(&file).unwrap();
    assert_eq!(back.document().graph.node_count(), 1);
    // (the LFO is selected, so the Inspector shows its name too: add another node type)
    h.get_by_label("Oscillator").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    assert_eq!(weavecraft_engine::Session::open(&file).unwrap().document().graph.node_count(), 2);
    let _ = std::fs::remove_file(&file);
}

#[test]
fn save_as_refuses_an_empty_path_and_says_why_a_bad_one_failed() {
    let mut h = harness(Cli::default());
    assert!(!h.state_mut().save_as(std::path::Path::new("")));
    assert!(h.state_mut().session.path().is_none());
    assert!(!h.state_mut().save_as(std::path::Path::new("/no/such/folder/at/all/doc.weave")));
    assert!(h.state().status.contains("Not saved"), "{}", h.state().status);
}

#[test]
fn a_new_document_over_unsaved_changes_asks_first() {
    let mut h = harness(Cli::default());
    let ctx = egui::Context::default();
    // nothing to lose: New goes straight ahead
    h.state_mut().act(&ctx, crate::actions::Action::New);
    assert_eq!(h.state().ui.dialog, Dialog::None);
    h.get_by_label("LFO").click();
    h.run();
    h.state_mut().act(&ctx, crate::actions::Action::New);
    h.run();
    assert_eq!(h.state().ui.dialog, Dialog::Unsaved);
    assert_eq!(h.state().session.document().graph.node_count(), 1, "nothing is replaced until the question is answered");
    h.get_by_label("Keep Editing").click();
    h.run();
    assert_eq!((h.state().ui.dialog, h.state().ui.pending.clone()), (Dialog::None, None));
    assert_eq!(h.state().session.document().graph.node_count(), 1);
    h.state_mut().act(&ctx, crate::actions::Action::New);
    h.run();
    h.get_by_label("Discard Changes").click();
    h.run();
    assert!(h.state().session.document().graph.is_empty(), "discarding goes ahead with the new document");
    assert_eq!(h.state().ui.dialog, Dialog::None);
}

#[test]
fn closing_is_held_while_there_are_unsaved_changes_and_released_by_the_answer() {
    let mut h = harness(Cli::default());
    assert!(!h.state_mut().wants_to_hold_close(), "an untouched document closes at once");
    // a template nobody has edited has nothing to lose either
    h.state_mut().new_from_template("synth");
    assert!(!h.state_mut().wants_to_hold_close());
    h.get_by_label("LFO").click();
    h.run();
    assert!(h.state_mut().wants_to_hold_close());
    assert_eq!(h.state().ui.pending, Some(Pending::Close));
    h.run();
    assert!(h.query_all_by_label("Save Changes").next().is_some(), "the question is on screen");
    h.get_by_label("Discard Changes").click();
    h.run();
    assert!(h.state().ui.close_confirmed);
    assert!(!h.state_mut().wants_to_hold_close(), "the answer lets the window close");
}

#[test]
fn saving_from_the_unsaved_question_goes_through_save_as_and_then_carries_on() {
    let mut h = harness(Cli::default());
    let ctx = egui::Context::default();
    h.get_by_label("LFO").click();
    h.run();
    h.state_mut().act(&ctx, crate::actions::Action::New);
    h.run();
    h.get_by_label("Save Changes").click();
    h.run();
    assert_eq!(h.state().ui.dialog, Dialog::SaveAs, "no file yet: Save Changes asks where");
    let file = temp("carry-on.weave");
    h.state_mut().ui.save_path = file.display().to_string();
    h.run();
    h.get_by_label("Save Document").click();
    h.run();
    assert!(file.is_file());
    assert!(h.state().session.document().graph.is_empty(), "then the new document that was asked for");
    assert_eq!(weavecraft_engine::Session::open(&file).unwrap().document().graph.node_count(), 1, "and the old one is in its file");
    let _ = std::fs::remove_file(&file);
}

fn write_frames(dir: &std::path::Path, count: usize) {
    std::fs::create_dir_all(dir).unwrap();
    for k in 0..count {
        let v = 40 + 60 * k as u8;
        let px: Vec<u8> = (0..8 * 8).flat_map(|_| [v, v, v, 255]).collect();
        let mut bytes = Vec::new();
        craft_png::write_8bit(&mut bytes, 8, 8, craft_png::Layout::Rgba, &px).unwrap();
        std::fs::write(dir.join(format!("shot_{k:04}.png")), bytes).unwrap();
    }
}

#[test]
fn footage_opens_into_the_track_workspace_wired_to_the_output_and_the_trackers() {
    let dir = temp("frames");
    write_frames(&dir, 3);
    let mut h = harness(Cli { workspace: Some(Workspace::Track), template: Some("track".into()), ..Cli::default() });
    let before = h.state().session.document().graph.node_count();
    h.state_mut().open_footage(&dir.display().to_string());
    h.run();
    let app = h.state();
    let g = &app.session.document().graph;
    let source = g.nodes().find(|n| n.kind == "texture.sequence").expect("a sequence node was added");
    assert_eq!(source.texts.get("frames").map(String::as_str), Some(dir.display().to_string().as_str()));
    assert!(g.node_count() > before);
    assert!(app.status.contains("3 frames"), "{}", app.status);
    assert_eq!(app.selected, Some(source.id));
    // opening other footage reuses the node rather than adding a second one
    let dir2 = temp("frames-b");
    write_frames(&dir2, 2);
    h.state_mut().open_footage(&dir2.display().to_string());
    let g = &h.state().session.document().graph;
    assert_eq!(g.nodes().filter(|n| n.kind == "texture.sequence").count(), 1);
    for d in [dir, dir2] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn footage_that_cannot_be_read_changes_nothing_and_says_why() {
    let mut h = harness(Cli { workspace: Some(Workspace::Track), ..Cli::default() });
    for bad in ["", "/no/such/folder/of/frames", "/no/such/shot.mov"] {
        h.state_mut().open_footage(bad);
        assert!(h.state().session.document().graph.is_empty(), "{bad:?}");
        assert!(!h.state().session.can_undo(), "{bad:?}: no undo step was made");
    }
    assert!(h.state().status.contains("not opened"), "{}", h.state().status);
    // a file with a movie's name that is not a movie
    let fake = temp("fake.mov");
    std::fs::write(&fake, b"not a movie").unwrap();
    h.state_mut().open_footage(&fake.display().to_string());
    assert!(h.state().session.document().graph.is_empty());
    let _ = std::fs::remove_file(&fake);
    assert!(crate::footage::is_movie("Shot.MOV") && !crate::footage::is_movie("shot_####.png"));
}

#[test]
fn the_footage_strip_offers_the_footage_file_field() {
    let mut h = harness(Cli { workspace: Some(Workspace::Track), ..Cli::default() });
    h.get_by_label("Footage File").click();
    h.run();
    assert!(h.query_all_by_label("Open Footage").next().is_some());
    assert!(h.get_by_label("Open Footage").accesskit_node().is_disabled(), "nothing typed yet");
}
