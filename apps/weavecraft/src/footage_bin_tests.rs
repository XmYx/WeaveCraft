//! UI tests of the footage bin, the chain and the chain strip (accessibility checked, keys pressed).

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_core::Workspace;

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

/// A folder of `count` numbered 8×`h` pictures.
fn frames(name: &str, count: usize, h: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("weavecraft-bin-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for k in 0..count {
        let v = 40 + 50 * k as u8;
        let px: Vec<u8> = (0..8 * h).flat_map(|_| [v, v, v, 255]).collect();
        let mut bytes = Vec::new();
        craft_png::write_8bit(&mut bytes, 8, h, craft_png::Layout::Rgba, &px).unwrap();
        std::fs::write(dir.join(format!("{name}_{k:04}.png")), bytes).unwrap();
    }
    dir
}

#[test]
fn footage_goes_into_the_bin_by_keyboard_and_the_chain_is_built_one_step_at_a_time() {
    let (a, b) = (frames("plate", 3, 8), frames("pickup", 2, 8));
    let mut h = harness(Cli { workspace: Some(Workspace::Track), template: Some("solve".into()), ..Cli::default() });
    h.get_by_label("Footage Bin").click();
    h.run();
    let field = h.get_all_by_label("Footage").find(|n| n.accesskit_node().role() == Role::TextInput).expect("the bin's path field");
    field.focus();
    h.run();
    h.get_all_by_label("Footage").find(|n| n.accesskit_node().role() == Role::TextInput).unwrap().type_text(&a.display().to_string());
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().session.document().extras.footage.clips.len(), 1, "{}", h.state().status);
    assert_eq!(h.state().session.undo_label(), Some("Add Footage"));
    assert!(h.state_mut().add_footage(&b.display().to_string()));
    // the same footage again gets a name of its own
    assert!(h.state_mut().add_footage(&b.display().to_string()));
    let names: Vec<String> = h.state().session.document().extras.footage.clips.iter().map(|c| c.name.clone()).collect();
    assert!(names[0].ends_with("plate") && names[1].ends_with("pickup"), "named after their folders: {names:?}");
    assert_eq!(names[2], format!("{} 2", names[1]));
    h.run();
    // into the chain: the first clip, then the second, each by its button and the keyboard
    for k in [0, 1] {
        h.get_all_by_label("Add to Chain").nth(k).unwrap().focus();
        h.run();
        h.key_press(Key::Space);
        h.run();
    }
    let f = &h.state().session.document().extras.footage;
    assert_eq!((f.chain.len(), f.len()), (2, 5));
    // a copy of the first entry uses the clip again
    h.get_all_by_label("Copy Entry").next().unwrap().click();
    h.run();
    assert_eq!(h.state().session.document().extras.footage.len(), 8);
    h.state_mut().undo();
    assert_eq!(h.state().session.document().extras.footage.len(), 5, "one undo step");
    // footage that cannot be read changes nothing and says why
    let steps = h.state().session.history().len();
    assert!(!h.state_mut().add_footage("/no/such/footage"));
    assert_eq!(h.state().session.history().len(), steps);
    assert!(h.state().status.contains("not added"), "{}", h.state().status);
    for d in [a, b] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn use_chain_wires_the_trackers_cut_and_the_solves_camera_and_the_strip_scrubs_by_keyboard() {
    let (a, b) = (frames("shotA", 3, 8), frames("shotB", 2, 4));
    let mut h = harness(Cli { workspace: Some(Workspace::Track), template: Some("solve".into()), ..Cli::default() });
    for d in [&a, &b] {
        assert!(h.state_mut().add_footage(&d.display().to_string()));
    }
    let names: Vec<String> = h.state().session.document().extras.footage.clips.iter().map(|c| c.name.clone()).collect();
    for n in &names {
        h.state_mut().chain_append(n);
    }
    h.state_mut().ui.track.bin.open = true;
    h.run();
    // shotB is another size on the same camera: the bin says so in words
    assert!(h.query_all_by_label_contains("shotB” its own camera").next().is_some());
    h.get_by_label("Use Chain").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    let app = h.state();
    let g = &app.session.document().graph;
    let chain = app.chain_node().expect("a Footage Chain node");
    let fed = |kind: &str, port: &str| {
        g.nodes().filter(|n| n.kind == kind).all(|n| {
            let p = n.inputs.iter().position(|q| q.name == port).unwrap();
            g.edges().iter().any(|e| e.to.node == n.id && usize::from(e.to.port) == p && e.from.node == chain)
        })
    };
    assert!(g.nodes().any(|n| n.kind == "track.auto") && fed("track.auto", "cut"), "each Auto Track starts over at a cut");
    assert!(fed("track.solve", "camera"), "the solve knows each frame's camera");
    let solve = g.nodes().find(|n| n.kind == "track.solve").unwrap();
    assert_eq!(solve.params.get("frames").copied(), Some(5.0), "the shot is the whole chain");
    assert!(app.status.contains("5 frames from 2 clips"), "{}", app.status);
    // the chain strip spans the chain; the keyboard steps through it while stopped
    let strip = h.get_by_label_contains("Chain strip");
    assert_eq!(strip.accesskit_node().role(), Role::Slider);
    strip.focus();
    h.run();
    h.key_press(Key::End);
    h.run();
    assert_eq!(h.state().ui.track.bin.scrub, Some(4));
    assert!(h.state().status.contains("shotB, frame 2"), "{}", h.state().status);
    h.key_press(Key::PageUp);
    h.run();
    assert_eq!(h.state().ui.track.bin.scrub, Some(3), "back to the start of the clip");
    h.key_press(Key::ArrowLeft);
    h.run();
    assert_eq!(h.state().ui.track.bin.scrub, Some(2));
    assert!(h.query_all_by_label_contains("shotA frame 3").next().is_some(), "the strip says where it is");
    for d in [a, b] {
        let _ = std::fs::remove_dir_all(d);
    }
}
