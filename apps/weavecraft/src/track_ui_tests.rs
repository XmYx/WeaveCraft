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

#[test]
fn a_plane_trackers_start_corner_moves_on_the_footage_by_keyboard_in_one_step() {
    let app = WeaveApp::with_context(
        &egui::Context::default(),
        Cli { template: Some("solve".into()), workspace: Some(Workspace::Track), play: true, ..Cli::default() },
    );
    let mut h =
        crate::framework::kittest().with_size(vec2(1600.0, 1000.0)).with_accessibility_check(true).build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.state_mut().add_node("track.plane");
    let id = h.state().selected;
    assert!(id.is_some(), "the new node is selected");
    for _ in 0..4 {
        h.step();
    }
    let x1 = |h: &Harness<'static, WeaveApp>| id.and_then(|id| h.state().session.document().graph.node(id)).and_then(|n| n.params.get("x1").copied());
    // a new node carries its defaults; the second corner starts at 0.7 across
    let start = x1(&h);
    assert!(start.is_none_or(|x| (x - 0.7).abs() < 1e-9), "{start:?}");
    let footage = h.get_by_label_contains("tracked points");
    footage.focus();
    h.step();
    // `]` chooses the second corner, the right arrow moves it right
    h.key_press(Key::CloseBracket);
    h.step();
    h.key_press(Key::ArrowRight);
    h.step();
    h.step();
    assert!(x1(&h).is_some_and(|x| x > 0.7), "{:?}", x1(&h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.step();
    h.step();
    assert_eq!(x1(&h), start, "one undo step takes the move back");
}

#[test]
fn a_tracks_curve_is_corrected_and_the_key_removed_by_keyboard() {
    let mut h = solve_page();
    h.state_mut().add_node("track.fix");
    let node = h.state().selected.unwrap();
    h.state_mut().ui.track.pick = Some(5);
    crate::track_curves::record(h.state_mut(), node, 5, &[(10, (0.4, 0.5)), (11, (0.41, 0.5)), (12, (0.42, 0.51))]);
    h.run();
    let keys = |h: &Harness<'static, WeaveApp>| h.state().session.document().graph.node(node).and_then(|n| n.texts.get("keys").cloned()).unwrap_or_default();
    let curves = h.get_by_label_contains("Curves of track 5");
    curves.focus();
    h.run();
    // the cursor starts at the first frame; the right arrow moves it, up nudges x
    h.key_press(Key::ArrowRight);
    h.run();
    h.key_press(Key::ArrowUp);
    h.run();
    let k = weavecraft_nodes::track_fix::parse_keys(&keys(&h));
    assert_eq!(k.len(), 1, "{}", keys(&h));
    assert_eq!((k[0].track, k[0].frame), (5, 11));
    assert!(k[0].dx < 0.0 && k[0].dy == 0.0);
    // Delete takes the key at the cursor out again
    h.key_press(Key::Delete);
    h.run();
    assert!(weavecraft_nodes::track_fix::parse_keys(&keys(&h)).is_empty());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(weavecraft_nodes::track_fix::parse_keys(&keys(&h)).len(), 1, "undo brings the key back");
}

#[test]
fn export_shot_offers_every_preset_and_says_what_is_missing() {
    let mut h = solve_page();
    let b = h.get_by_label("Export Shot");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    for p in crate::track_export::Preset::ALL {
        assert!(h.query_all_by_label(p.label()).next().is_some(), "{} offered", p.label());
    }
    // the camera presets wait for the solve; the ST-map needs a saved document first
    let st = h.get_by_label("ST-map (EXR)");
    st.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().status.contains("Save the document first"), "{}", h.state().status);
}

#[test]
fn a_chain_is_built_and_a_track_tied_to_it_by_keyboard_as_undoable_steps() {
    let mut h = solve_page();
    h.state_mut().add_node("track.chain");
    let node = h.state().selected.unwrap();
    h.run();
    let chain = |h: &Harness<'static, WeaveApp>| h.state().session.document().graph.node(node).and_then(|n| n.texts.get("chain").cloned()).unwrap_or_default();
    // a hinge on the root, about Y from -45° to 60°
    {
        let t = &mut h.state_mut().ui.track.chain;
        t.name = "arm".into();
        t.at = [0.5, 0.0, 0.0];
        t.limits = [-45.0, 60.0];
    }
    h.run();
    let b = h.get_by_label("Add Joint");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(chain(&h).contains("joint arm parent - at 0.5 0 0 hinge 0 1 0 -45 60"), "{}", chain(&h));
    assert!(h.query_all_by_label_contains("Joint arm on the root").next().is_some(), "the joint is listed");
    // the picked track is tied to a point on it
    h.state_mut().ui.track.pick = Some(4);
    h.state_mut().ui.track.chain.marker_at = [0.2, 0.0, 0.0];
    h.run();
    let b = h.get_by_label("Tie Track 4");
    b.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(chain(&h).contains("marker 4 on arm at 0.2 0 0"), "{}", chain(&h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(!chain(&h).contains("marker") && chain(&h).contains("joint arm"), "one undo step unties the track: {}", chain(&h));
}
