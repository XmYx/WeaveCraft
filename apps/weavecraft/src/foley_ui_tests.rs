//! UI tests for the Foley models in the running app: a physics contact strikes a sound while
//! playing, and a model found by the node search by keys is heard. Keys are pressed as keys; the
//! accessibility check is on.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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
