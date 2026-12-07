//! UI tests for the keyboard pass: the scoped shortcuts, the shortcut overlay (F1) and the radial
//! menus. Keys are pressed as keys; the accessibility check is on.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;
use crate::radial::Ring;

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

fn track() -> Harness<'static, WeaveApp> {
    harness(Cli { workspace: Some(Workspace::Track), ..Cli::default() })
}

#[test]
fn the_overlay_lists_this_workspaces_keys_searches_and_closes_with_escape() {
    let mut h = track();
    h.key_press(Key::F1);
    h.run();
    assert!(h.state().ui.shortcuts_open);
    assert!(h.query_all_by_label("Select Camera Solve").next().is_some(), "the Track workspace's keys are listed");
    assert!(h.query_all_by_label("Track workspace").next().is_some(), "under their own heading");
    assert!(h.query_all_by_label("Play Recording").next().is_none(), "another workspace's keys are not");
    // the search field has the keyboard: typing narrows the list
    let field = h.query_all_by_label("Search shortcuts").find(|n| n.accesskit_node().role() == Role::TextInput);
    field.expect("a search field").type_text("camera");
    h.run();
    assert!(h.query_all_by_label("Select Camera Solve").next().is_some());
    assert!(h.query_all_by_label("Keys to Next Panel").next().is_none(), "a row that does not match is gone");
    // typing a letter never runs a shortcut (Q would open the radial menu)
    assert!(!h.state().ui.radial.is_open());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().ui.shortcuts_open, "Escape closes it");
}

#[test]
fn workspace_keys_follow_the_workspace() {
    let mut h = harness(Cli::default());
    let trails = h.state().ui.track.trails;
    h.key_press_modifiers(Modifiers::ALT, Key::T);
    h.run();
    assert_eq!(h.state().ui.track.trails, trails, "Alt+T is the Track workspace's, not Live's");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num3);
    h.run();
    assert_eq!(h.state().workspace, Workspace::Track);
    h.key_press_modifiers(Modifiers::ALT, Key::T);
    h.run();
    assert_ne!(h.state().ui.track.trails, trails, "in Track it switches the trails");
}

#[test]
fn f6_moves_the_panel_keys_and_says_where() {
    let mut h = track();
    let first = h.state().key_pane();
    h.key_press(Key::F6);
    h.run();
    assert_ne!(h.state().key_pane(), first);
    assert!(h.state().status.starts_with("Keys go to"), "{}", h.state().status);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F6);
    h.run();
    assert_eq!(h.state().key_pane(), first, "Shift+F6 goes back");
}

#[test]
fn the_radial_menu_picks_by_number_and_reads_as_a_menu() {
    let mut h = track();
    let trails = h.state().ui.track.trails;
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().ui.radial.is_open(), "Q opens the ring");
    let slice = h.query_all_by_label_contains("Track Trails").find(|n| n.accesskit_node().role() == Role::MenuItem);
    assert!(slice.is_some(), "each slice is a menu item named by its label");
    assert!(h.query_all_by_role(Role::Menu).next().is_some(), "the ring is a menu");
    // Fit, tracks, numbers, trails: the fourth slice
    h.key_press(Key::Num4);
    h.run();
    assert_ne!(h.state().ui.track.trails, trails, "4 ran Track Trails");
    assert!(!h.state().ui.radial.is_open(), "a pick closes the ring");
}

#[test]
fn the_editor_ring_opens_the_node_search_for_a_family_by_keys() {
    let mut h = harness(Cli::default());
    // Escape closes the main ring
    h.key_press(Key::Q);
    h.run();
    assert!(h.state().ui.radial.is_open());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().ui.radial.is_open(), "Escape closes it");
    h.key_press(Key::Q);
    h.run();
    // the focus is on the first slice, Add Node, a ring of its own; Right and Left come back to it
    h.key_press(Key::ArrowRight);
    h.run();
    h.key_press(Key::ArrowLeft);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().ui.radial.ring(), Some(Ring::Families));
    // Escape steps back out, then a family is picked by number from the families' ring
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state().ui.radial.ring(), Some(Ring::Main));
    h.key_press(Key::Num1);
    h.run();
    assert_eq!(h.state().ui.radial.ring(), Some(Ring::Families), "1 is Add Node");
    h.key_press(Key::Num1);
    h.run();
    assert!(!h.state().ui.radial.is_open());
    assert_eq!(h.state().ui.palette.mode(), Some(crate::palette::Mode::Nodes), "the node search is up");
    assert!(!h.state().ui.palette.query.is_empty(), "filtered to the family");
}

#[test]
fn the_splat_viewer_keys_act_on_the_viewer() {
    let mut h = harness(Cli { workspace: Some(Workspace::Splat), template: Some("splat".into()), ..Cli::default() });
    assert!(h.state().splat.has_scene());
    assert_eq!(crate::splat_view::selected(h.state()), 0);
    h.key_press(Key::A);
    h.run();
    assert!(crate::splat_view::selected(h.state()) > 0, "A selects every splat");
    h.key_press(Key::I);
    h.run();
    assert_eq!(crate::splat_view::selected(h.state()), 0, "I inverts it to nothing");
    h.key_press_modifiers(Modifiers::ALT, Key::M);
    h.run();
    assert_eq!(h.state().splat.tool, crate::splat_view::Tool::Measure, "Alt+M picks the measure tool");
}
