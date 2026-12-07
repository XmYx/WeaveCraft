//! UI tests for the operator library: each family's operators are placed from the node search
//! by keys (Tab over the editor, the name typed, Enter), wired, and run by the app's engine; the
//! accessibility check is on.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::{Edge, NodeId, Socket};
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

/// Places a node of the type the app calls `name` from the node search, by keys, at a point
/// `by` from the editor's top left, and gives its id; fails unless it is of type `kind`.
fn place_by_search(h: &mut Harness<'static, WeaveApp>, name: &str, kind: &str, by: [f32; 2]) -> NodeId {
    let at = h.get_by_label("Node graph").rect().min + vec2(by[0], by[1]);
    h.hover_at(at);
    h.run();
    let key = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let mut raw = egui::RawInput { events: vec![key(true), key(false)], ..Default::default() };
    h.state_mut().ui.node_search.take_tab(&mut raw);
    h.input_mut().events.extend(raw.events);
    h.run();
    assert!(h.state().ui.node_search.is_open(), "Tab opened the search for {name}");
    h.event(Event::Text(name.into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let g = &h.state().session.document().graph;
    let newest = g.nodes().max_by_key(|n| n.id).map(|n| (n.id, n.kind.clone()));
    let Some((id, got)) = newest else { panic!("the search added nothing for {name}") };
    assert_eq!(got, kind, "typing {name} and Enter placed the wrong type");
    id
}

fn add(h: &mut Harness<'static, WeaveApp>, kind: &str, pos: [f32; 2]) -> NodeId {
    let spec = weavecraft_nodes::spec(kind, pos).unwrap();
    let Some(Applied::Node(id)) = h.state_mut().apply(Command::AddNode { node: spec }) else { panic!("no node") };
    h.run();
    id
}

fn wire(h: &mut Harness<'static, WeaveApp>, from: (NodeId, u16), to: (NodeId, u16)) {
    let edge = Edge { from: Socket { node: from.0, port: from.1 }, to: Socket { node: to.0, port: to.1 } };
    assert!(h.state_mut().apply(Command::Connect { edge }).is_some(), "{}", h.state().status);
    h.run();
}

fn param(h: &mut Harness<'static, WeaveApp>, id: NodeId, key: &str, value: f64) {
    assert!(h.state_mut().apply(Command::SetParam { id, key: key.into(), value: Some(value) }).is_some(), "{}", h.state().status);
    h.run();
}

/// Runs the app's engine for `seconds` and gives the control value on `port` of `id` after
/// each of `steps` equal slices.
fn sample(h: &mut Harness<'static, WeaveApp>, id: NodeId, port: usize, seconds: f64, steps: usize) -> Vec<f64> {
    let mut seen = Vec::new();
    for _ in 0..steps {
        h.state_mut().runner.run_for(seconds / steps as f64);
        seen.push(h.state().runner.output(id, port).and_then(Value::control).unwrap_or(f64::NAN));
    }
    h.run();
    seen
}

#[test]
fn value_operators_from_the_search_turn_an_lfo_into_triggers_a_toggle_and_steps() {
    let mut h = harness();
    let lfo = add(&mut h, "control.lfo", [20.0, 20.0]);
    param(&mut h, lfo, "rate", 4.0);
    let trig = place_by_search(&mut h, "Trigger", "events.trigger", [300.0, 80.0]);
    param(&mut h, trig, "threshold", 0.0);
    let toggle = place_by_search(&mut h, "Toggle", "events.toggle", [600.0, 80.0]);
    let quant = place_by_search(&mut h, "Quantise", "control.quantise", [300.0, 300.0]);
    param(&mut h, quant, "step", 0.5);
    let clamp = place_by_search(&mut h, "Clamp", "control.clamp", [600.0, 300.0]);
    wire(&mut h, (lfo, 0), (trig, 0));
    wire(&mut h, (trig, 0), (toggle, 0));
    wire(&mut h, (lfo, 0), (quant, 0));
    wire(&mut h, (quant, 0), (clamp, 0));
    let toggled = sample(&mut h, toggle, 0, 2.0, 40);
    let flips = toggled.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(flips >= 4, "a 4 Hz wave rises through 0 about 8 times in two seconds, flipping the toggle: {toggled:?}");
    let held = sample(&mut h, clamp, 0, 1.0, 40);
    assert!(held.iter().all(|v| (0.0..=1.0).contains(v)), "Clamp keeps 0..1: {held:?}");
    assert!(held.iter().all(|v| (v * 2.0 - (v * 2.0).round()).abs() < 1e-9), "Quantise left only halves: {held:?}");
    assert!(held.iter().any(|v| *v > 0.4), "the positive half of the wave comes through");
    assert!(h.state().runner.problems().get(&toggle).is_none());
}

#[test]
fn texture_operators_from_the_search_cut_and_soften_a_picture_in_the_running_engine() {
    let mut h = harness();
    let grad = add(&mut h, "texture.gradient", [20.0, 20.0]);
    let curves = place_by_search(&mut h, "Curves", "texture.curves", [260.0, 40.0]);
    param(&mut h, curves, "middle", 0.8);
    let thresh = place_by_search(&mut h, "Threshold", "texture.threshold", [500.0, 40.0]);
    // the default ramp runs from dark blue to a purple about a fifth bright; split it mid-way
    param(&mut h, thresh, "level", 0.15);
    let blur = place_by_search(&mut h, "Blur", "texture.blur", [740.0, 40.0]);
    param(&mut h, blur, "radius", 12.0);
    let mirror = place_by_search(&mut h, "Mirror", "texture.mirror", [260.0, 300.0]);
    wire(&mut h, (grad, 0), (curves, 0));
    wire(&mut h, (curves, 0), (thresh, 0));
    wire(&mut h, (thresh, 0), (blur, 0));
    wire(&mut h, (grad, 0), (mirror, 0));
    h.state_mut().runner.run_for(0.2);
    h.run();
    let runner = &h.state().runner;
    let tex = |id, port| runner.output(id, port).and_then(Value::texture).cloned().unwrap_or_else(|| panic!("no texture from {id:?}"));
    let (g, c, t, b, m) = (tex(grad, 0), tex(curves, 0), tex(thresh, 0), tex(blur, 0), tex(mirror, 0));
    assert!(c.mean()[0] > g.mean()[0], "a raised middle brightens the ramp");
    assert!(t.px.iter().all(|p| p[0] == 0.0 || p[0] == 1.0), "Threshold leaves two tones");
    assert!(b.px.iter().any(|p| p[0] > 0.05 && p[0] < 0.95), "Blur softens the hard edge");
    let w = i64::from(m.width);
    assert!((m.get(2, 4)[0] - m.get(w - 3, 4)[0]).abs() < 0.05, "Mirror reflects the left half onto the right");
}

#[test]
fn audio_operators_from_the_search_drive_squeeze_and_measure_a_tone_on_the_audio_clock() {
    let mut h = harness();
    let osc = add(&mut h, "audio.osc", [20.0, 20.0]);
    param(&mut h, osc, "amp", 1.0);
    let sat = place_by_search(&mut h, "Saturate", "audio.saturate", [260.0, 40.0]);
    let comp = place_by_search(&mut h, "Sidechain Compressor", "audio.compressor", [500.0, 40.0]);
    let meter = place_by_search(&mut h, "Meter", "audio.meter", [740.0, 40.0]);
    let pan = place_by_search(&mut h, "Pan", "audio.pan", [500.0, 300.0]);
    param(&mut h, pan, "pan", -1.0);
    wire(&mut h, (osc, 0), (sat, 0));
    wire(&mut h, (sat, 0), (comp, 0));
    wire(&mut h, (comp, 0), (meter, 0));
    wire(&mut h, (osc, 0), (pan, 0));
    let reduction = sample(&mut h, comp, 1, 0.5, 5);
    assert!(reduction.iter().all(|r| *r > 3.0), "a full-scale tone is turned down: {reduction:?}");
    let peak = sample(&mut h, meter, 0, 0.2, 2);
    assert!(peak.iter().all(|p| *p < 0.0 && *p > -30.0), "the meter reads the squeezed tone below full scale: {peak:?}");
    let runner = &h.state().runner;
    let level = |port| runner.output(pan, port).and_then(Value::audio).map_or(0.0, |a| a.iter().fold(0.0f32, |m, s| m.max(s.abs())));
    assert!(level(0) > 0.5 && level(1) < 1e-3, "panned hard left, the right output is silent");
}

fn text(h: &mut Harness<'static, WeaveApp>, id: NodeId, key: &str, value: &str) {
    assert!(h.state_mut().apply(Command::SetText { id, key: key.into(), value: Some(value.into()) }).is_some(), "{}", h.state().status);
    h.run();
}

#[test]
fn point_operators_from_the_search_make_attributes_and_use_them_to_move_delete_and_copy() {
    let mut h = harness();
    let sphere = add(&mut h, "geometry.sphere", [20.0, 20.0]);
    param(&mut h, sphere, "count", 400.0);
    let create = place_by_search(&mut h, "Attribute Create", "geometry.attr_create", [240.0, 40.0]);
    param(&mut h, create, "source", 1.0); // point number, 0 to 1
    text(&mut h, create, "name", "w");
    let maths = place_by_search(&mut h, "Attribute Math", "geometry.attr_math", [460.0, 40.0]);
    text(&mut h, maths, "result", "scale");
    text(&mut h, maths, "a", "w");
    param(&mut h, maths, "b", 3.0);
    let push = place_by_search(&mut h, "Move by Attribute", "geometry.attr_push", [680.0, 40.0]);
    text(&mut h, push, "attr", "w");
    let delete = place_by_search(&mut h, "Delete by Attribute", "geometry.attr_delete", [900.0, 40.0]);
    text(&mut h, delete, "attr", "w");
    let dot = add(&mut h, "geometry.grid", [20.0, 300.0]);
    param(&mut h, dot, "cols", 2.0);
    param(&mut h, dot, "rows", 2.0);
    param(&mut h, dot, "size", 0.1);
    let copies = place_by_search(&mut h, "Instance", "geometry.instance", [460.0, 300.0]);
    wire(&mut h, (sphere, 0), (create, 0));
    wire(&mut h, (create, 0), (maths, 0));
    wire(&mut h, (maths, 0), (push, 0));
    wire(&mut h, (push, 0), (delete, 0));
    wire(&mut h, (dot, 0), (copies, 0));
    wire(&mut h, (delete, 0), (copies, 1));
    h.state_mut().runner.run_for(0.2);
    h.run();
    let runner = &h.state().runner;
    let pts = |id| runner.output(id, 0).and_then(Value::geometry).cloned().unwrap_or_else(|| panic!("no points from {id:?}"));
    let (made, scaled, pushed, kept, copied) = (pts(create), pts(maths), pts(push), pts(delete), pts(copies));
    assert!(made.attr("w").is_some_and(|w| w.len() == 400), "Attribute Create gave every point a w");
    assert!(scaled.attr("scale").is_some_and(|s| s.iter().any(|v| *v > 2.0)), "Attribute Math wrote scale = w × 3");
    let radius = |p: &[f32; 3]| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
    assert!(radius(&pushed.pos[399]) > radius(&made.pos[399]) + 0.1, "Move by Attribute pushed the last point out by its w");
    assert!(kept.pos.len() < 400 && !kept.pos.is_empty(), "Delete by Attribute removed the points with w over a half");
    assert_eq!(copied.pos.len(), kept.pos.len() * 4, "Instance put four grid points at every kept point");
    assert!(copied.attr("copy").is_some(), "each copy knows its point");
    for id in [create, maths, push, delete, copies] {
        assert!(h.state().runner.problems().get(&id).is_none(), "{:?}", h.state().runner.problems().get(&id));
    }
}

#[test]
fn v_puts_a_live_viewer_under_every_node_that_follows_the_running_graph() {
    let mut h = harness();
    let lfo = add(&mut h, "control.lfo", [20.0, 20.0]);
    param(&mut h, lfo, "rate", 3.0);
    add(&mut h, "texture.gradient", [260.0, 20.0]);
    add(&mut h, "audio.osc", [500.0, 20.0]);
    add(&mut h, "geometry.sphere", [740.0, 20.0]);
    assert!(!h.state().graph.viewers);
    assert!(h.query_all_by_label_contains(" viewer: ").next().is_none(), "no viewers until asked");
    h.hover_at(h.get_by_label("Node graph").rect().center());
    h.run();
    h.key_press(Key::V);
    h.run();
    assert!(h.state().graph.viewers, "V turned the viewers on");
    h.state_mut().runner.run_for(0.1);
    h.run();
    for node in ["LFO", "Gradient", "Oscillator", "Sphere"] {
        assert!(h.query_all_by_label_contains(&format!("{node} viewer: ")).next().is_some(), "{node} has a viewer");
    }
    let before = h_label(&h, "LFO viewer: ");
    let mut changed = false;
    for _ in 0..6 {
        h.state_mut().runner.run_for(0.05);
        h.run();
        changed |= h_label(&h, "LFO viewer: ") != before;
    }
    assert!(changed, "the LFO's viewer follows its value: {before}");
    assert!(h.state().graph.viewer.history(lfo).len() > 3, "and keeps a sparkline");
    assert!(h_label(&h, "Gradient viewer: ").contains('×'), "a texture shows its picture and size");
    h.key_press(Key::V);
    h.run();
    assert!(h.query_all_by_label_contains(" viewer: ").next().is_none(), "V again hides them");
}

/// The accessible name of the first widget whose name contains `part`.
fn h_label(h: &Harness<'static, WeaveApp>, part: &str) -> String {
    h.query_all_by_label_contains(part).next().and_then(|n| n.accesskit_node().label()).unwrap_or_default()
}

#[test]
fn a_shader_node_from_the_search_draws_on_the_graphics_card_and_names_a_mistakes_line() {
    let mut h = harness();
    let grad = add(&mut h, "texture.gradient", [20.0, 20.0]);
    let sh = place_by_search(&mut h, "Shader", "texture.shader", [300.0, 40.0]);
    param(&mut h, sh, "width", 64.0);
    param(&mut h, sh, "height", 32.0);
    param(&mut h, sh, "p2", 0.75);
    wire(&mut h, (grad, 0), (sh, 0));
    text(&mut h, sh, "code", "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(uv.x, u.p.y, sample_a(uv).b, 1.0);\n}\n");
    h.state_mut().runner.run_for(0.1);
    h.run();
    let drew = h.state().runner.output(sh, 0).and_then(Value::texture).cloned();
    match drew {
        Some(t) => {
            assert_eq!((t.width, t.height), (64, 32));
            assert!(t.get(60, 4)[0] > t.get(2, 4)[0], "red follows uv.x");
            assert!((t.get(10, 10)[1] - 0.75).abs() < 1e-4, "green is the P2 number");
        }
        None => {
            let p = h.state().runner.problems().get(&sh).map(|p| p.text.clone()).unwrap_or_default();
            assert!(p.contains("graphics card"), "with no picture the node says why: {p}");
        }
    }
    text(&mut h, sh, "code", "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(nope);\n}\n");
    h.state_mut().runner.run_for(0.05);
    h.run();
    let mark = h_label(&h, "Shader has a problem");
    assert!(mark.contains("line 2"), "the mark names the user's line: {mark}");
}

#[test]
fn an_audio_expression_from_the_search_keeps_state_from_sample_to_sample_in_the_running_engine() {
    let mut h = harness();
    let osc = add(&mut h, "audio.osc", [20.0, 20.0]);
    param(&mut h, osc, "wave", 1.0); // square
    param(&mut h, osc, "amp", 1.0);
    let ex = place_by_search(&mut h, "Audio Expression", "audio.expr", [300.0, 40.0]);
    // an envelope follower: a register rises at once and decays slowly
    text(&mut h, ex, "expr", "s0 = max(abs(x), s0 * 0.9995)\nout = s0");
    wire(&mut h, (osc, 0), (ex, 0));
    h.state_mut().runner.run_for(0.2);
    h.run();
    assert!(h.state().runner.problems().get(&ex).is_none(), "{:?}", h.state().runner.problems().get(&ex));
    let block = h.state().runner.output(ex, 0).and_then(Value::audio).map(<[f32]>::to_vec).unwrap_or_default();
    assert!(
        !block.is_empty() && block.iter().all(|s| *s > 0.9),
        "the follower holds near the square's level through its zero crossings: {:?}",
        &block[..block.len().min(8)]
    );
    text(&mut h, ex, "expr", "s0 = x\ns0 +");
    // the engine gathers node problems as it runs
    h.state_mut().runner.run_for(0.05);
    h.run();
    let mark = h_label(&h, "Audio Expression has a problem");
    assert!(mark.contains("line 2"), "a broken line is named: {mark}");
}
