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

/// Presses the button called `label` that sits furthest right: the Selection panel's, when the
/// Browser also lists a node of that name.
fn press_in_panel(h: &mut Harness<'static, WeaveApp>, label: &str) {
    h.query_all_by_label(label).max_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).expect("the button").focus();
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

// ---- selection kinds, handles, crop and floaters, the data panel ----

use egui::{Event, PointerButton, Pos2};

use crate::splat_view::{Gizmo, SelectKind};

fn selected(h: &Harness<'static, WeaveApp>) -> usize {
    h.state().splat.session.scene.selected_count()
}

fn viewport(h: &Harness<'static, WeaveApp>) -> egui::Rect {
    h.get_by_label("Splat viewport").rect()
}

fn select_tool(h: &mut Harness<'static, WeaveApp>, kind: SelectKind) {
    h.key_press_modifiers(Modifiers::ALT, Key::S);
    h.run();
    assert_eq!(h.state().splat.tool, crate::splat_view::Tool::Select);
    h.state_mut().splat.select_kind = kind;
    h.run();
}

/// Presses at the first point, moves through the rest and lets go.
fn drag_through(h: &mut Harness<'static, WeaveApp>, points: &[Pos2]) {
    let Some((first, rest)) = points.split_first() else { return };
    h.hover_at(*first);
    h.run();
    h.drag_at(*first);
    h.run();
    for p in rest {
        h.hover_at(*p);
        h.run();
    }
    h.drop_at(*rest.last().unwrap_or(first));
    h.run();
}

fn click_at(h: &mut Harness<'static, WeaveApp>, p: Pos2) {
    h.hover_at(p);
    h.run();
    h.event(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.event(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
}

#[test]
fn a_lasso_drawn_around_the_middle_selects_splats() {
    let mut h = splat();
    select_tool(&mut h, SelectKind::Lasso);
    let r = viewport(&h);
    let (c, d) = (r.center(), r.width().min(r.height()) * 0.4);
    drag_through(&mut h, &[c + vec2(-d, -d), c + vec2(d, -d), c + vec2(d, d), c + vec2(-d, d), c + vec2(-d, -d * 0.9)]);
    assert!(selected(&h) > 0, "{}", h.state().status);
    assert!(h.state().splat.outline.is_empty(), "the lasso is finished");
}

#[test]
fn polygon_corners_are_clicked_then_closed_from_the_toolbar() {
    let mut h = splat();
    select_tool(&mut h, SelectKind::Polygon);
    let r = viewport(&h);
    let (c, d) = (r.center(), r.width().min(r.height()) * 0.4);
    for p in [c + vec2(-d, -d), c + vec2(d, -d), c + vec2(0.0, d)] {
        click_at(&mut h, p);
    }
    assert_eq!(h.state().splat.outline.len(), 3);
    press(&mut h, "Close Polygon");
    assert!(selected(&h) > 0);
}

#[test]
fn a_brush_stroke_paints_a_selection() {
    let mut h = splat();
    select_tool(&mut h, SelectKind::Brush);
    h.state_mut().splat.brush = 60.0;
    let r = viewport(&h);
    let c = r.center();
    drag_through(&mut h, &[c + vec2(-80.0, 0.0), c, c + vec2(80.0, 0.0)]);
    assert!(selected(&h) > 0);
}

#[test]
fn sphere_and_colour_select_from_the_splat_under_the_pointer() {
    for kind in [SelectKind::Sphere, SelectKind::Colour] {
        let mut h = splat();
        select_tool(&mut h, kind);
        h.state_mut().splat.sphere_radius = 100.0;
        h.state_mut().splat.tolerance = 1.0;
        let c = viewport(&h).center();
        click_at(&mut h, c);
        assert!(selected(&h) > 0 || h.state().status.contains("Nothing there"), "{kind:?}: {}", h.state().status);
    }
}

#[test]
fn dragging_a_move_handle_moves_the_selection_in_one_undo_step() {
    let mut h = splat();
    select_tool(&mut h, SelectKind::Box);
    h.key_press(Key::A);
    h.run();
    h.state_mut().splat.gizmo = Gizmo::Move;
    h.run();
    let r = viewport(&h);
    let k = crate::splat_view::picture_scale(h.state(), r);
    let (w, hh) = (((r.width() * k) as u32).max(8), ((r.height() * k) as u32).max(8));
    let (centre, ends, _) = crate::splat_view::handles(h.state(), r, k, w, hh).expect("handles at the selection");
    let before: Vec<[f32; 3]> = h.state().splat.session.scene.objects[0].cloud.pos.clone();
    let along = ends[0] - centre;
    drag_through(&mut h, &[centre.lerp(ends[0], 0.6), centre.lerp(ends[0], 0.6) + along * 0.5, centre.lerp(ends[0], 0.6) + along]);
    let after = &h.state().splat.session.scene.objects[0].cloud.pos;
    assert!(after.iter().zip(&before).all(|(a, b)| (a[1] - b[1]).abs() < 1e-4), "only X moves");
    assert!(after.iter().zip(&before).any(|(a, b)| a[0] > b[0]), "{}", h.state().status);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().splat.session.scene.objects[0].cloud.pos, before);
}

#[test]
fn crop_and_remove_floaters_are_one_undo_step_each() {
    let mut h = splat();
    let total = h.state().splat.session.scene.splat_count();
    open_section(&mut h, "Splat Data");
    h.get_by_label("Histogram").scroll_to_me();
    h.run();
    let s = &h.state().splat;
    let counts = weavecraft_splat::data::histogram(&s.session.scene.objects[0], s.data_property, s.data_bins).counts;
    let tallest = (0..counts.len()).max_by_key(|&k| counts[k]).unwrap();
    // walk the keyboard's bar cursor to the tallest bar and pick it
    h.get_by_label("Histogram").focus();
    h.run();
    h.key_press(Key::Home);
    h.run();
    for _ in 0..tallest {
        h.key_press(Key::ArrowRight);
        h.run();
    }
    h.key_press(Key::Space);
    h.run();
    let picked = selected(&h);
    assert!(picked as u32 >= counts[tallest] && counts[tallest] > 0, "a bar picks the splats it counts: {picked} of {}; {}", counts[tallest], h.state().status);
    press(&mut h, "Crop to Selection");
    assert_eq!(h.state().splat.session.scene.splat_count(), picked);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().splat.session.scene.splat_count(), total);
    h.state_mut().splat.floater_spacing = 1.0e-4;
    h.run();
    press_in_panel(&mut h, "Remove Floaters");
    assert!(h.state().splat.session.scene.splat_count() < total, "lonely splats go");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(h.state().splat.session.scene.splat_count(), total);
}

