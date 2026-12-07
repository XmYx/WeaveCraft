//! UI tests for the generator nodes: each is found by typing its name in the node search at the
//! pointer, placed with Enter and runs in the app's engine. Keys are pressed as keys; the
//! accessibility check is on.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_engine::Command;
use weavecraft_graph::{NodeId, Socket};
use weavecraft_nodes::Value;

use crate::Cli;
use crate::app::WeaveApp;

fn harness() -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// Opens the node search over the canvas with Tab, types `query` and places the first match with
/// Enter; returns the new node, which must be of type `kind`.
fn add_by_search(h: &mut Harness<'static, WeaveApp>, query: &str, kind: &str, at: [f32; 2]) -> NodeId {
    let p = h.get_by_label("Node graph").rect().min + vec2(at[0], at[1]);
    h.hover_at(p);
    h.run();
    let key = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let mut raw = egui::RawInput { events: vec![key(true), key(false)], ..Default::default() };
    h.state_mut().ui.node_search.take_tab(&mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
    assert!(h.state().ui.node_search.is_open(), "Tab opens the search");
    h.event(Event::Text(query.into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let doc = h.state().session.document();
    let found = doc.graph.nodes().max_by_key(|n| n.id);
    let found = found.filter(|n| n.kind == kind);
    found.map(|n| n.id).unwrap_or_else(|| panic!("typing {query:?} did not add a {kind}"))
}

fn run(h: &mut Harness<'static, WeaveApp>, seconds: f64) {
    h.state_mut().runner.run_for(seconds);
    h.run();
}

fn set(h: &mut Harness<'static, WeaveApp>, id: NodeId, key: &str, value: f64) {
    assert!(h.state_mut().apply(Command::SetParam { id, key: key.into(), value: Some(value) }).is_some(), "{key} refused");
    h.run();
}

#[test]
fn the_noise_generators_are_found_by_name_and_run_in_the_app() {
    let mut h = harness();
    let tex = add_by_search(&mut h, "noise texture", "texture.noise", [300.0, 200.0]);
    let chan = add_by_search(&mut h, "noise channel", "control.noise", [300.0, 420.0]);
    let field = add_by_search(&mut h, "noise field", "geometry.noise_field", [700.0, 300.0]);
    run(&mut h, 0.3);
    for id in [tex, chan, field] {
        assert!(!h.state().runner.problems().contains_key(&id), "{id:?} is marked");
    }
    let picture = |h: &Harness<'static, WeaveApp>| match h.state().runner.output(tex, 0) {
        Some(Value::Texture(t)) => t.px.clone(),
        other => panic!("no picture: {other:?}"),
    };
    let value_noise = picture(&h);
    // a kind change is one undo step and draws another picture
    set(&mut h, tex, "kind", 3.0);
    set(&mut h, tex, "speed", 0.0);
    run(&mut h, 0.1);
    let cells = picture(&h);
    assert_ne!(value_noise, cells);
    h.state_mut().undo();
    h.run();
    let doc = h.state().session.document();
    assert_eq!(doc.graph.node(tex).and_then(|n| n.params.get("kind").copied()), Some(3.0), "undo took back only the speed");
    // the channel wanders and the field gives points and a probe value
    let a = h.state().runner.output(chan, 0).and_then(Value::control);
    run(&mut h, 1.0);
    let b = h.state().runner.output(chan, 0).and_then(Value::control);
    assert!(a.is_some() && b.is_some() && a != b, "the channel stands still: {a:?} {b:?}");
    match h.state().runner.output(field, 0) {
        Some(Value::Geometry(g)) => assert!(!g.pos.is_empty(), "the field kept no points"),
        other => panic!("no points: {other:?}"),
    }
    assert!(h.state().runner.output(field, 1).and_then(Value::control).is_some_and(|v| (0.0..=1.0).contains(&v)));
}

#[test]
fn an_lfo_locks_to_the_beat_and_its_inspector_offers_the_note_lengths() {
    let mut h = harness();
    let lfo = add_by_search(&mut h, "lfo", "control.lfo", [300.0, 200.0]);
    h.state_mut().selected = Some(lfo);
    h.run();
    assert!(h.query_all_by_label("Length").next().is_some(), "the Inspector shows the note length choice");
    assert!(h.query_all_by_label("Pulse width").next().is_some());
    set(&mut h, lfo, "wave", 2.0);
    set(&mut h, lfo, "sync", 1.0);
    set(&mut h, lfo, "division", 5.0);
    // at the document's tempo a quarter note is one cycle: sampling every quarter note gives the
    // same value, an eighth note later another
    let bpm = h.state().session.document().transport.bpm;
    let quarter = 60.0 / bpm;
    run(&mut h, quarter * 0.25);
    let at = |h: &Harness<'static, WeaveApp>| h.state().runner.output(lfo, 0).and_then(Value::control).unwrap_or(f64::NAN);
    let a = at(&h);
    run(&mut h, quarter);
    let b = at(&h);
    run(&mut h, quarter * 0.5);
    let c = at(&h);
    assert!((a - b).abs() < 0.1, "a quarter note later the saw is back where it was: {a} {b}");
    assert!((a - c).abs() > 0.5, "an eighth note on it is elsewhere: {a} {c}");
}

#[test]
fn shapes_and_patterns_are_found_by_name_and_draw_in_the_app() {
    let mut h = harness();
    let pattern = add_by_search(&mut h, "pattern", "texture.pattern", [300.0, 200.0]);
    let shape = add_by_search(&mut h, "shape", "texture.shape", [300.0, 420.0]);
    h.state_mut().selected = Some(shape);
    h.run();
    assert!(h.query_all_by_label("Points").next().is_some(), "the Inspector shows the star's points");
    run(&mut h, 0.1);
    let picture = |h: &Harness<'static, WeaveApp>, id: NodeId| match h.state().runner.output(id, 0) {
        Some(Value::Texture(t)) => t.px.clone(),
        other => panic!("no picture: {other:?}"),
    };
    let checker = picture(&h, pattern);
    let circle = picture(&h, shape);
    set(&mut h, pattern, "kind", 3.0);
    set(&mut h, shape, "kind", 5.0);
    run(&mut h, 0.1);
    assert_ne!(checker, picture(&h, pattern), "rings draw otherwise than a checkerboard");
    let star = picture(&h, shape);
    let cover = |px: &[[f32; 4]]| px.iter().map(|q| q[3]).sum::<f32>();
    assert!(cover(&star) < cover(&circle), "a star covers less than its circle");
}

#[test]
fn the_test_card_and_test_signal_are_found_by_name_and_run_in_the_app() {
    let mut h = harness();
    let card = add_by_search(&mut h, "test card", "texture.test_card", [300.0, 200.0]);
    let tone = add_by_search(&mut h, "test signal", "audio.test_signal", [300.0, 420.0]);
    set(&mut h, card, "level", 1.0);
    set(&mut h, tone, "level", -6.0);
    run(&mut h, 0.2);
    match h.state().runner.output(card, 0) {
        Some(Value::Texture(t)) => assert_eq!(t.get(0, 0), [1.0, 1.0, 1.0, 1.0], "the bars start white"),
        other => panic!("no picture: {other:?}"),
    }
    match h.state().runner.output(tone, 0) {
        Some(Value::Audio(a)) => {
            let peak = a.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((peak - 0.5).abs() < 0.03, "a sine at -6 dBFS peaks near half scale: {peak}");
        }
        other => panic!("no sound: {other:?}"),
    }
}

#[test]
fn the_audio_generators_are_found_by_name_and_sound_in_the_app() {
    let mut h = harness();
    let metro = add_by_search(&mut h, "metronome", "events.metro", [100.0, 200.0]);
    let voice = add_by_search(&mut h, "synth voice", "audio.voice", [400.0, 120.0]);
    let drum = add_by_search(&mut h, "drum hit", "audio.drum", [400.0, 360.0]);
    let grains = add_by_search(&mut h, "granular", "audio.granular", [700.0, 120.0]);
    for to in [voice, drum] {
        let edge = weavecraft_graph::Edge { from: Socket { node: metro, port: 0 }, to: Socket { node: to, port: 0 } };
        assert!(h.state_mut().apply(Command::Connect { edge }).is_some(), "the metronome wires to the trigger");
    }
    let edge = weavecraft_graph::Edge { from: Socket { node: voice, port: 0 }, to: Socket { node: grains, port: 0 } };
    assert!(h.state_mut().apply(Command::Connect { edge }).is_some());
    h.run();
    let loudest = |h: &Harness<'static, WeaveApp>, id: NodeId| match h.state().runner.output(id, 0) {
        Some(Value::Audio(a)) => a.iter().fold(0.0f32, |m, s| m.max(s.abs())),
        _ => 0.0,
    };
    let (mut heard_voice, mut heard_drum, mut heard_grains) = (0.0f32, 0.0f32, 0.0f32);
    for _ in 0..300 {
        h.state_mut().runner.step();
        heard_voice = heard_voice.max(loudest(&h, voice));
        heard_drum = heard_drum.max(loudest(&h, drum));
        heard_grains = heard_grains.max(loudest(&h, grains));
    }
    assert!(heard_voice > 0.01 && heard_drum > 0.01, "the beat plays the voice and the drum: {heard_voice} {heard_drum}");
    assert!(heard_grains > 0.001, "the granular player replays the voice: {heard_grains}");
}

