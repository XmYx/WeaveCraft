//! UI tests for the Track page's solve tools: the survey editor and the refinement. Keys are
//! pressed as keys; the accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;

fn solve_page() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("solve".into()), workspace: Some(Workspace::Track), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn survey(h: &Harness<'static, WeaveApp>) -> String {
    let doc = h.state().session.document();
    doc.graph.nodes().find(|n| n.kind == "track.solve").and_then(|n| n.texts.get("survey").cloned()).unwrap_or_default()
}

#[test]
fn a_picked_track_is_surveyed_and_measured_by_keyboard_as_undoable_steps() {
    let mut h = solve_page();
    // nothing picked: the survey buttons wait for a track
    assert!(h.query_all_by_label("Survey Track").next().is_some());
    h.state_mut().ui.track.pick = Some(3);
    h.state_mut().ui.track.survey_xyz = [1.0, 0.0, 2.0];
    h.run();
    let b = h.get_by_label("Survey Track 3");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(survey(&h).contains("point 3 1 0 2"), "{}", survey(&h));
    assert!(h.query_all_by_label("Track 3 at 1, 0, 2").next().is_some(), "the entry is listed");

    // a distance to another track sets the scale
    h.state_mut().ui.track.survey_other = 7;
    h.state_mut().ui.track.survey_length = 2.5;
    h.run();
    let b = h.get_by_label("Add Distance");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(survey(&h).contains("distance 3 7 2.5"), "{}", survey(&h));

    // each change is one undo step
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(!survey(&h).contains("distance") && survey(&h).contains("point 3"), "{}", survey(&h));

    // removing an entry by keyboard takes it out of the survey
    let b = h.get_by_label("Remove");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(!survey(&h).contains("point 3"), "{}", survey(&h));
}

#[test]
fn refine_waits_for_a_finished_solve() {
    let h = solve_page();
    // the template has not played, so there is no solve to refine yet
    assert!(h.query_all_by_label("Refine Solve").next().is_none());
    assert!(h.query_all_by_label("Collecting the shot for the solve…").next().is_some());
}
