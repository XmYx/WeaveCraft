//! UI tests for rendering and recording: the Render window writes a frame sequence on its own
//! thread with progress, and F9 records the live picture. Keys are pressed as keys; the
//! accessibility check is on.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_media::sequence::PictureFormat;

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli { template: Some("visuals".into()), ..Cli::default() });
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn temp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("weavecraft-render-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::create_dir_all(&d);
    d
}

fn count(d: &std::path::Path, ext: &str) -> usize {
    std::fs::read_dir(d).map(|r| r.flatten().filter(|e| e.path().extension().is_some_and(|x| x == ext)).count()).unwrap_or(0)
}

#[test]
fn the_render_window_writes_every_frame_of_a_sequence_off_the_ui_thread() {
    let d = temp("seq");
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::R);
    h.run();
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::Render);
    {
        let r = &mut h.state_mut().ui.render;
        r.seconds = 0.5;
        r.fps = 20.0;
        r.format = Some(PictureFormat::Png);
        r.png = d.join("shot").display().to_string();
        r.wav = String::new();
    }
    h.run();
    h.get_by_label("Render").click();
    h.run();
    for _ in 0..600 {
        if h.state().ui.render.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run();
    }
    assert!(h.state().ui.render.job.is_none(), "the render finished");
    assert_eq!(count(&d, "png"), 10, "half a second at 20 frames a second: {}", h.state().status);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn f9_records_the_live_picture_and_f9_again_closes_the_files() {
    let d = temp("rec");
    let mut h = harness();
    h.state_mut().ui.render.record_path = d.join("live").display().to_string();
    h.state_mut().ui.render.record_format = PictureFormat::Png;
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    // playing repaints every frame too
    h.step();
    h.key_press(Key::F9);
    // recording repaints every frame, so step rather than wait for the UI to settle
    h.step();
    assert!(h.state().ui.render.recorder.is_some(), "F9 starts recording: {}", h.state().status);
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    }
    h.key_press(Key::F9);
    h.step();
    h.step();
    assert!(h.state().ui.render.recorder.is_none());
    assert!(count(&d, "png") > 0, "frames were written: {}", h.state().status);
    let _ = std::fs::remove_dir_all(&d);
}