#[test]
fn particles_emit_from_a_shape_and_burst_in_the_app() {
    let mut h = harness();
    let swarm = add_by_search(&mut h, "particles", "physics.particles", [300.0, 200.0]);
    h.state_mut().selected = Some(swarm);
    h.run();
    assert!(h.query_all_by_label("Emitter").next().is_some(), "the Inspector offers the emitter shapes");
    set(&mut h, swarm, "shape", 2.0);
    set(&mut h, swarm, "size", 2.0);
    set(&mut h, swarm, "wind_x", 4.0);
    run(&mut h, 0.5);
    match h.state().runner.output(swarm, 0) {
        Some(Value::Geometry(g)) => {
            assert!(g.pos.len() > 50, "{} particles", g.pos.len());
            assert!(g.pos.iter().any(|q| q[2].abs() > 0.5), "born across the disc");
        }
        other => panic!("no particles: {other:?}"),
    }
}

#[test]
fn typed_text_is_drawn_in_an_embedded_font_in_the_app() {
    let mut h = harness();
    let text = add_by_search(&mut h, "text font", "texture.text", [300.0, 200.0]);
    h.state_mut().selected = Some(text);
    h.run();
    assert!(h.query_all_by_label("Font family").next().is_some(), "the Inspector offers the font family");
    let typed = Command::SetText { id: text, key: "text".into(), value: Some("Hello\nworld".into()) };
    assert!(h.state_mut().apply(typed).is_some());
    h.run();
    set(&mut h, text, "width", 1024.0);
    set(&mut h, text, "height", 512.0);
    run(&mut h, 0.1);
    let ink = |h: &Harness<'static, WeaveApp>| match h.state().runner.output(text, 0) {
        Some(Value::Texture(t)) => t.px.iter().map(|q| q[3]).sum::<f32>(),
        other => panic!("no picture: {other:?}"),
    };
    if weavecraft_nodes::text::face_names().is_empty() {
        // a build without craft-fonts says why it draws nothing
        assert!(h.state().runner.problems().contains_key(&text), "no fonts and no mark");
        return;
    }
    let small = ink(&h);
    assert!(small > 10.0, "the text is drawn: {small}");
    set(&mut h, text, "size", 96.0);
    run(&mut h, 0.1);
    assert!(ink(&h) > small * 2.5, "twice the size is about four times the ink");
}
