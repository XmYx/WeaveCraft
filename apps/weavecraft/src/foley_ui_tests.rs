//! UI tests for the Foley models in the running app: a physics contact strikes a sound while
//! playing, and a model found by the node search by keys is heard. Keys are pressed as keys; the
//! accessibility check is on.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_engine::Command;
use weavecraft_graph::{Edge, Socket};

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

/// The loudest block the window's engine played so far.
fn loudest(h: &Harness<'static, WeaveApp>) -> f32 {
    h.state().ui.timeline.samples().iter().fold(0.0f32, |m, s| m.max(s.peak))
}

/// Plays for `frames` frames, from Space pressed with nothing focused.
/// While playing the app repaints every frame, so frames are stepped, not run to rest.
fn play(h: &mut Harness<'static, WeaveApp>, frames: usize) {
    h.key_press(Key::Space);
    h.step();
    assert!(h.state().playing, "Space starts the transport");
    for _ in 0..frames {
        h.step();
    }
}

#[test]
fn a_bouncing_ball_strikes_its_impact_while_playing() {
    let mut h = harness(Cli { template: Some("foley".into()), ..Cli::default() });
    assert!(loudest(&h) < 1.0e-6, "silent before playing");
    play(&mut h, 150);
    assert!(loudest(&h) > 0.01, "the contacts were heard: {}", loudest(&h));
}

