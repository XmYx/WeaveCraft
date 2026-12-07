//! UI tests for the Splat workspace's editing sections (parity pass 3): objects, colour, cameras,
//! the draw styles and the Capture panel's controls. Keys are pressed as keys; the accessibility
//! check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_core::Workspace;

use crate::Cli;
use crate::app::WeaveApp;

pub(crate) fn harness(cli: Cli) -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), cli);
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1200.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// The Splat workspace on the sample scene, with no graph playing (so a run settles).
pub(crate) fn splat() -> Harness<'static, WeaveApp> {
    let mut h = harness(Cli { workspace: Some(Workspace::Splat), ..Cli::default() });
    h.state_mut().splat.load_sample();
    h.run();
    h
}

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("weavecraft-splat-ui-{}-{name}", std::process::id()))
}

/// Opens a section of the Selection panel by its header, with the keyboard.
pub(crate) fn open_section(h: &mut Harness<'static, WeaveApp>, title: &str) {
    h.get_by_label(title).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

pub(crate) fn press(h: &mut Harness<'static, WeaveApp>, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
}

fn colours(h: &Harness<'static, WeaveApp>) -> Vec<[f32; 3]> {
    h.state().splat.session.scene.objects.iter().flat_map(|o| o.cloud.dc.clone()).collect()
}

#[test]
fn adjust_colour_changes_the_selection_in_one_undo_step() {
    let mut h = splat();
    let before = colours(&h);
    h.key_press(Key::A);
    h.run();
    open_section(&mut h, "Adjust Colour");
    h.state_mut().splat.saturation = 0.0;
    h.state_mut().splat.brightness = 0.5;
    h.run();
    press(&mut h, "Apply Colour");
    assert_ne!(colours(&h), before, "{}", h.state().status);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(colours(&h), before, "one undo takes the colour change back");
}

#[test]
fn objects_are_added_from_a_file_renamed_merged_and_removed() {
    let path = temp("second.spz");
    weavecraft_splat::export(&weavecraft_splat::demo::scene(), &path).unwrap();
    let mut h = splat();
    let start = h.state().splat.session.scene.splat_count();
    h.state_mut().splat.add_path = path.display().to_string();
    h.run();
    press(&mut h, "Add as Object");
    assert_eq!(h.state().splat.session.scene.objects.len(), 2, "{}", h.state().status);
    assert!(h.state().splat.session.scene.splat_count() > start);
    // the new object is the active one: rename it by typing
    h.state_mut().splat.rename = "Second".into();
    h.run();
    press(&mut h, "Rename Object");
    assert_eq!(h.state().splat.session.scene.objects[1].name, "Second");
    let total = h.state().splat.session.scene.splat_count();
    press(&mut h, "Merge Objects");
    assert_eq!(h.state().splat.session.scene.objects.len(), 1, "{}", h.state().status);
    assert_eq!(h.state().splat.session.scene.splat_count(), total, "merging keeps every splat");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().splat.session.scene.objects.len(), 2, "merge is one undo step");
    press(&mut h, "Remove Object");
    assert_eq!(h.state().splat.session.scene.objects.len(), 1);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn cameras_are_imported_from_a_photogrammetry_model() {
    let dir = temp("colmap");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cameras.txt"), "1 PINHOLE 640 480 500 500 320 240\n").unwrap();
    std::fs::write(dir.join("images.txt"), "1 1 0 0 0 0 0 5 1 a.png\n\n2 0.70710678 0 0.70710678 0 0 0 5 1 b.png\n\n").unwrap();
    let mut h = splat();
    let before = h.state().splat.session.scene.cameras.len();
    open_section(&mut h, "Measure and Notes");
    h.state_mut().splat.cameras_path = dir.display().to_string();
    h.run();
    press(&mut h, "Import Cameras");
    assert_eq!(h.state().splat.session.scene.cameras.len(), before + 2, "{}", h.state().status);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().splat.session.scene.cameras.len(), before, "the import is one undo step");
    h.state_mut().splat.cameras_path = "/no/such/model".into();
    h.run();
    press(&mut h, "Import Cameras");
    assert!(h.state().status.contains("not imported"), "{}", h.state().status);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_draw_style_draws() {
    let mut h = splat();
    for look in weavecraft_splat::Look::ALL {
        h.state_mut().splat.settings.look = look;
        h.run();
        assert!(h.query_all_by_label("Splat viewport").next().is_some(), "{look:?}");
    }
}

#[test]
fn the_capture_panel_offers_pose_presets_and_the_training_controls() {
    let mut h = harness(Cli { workspace: Some(Workspace::Splat), ..Cli::default() });
    h.get_by_label("Capture").click();
    h.run();
    for control in
        ["Fast", "Balanced", "Accurate", "Clone and split", "Relocate", "Splat budget", "Sky", "Even out exposure between photos", "Remove lens vignetting"]
    {
        assert!(h.query_all_by_label(control).next().is_some(), "{control} is offered");
    }
    press(&mut h, "Accurate");
    assert_eq!(h.state().capture.preset, weavecraft_sfm::Preset::Accurate);
    press(&mut h, "Relocate");
    assert_eq!(h.state().capture.strategy, weavecraft_splat_gpu::train::Strategy::Relocate);
}