#[test]
fn a_typed_value_range_selects_by_keyboard() {
    let mut h = splat();
    open_section(&mut h, "Splat Data");
    h.state_mut().splat.data_property = weavecraft_splat::data::Property::Opacity;
    h.state_mut().splat.data_range = [0.0, 2.0];
    h.run();
    press(&mut h, "Select Range");
    assert_eq!(selected(&h), h.state().splat.session.scene.splat_count(), "every opacity is in 0..2");
}

// ---- renders ----

fn wait_render(h: &mut Harness<'static, WeaveApp>) {
    for _ in 0..600 {
        h.step();
        if h.state().splat.render.job.is_none() {
            // the finishing frame still showed the progress bar; settle so the buttons are back
            h.run();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the render did not finish: {}", h.state().status);
}

#[test]
fn a_still_with_depth_of_field_and_a_movie_along_the_cameras_are_rendered() {
    let dir = temp("render");
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = splat();
    open_section(&mut h, "Render");
    {
        let r = &mut h.state_mut().splat.render;
        (r.width, r.height, r.aperture, r.samples) = (64, 40, 0.05, 2);
        r.path = dir.join("still.png").display().to_string();
    }
    h.run();
    press(&mut h, "Start Render");
    wait_render(&mut h);
    assert!(dir.join("still.png").exists(), "{}", h.state().status);
    // two cameras: the view now, and turned a quarter
    open_section(&mut h, "Measure and Notes");
    press(&mut h, "Add Camera at View");
    h.state_mut().splat.view.orbit += 1.5;
    h.run();
    press(&mut h, "Add Camera at View");
    {
        let r = &mut h.state_mut().splat.render;
        (r.output, r.frames, r.path_motion, r.aperture) = (weavecraft_splat::render::Output::Movie(weavecraft_nodes::movie::Codec::MotionJpeg), 3, true, 0.0);
        r.path = dir.join("fly.mov").display().to_string();
    }
    h.run();
    press(&mut h, "Start Render");
    wait_render(&mut h);
    let movie = weavecraft_nodes::movie::Movie::open(&dir.join("fly.mov")).unwrap();
    assert_eq!(movie.frames, 3, "{}", h.state().status);
    // the camera path plays in the viewer
    let before = h.state().splat.view;
    // step frame by frame: a settled run would play the whole path through
    h.get_by_label("Play Camera Path").focus();
    h.run();
    h.key_press(Key::Space);
    h.step();
    h.step();
    assert!(h.state().splat.path_play.is_some());
    assert_ne!(h.state().splat.view, before, "the view follows the path");
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- the graphics-card viewer ----

#[test]
fn the_viewer_draws_on_the_graphics_card_or_says_why_not_and_its_modes_apply() {
    let mut h = splat();
    let s = &h.state().splat;
    assert!(s.drawn.is_some() || s.gpu.failure().is_some(), "either the graphics card drew or there is a reason");
    if s.drawn.is_some() {
        h.state_mut().splat.settings.transparency = weavecraft_splat::Transparency::Stochastic;
        h.state_mut().splat.settings.antialias = true;
        h.run();
        assert_eq!(h.state().splat.drawn.map(|d| d.mode), Some(weavecraft_splat_gpu::Mode::Stochastic));
        // a budget smaller than the scene streams it
        h.state_mut().splat.settings.gpu_budget = 1;
        h.state_mut().splat.settings.transparency = weavecraft_splat::Transparency::Sorted;
        h.state_mut().splat.add_path.clear();
        let big = weavecraft_splat::Scene::from_cloud("big", {
            let mut c = weavecraft_splat::Cloud::new(0);
            for i in 0..200_000 {
                let f = i as f32;
                c.push([(f * 0.37).sin() * 5.0, (f * 0.11).cos() * 5.0, (f * 0.07).sin() * 5.0], [0.02; 3], [1.0, 0.0, 0.0, 0.0], 0.8, [0.3, 0.1, -0.2], &[]);
            }
            c
        });
        h.state_mut().splat.set_scene(big);
        h.run();
        let d = h.state().splat.drawn.expect("still on the graphics card");
        assert!(d.streamed && d.splats < 200_000, "{d:?}");
    }
    // switching it off in the Display menu, by keyboard, draws on the processor
    h.get_by_label("Display").click();
    h.run();
    press(&mut h, "Draw on the graphics card");
    assert!(!h.state().splat.settings.use_gpu);
    assert!(h.state().splat.drawn.is_none());
}

// ---- 4D clips ----

fn clip_file(name: &str) -> std::path::PathBuf {
    use weavecraft_splat4d::clip::{Key, Track};
    use weavecraft_splat4d::{Clip, Gaussian, SaveOptions, SplatId, save_4dgs};
    // forty splats, each one track drifting along x for a second
    let tracks: Vec<Track> = (0..40u32)
        .map(|k| Track {
            id: SplatId(k),
            keys: (0..12)
                .map(|f| Key {
                    t: f64::from(f) / 12.0,
                    g: Gaussian {
                        pos: [(k % 8) as f32 * 0.2 + f as f32 * 0.02, (k / 8) as f32 * 0.2, 0.0],
                        scale: [0.06; 3],
                        rot: [1.0, 0.0, 0.0, 0.0],
                        color: [0.7, 0.4, 0.2],
                        opacity: 0.9,
                    },
                })
                .collect(),
            end: 1.0,
        })
        .collect();
    let clip = Clip::from_tracks(12.0, 1.0, tracks).unwrap();
    let path = temp(name);
    std::fs::write(&path, save_4dgs(&clip, &SaveOptions::default()).unwrap()).unwrap();
    path
}

#[test]
fn a_4d_clip_is_opened_played_edited_over_time_simplified_and_put_on_the_timeline() {
    let file = clip_file("walk.4dgs");
    let mut h = splat();
    open_section(&mut h, "4D Clip");
    h.state_mut().splat.clip_path = file.display().to_string();
    h.run();
    press(&mut h, "Open 4D Clip");
    assert!(h.state().splat.clip.is_some(), "{}", h.state().status);
    assert_eq!(h.state().splat.session.scene.splat_count(), 40, "the first frame is in the viewer");
    // playing moves the clip on
    // step frame by frame while it plays: a playing clip keeps asking for frames, so it never settles
    h.get_by_label("Play Clip").focus();
    h.run();
    h.key_press(Key::Space);
    for _ in 0..5 {
        h.step();
    }
    let t = h.state().splat.clip.as_ref().unwrap().time;
    assert!(t > 0.0, "{t}");
    h.get_by_label("Pause Clip").focus();
    h.step();
    h.key_press(Key::Space);
    h.step();
    h.run();
    assert!(!h.state().splat.clip.as_ref().unwrap().playing);
    // select every splat of this frame (A acts on the viewer, and the Selection panel has the
    // focus now) and move them up through the whole clip
    press(&mut h, "Select All");
    assert!(h.state().splat.session.scene.selected_count() > 0, "{}", h.state().status);
    h.state_mut().splat.clip.as_mut().unwrap().move_by = [0.0, 3.0, 0.0];
    h.run();
    press(&mut h, "Move in Range");
    let up = h.state().splat.session.scene.objects[0].cloud.pos.iter().all(|p| p[1] >= 2.9);
    assert!(up, "{}", h.state().status);
    assert!(h.state().splat.session.scene.selected_count() > 0, "the selection follows the splats");
    // a later frame is moved too: the edit follows the splats through time
    h.state_mut().splat.clip.as_mut().unwrap().time = 0.8;
    h.run();
    assert!(h.state().splat.session.scene.objects[0].cloud.pos.iter().all(|p| p[1] >= 2.9));
    press(&mut h, "Undo 4D Edit");
    assert!(h.state().splat.session.scene.objects[0].cloud.pos.iter().all(|p| p[1] < 2.9), "undo puts them back");
    press(&mut h, "Set In Here");
    assert_eq!(h.state().splat.clip.as_ref().unwrap().editor.edits.trim_in, Some(0.8));
    // simplify, compare A and B, look at the difference
    h.state_mut().splat.clip.as_mut().unwrap().keep = 0.3;
    h.run();
    press(&mut h, "Simplify");
    assert!(h.state().splat.session.scene.splat_count() < 40, "B is shown, with fewer splats");
    press(&mut h, "Compare Over Time");
    assert!(h.state().splat.clip.as_ref().unwrap().similarity.as_ref().is_some_and(|l| !l.is_empty()));
    h.state_mut().splat.clip.as_mut().unwrap().show = weavecraft_splat::clip4d::Show::Difference;
    h.run();
    // saved and added to the graph, it plays with the transport
    let out = temp("walk-edited.4dgs");
    h.state_mut().splat.clip.as_mut().unwrap().save_path = out.display().to_string();
    h.run();
    press(&mut h, "Save and Add to Graph");
    assert!(out.exists(), "{}", h.state().status);
    let kinds: Vec<String> = h.state().session.document().graph.nodes().map(|n| n.kind.clone()).collect();
    for k in ["splat.clip4d", "splat.render", "audio.clip4d"] {
        assert!(kinds.iter().any(|x| x == k), "{k} in {kinds:?}");
    }
    press(&mut h, "Close 4D Clip");
    assert!(h.state().splat.clip.is_none());
    std::fs::remove_file(&file).unwrap();
    std::fs::remove_file(&out).unwrap();
}

// ---- splat effects ----

#[test]
fn splat_dissolve_offers_its_colliders_in_the_inspector() {
    let mut h = harness(Cli::default());
    h.state_mut().add_node("splat.dissolve");
    h.run();
    for control in ["Collider", "Collider X", "Collider radius or half size", "Ground height"] {
        assert!(h.query_all_by_label_contains(control).next().is_some(), "{control} in the inspector");
    }
}