#[test]
fn a_foley_model_found_by_keys_is_heard() {
    let mut h = harness(Cli::default());
    let p = h.get_by_label("Node graph").rect().min + vec2(420.0, 260.0);
    h.hover_at(p);
    h.run();
    let key = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let mut raw = egui::RawInput { events: vec![key(true), key(false)], ..Default::default() };
    h.state_mut().ui.node_search.take_tab(&mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
    h.event(Event::Text("water".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let water = h.state().session.document().graph.nodes().find(|n| n.kind == "foley.water").map(|n| n.id).expect("Water was added from the search");
    let out = weavecraft_nodes::spec("audio.out", [700.0, 0.0]).unwrap();
    let Some(weavecraft_engine::Applied::Node(out)) = h.state_mut().apply(Command::AddNode { node: out }) else { panic!("no output") };
    h.state_mut().apply(Command::Connect { edge: Edge { from: Socket { node: water, port: 0 }, to: Socket { node: out, port: 0 } } });
    // the keyboard leaves the editor so Space reaches the transport
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run();
    play(&mut h, 30);
    assert!(loudest(&h) > 0.005, "the stream was heard: {}", loudest(&h));
}

/// Runs frames until `done` or about a minute has passed (background jobs).
fn wait(h: &mut Harness<'static, WeaveApp>, done: impl Fn(&WeaveApp) -> bool) {
    for _ in 0..3000 {
        h.step();
        if done(h.state()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("timed out: {}", h.state().status);
}

/// The text field named `label` (its visible label carries the same name).
fn field<'a>(h: &'a Harness<'static, WeaveApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.query_all_by_label(label).find(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput).unwrap()
}

/// Focuses the control named `label` and presses `key` on it.
fn press_on(h: &mut Harness<'static, WeaveApp>, label: &str, key: Key) {
    // the tree of a frame that saw the last input
    h.step();
    // the control, not the text label that names it
    h.query_all_by_label(label).find(|n| n.accesskit_node().role() != egui::accesskit::Role::Label).unwrap_or_else(|| h.get_by_label(label)).focus();
    h.step();
    h.key_press(key);
    h.step();
    h.step();
}

/// The Foley workspace with the Sound Library in front, its saved patches in `dir`.
fn library(dir: &std::path::Path) -> Harness<'static, WeaveApp> {
    let mut app = WeaveApp::with_context(
        &egui::Context::default(),
        Cli { workspace: Some(weavecraft_core::Workspace::Foley), panel: Some(crate::dock::Pane::Library), ..Cli::default() },
    );
    app.ui.sound_library.dir = dir.display().to_string();
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1100.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.step();
    wait(&mut h, |a| a.ui.sound_library.loaded && a.ui.sound_library.map_job.is_none());
    // one more frame, drawn without the map's progress bar, so the tree the tests query is current
    h.step();
    h
}

#[test]
fn the_sound_library_searches_filters_maps_and_adds_by_keys() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-lib-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut h = library(&dir);
    let lib = &h.state().ui.sound_library;
    assert_eq!(lib.map.len(), lib.entries.len(), "every entry has a place on the map");
    assert!(h.query_by_label("Similarity map").is_some());
    // a word typed into the search narrows the list
    field(&h, "Search sounds").focus();
    h.step();
    h.event(Event::Text("metal".into()));
    h.step();
    let shown = crate::sound_library::visible(&h.state().ui.sound_library);
    assert!(!shown.is_empty() && shown.len() < h.state().ui.sound_library.entries.len());
    press_on(&mut h, "Impact · Metal", Key::Enter);
    let picked = h.state().ui.sound_library.selected.map(|i| h.state().ui.sound_library.entries[i].patch.name.clone());
    assert_eq!(picked.as_deref(), Some("Impact · Metal"));
    press_on(&mut h, "Add to Graph", Key::Enter);
    let doc = h.state().session.document();
    let added = doc.graph.nodes().find(|n| n.kind == "foley.impact").expect("the entry was added");
    assert_eq!(added.params.get("material").copied(), Some(1.0), "with its material");
    assert!(h.state().can_undo(), "one undo step");
    // a tag filter by keyboard: only voice presets are left
    h.state_mut().ui.sound_library.query.clear();
    h.step();
    press_on(&mut h, "Tag voice", Key::Space);
    let shown = crate::sound_library::visible(&h.state().ui.sound_library);
    assert!(!shown.is_empty());
    assert!(shown.iter().all(|i| h.state().ui.sound_library.entries[*i].patch.kind.starts_with("voice.")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_recording_finds_its_model_and_fits_it_into_the_graph() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-lib-rec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // the "recording": three hits of a glass impact, as a WAV file
    let def = weavecraft_nodes::def("foley.impact").unwrap();
    let mut params: std::collections::BTreeMap<String, f64> = def.params.iter().map(|p| (p.key.clone(), p.default)).collect();
    params.insert("material".into(), 2.0);
    let truth = weavecraft_foley_match::Patch { kind: "foley.impact".into(), name: "truth".into(), params };
    let samples = weavecraft_foley_match::render(&truth, 48_000.0, 1.8, &[(0.05, 1.0), (0.6, 0.7), (1.2, 0.9)]).unwrap();
    let wav = dir.join("glass.wav");
    std::fs::write(&wav, weavecraft_media::render::wav_bytes(&samples, 48_000, None, None).unwrap()).unwrap();
    let mut h = library(&dir);
    field(&h, "Example recording").focus();
    h.step();
    h.event(Event::Text(wav.display().to_string()));
    h.step();
    press_on(&mut h, "Find by Recording", Key::Enter);
    wait(&mut h, |a| a.ui.sound_library.find_job.is_none());
    let lib = &h.state().ui.sound_library;
    let best = lib.ranked.first().map(|(i, _)| lib.entries[*i].patch.name.clone());
    assert_eq!(best.as_deref(), Some("Impact · Glass"), "{}", h.state().status);
    assert_eq!(lib.selected, lib.ranked.first().map(|(i, _)| *i), "the best match is selected");
    // the buttons were disabled while the ranking ran: let a frame draw them enabled again
    h.step();
    h.step();
    assert!(!h.get_by_label("Fit to Recording").accesskit_node().is_disabled(), "Fit to Recording is enabled once the ranking is done");
    press_on(&mut h, "Fit to Recording", Key::Enter);
    assert!(
        h.state().ui.sound_library.fit_job.is_some() || h.state().session.document().graph.nodes().any(|n| n.name.ends_with("(fitted)")),
        "Enter on Fit to Recording started the fit: {}",
        h.state().status
    );
    wait(&mut h, |a| a.ui.sound_library.fit_job.is_none());
    let doc = h.state().session.document();
    assert!(doc.graph.nodes().any(|n| n.kind == "foley.impact" && n.name.ends_with("(fitted)")), "{}", h.state().status);
    // saving the fitted node puts it in the library folder and the list
    h.state_mut().ui.sound_library.save_tags = "glass, mine".into();
    press_on(&mut h, "Save Selected Node", Key::Enter);
    wait(&mut h, |a| a.ui.sound_library.map_job.is_none());
    assert!(h.state().ui.sound_library.entries.iter().any(|e| e.tags.contains(&"mine".to_string())), "{}", h.state().status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_variations_panel_auditions_takes_as_a_game_would_and_writes_the_manifest() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = WeaveApp::with_context(
        &egui::Context::default(),
        Cli {
            template: Some("foley".into()),
            workspace: Some(weavecraft_core::Workspace::Foley),
            panel: Some(crate::dock::Pane::Variations),
            ..Cli::default()
        },
    );
    app.ui.variations.dir = dir.display().to_string();
    app.ui.variations.plan.count = 3;
    app.ui.variations.plan.seconds = 0.3;
    app.ui.variations.plan.spread = 0.5;
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1100.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.step();
    let before = h.state().session.document().clone();
    let mut prev = None;
    for _ in 0..3 {
        press_on(&mut h, "Play Next Take", Key::Enter);
        let take = h.state().ui.variations.playing_take;
        assert!(take.is_some_and(|t| (1..=3).contains(&t)) && take != prev, "{take:?} after {prev:?}");
        prev = take;
    }
    assert!(h.state().playing, "a take plays");
    assert_eq!(h.state().session.document(), &before, "auditioning leaves the document alone");
    for _ in 0..90 {
        h.step();
    }
    assert!(loudest(&h) > 0.01, "the take was heard");
    press_on(&mut h, "Game manifest", Key::Space);
    assert!(h.state().ui.variations.plan.manifest, "the box is ticked by keyboard");
    press_on(&mut h, "Render Variations", Key::Enter);
    wait(&mut h, |a| a.ui.variations.job.is_none());
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n.ends_with("_manifest.csv")) && names.iter().any(|n| n.ends_with("_manifest.json")), "{names:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A small ProRes movie: one flat grey frame per level, 24 frames a second, as QuickTime bytes.
fn movie_bytes(levels: &[u16]) -> Vec<u8> {
    use craft_media::isobmff::{Brand, FourCc, Mp4Writer, SampleEntry, TrackConfig, WriteSample, WriterOptions};
    use craft_video::prores;
    let (w, h) = (32u32, 16u32);
    let cfg = prores::EncoderConfig { threads: false, ..prores::EncoderConfig::new(prores::Profile::Hq, w, h) };
    let mut enc = prores::Encoder::with_config(cfg);
    let mut writer = Mp4Writer::new(std::io::Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let track = writer.add_track(TrackConfig::new(SampleEntry::prores(FourCc(*b"apch"), 32, 16), 24)).unwrap();
    for level in levels {
        let mut frame = prores::Frame::new(w, h, prores::ChromaFormat::Yuv422, 10, false).unwrap();
        frame.y.fill(*level);
        let data = enc.encode(&frame).unwrap();
        writer.write_sample(track, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn the_picture_panel_plays_a_movie_in_time_with_the_transport() {
    let dir = std::env::temp_dir().join(format!("weavecraft-ui-movie-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let movie = dir.join("shot.mov");
    std::fs::write(&movie, movie_bytes(&[100, 400, 700, 900])).unwrap();
    let broken = dir.join("broken.mov");
    std::fs::write(&broken, b"not a movie").unwrap();
    let mut h = harness(Cli { workspace: Some(weavecraft_core::Workspace::Foley), panel: Some(crate::dock::Pane::Picture), ..Cli::default() });
    let add = |h: &mut Harness<'static, WeaveApp>, path: &std::path::Path| {
        h.state_mut().ui.picture.add_path.clear();
        field(h, "Picture folder").focus();
        h.step();
        h.event(Event::Text(path.display().to_string()));
        h.step();
        press_on(h, "Add Picture", Key::Enter);
    };
    add(&mut h, &broken);
    assert!(h.state().status.contains("movie"), "a file that is not a movie says so: {}", h.state().status);
    assert!(h.state().session.document().extras.media.is_empty());
    add(&mut h, &movie);
    assert_eq!(h.state().session.document().extras.media.len(), 1, "the movie is a media reference: {}", h.state().status);
    h.step();
    assert!(h.query_all_by_label_contains("of 4 at 24 fps").next().is_some(), "the movie's own frame count and rate");
    assert!(h.state().ui.picture.textures.contains_key(&0), "the first frame is shown");
    h.state_mut().set_playing(true);
    for _ in 0..300 {
        if h.state().runner.time() >= 0.1 {
            break;
        }
        h.step();
    }
    let at = h.state().runner.time();
    let shown = h.state().ui.picture.textures.keys().copied().max().unwrap();
    assert!(shown >= 2, "the frame follows the clock: frame {shown} at {at:.3} s");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_gesture_drawn_in_a_value_range_drives_a_pitch() {
    let mut h = harness(Cli { panel: Some(crate::dock::Pane::Curves), ..Cli::default() });
    press_on(&mut h, "Add Curve Node", Key::Enter);
    press_on(&mut h, "Value range", Key::Space);
    assert!(h.state().ui.curve.fixed, "the range is on by keyboard");
    h.state_mut().ui.curve.range = (100.0, 2000.0);
    h.state_mut().ui.curve.length = 2.0;
    press_on(&mut h, "Draw Curve", Key::Enter);
    assert!(h.state().ui.curve.draw);
    let rect = h.query_all_by_label_contains("Curve keys").next().unwrap().rect();
    // from high on the left to low on the right
    let (from, to) = (rect.left_top() + vec2(10.0, 10.0), rect.right_bottom() - vec2(10.0, 10.0));
    h.hover_at(from);
    h.step();
    h.drag_at(from);
    h.step();
    for k in 1..=16 {
        h.hover_at(from + (to - from) * (k as f32 / 16.0));
        h.step();
    }
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    h.step();
    let doc = h.state().session.document();
    let node = doc.graph.nodes().find(|n| n.kind == "control.curve").unwrap();
    let keys = weavecraft_nodes::curve::Keys::parse(node.texts.get("keys").unwrap(), 1).keys;
    assert!(keys.len() >= 2, "{keys:?}");
    assert!(keys.iter().all(|(_, v)| (90.0..=2010.0).contains(v)), "drawn in the set range: {keys:?}");
    let (first, last) = (keys.first().unwrap().1, keys.last().unwrap().1);
    assert!(first > 1500.0 && last < 600.0, "high then low, in Hz: {first} → {last}");
}
