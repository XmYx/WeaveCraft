//! UI tests for Hands mode: drawn hands are fed in place of a camera, frame by frame, and the
//! pointer events the mode makes are handed to egui as `raw_input_hook` does in the app. Keys are
//! pressed as keys; the accessibility check is on.

use egui::{Key, Modifiers, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use weavecraft_graph::HandsSetting;
use weavecraft_vision::hands::{Features, Hand, Shape, Side, Synth, synth};

use crate::Cli;
use crate::app::WeaveApp;

const PICTURE: [f32; 2] = [1280.0, 720.0];
const SCREEN: [f32; 2] = [1600.0, 1000.0];

fn harness(cli: Cli) -> Harness<'static, WeaveApp> {
    let app = WeaveApp::with_context(&egui::Context::default(), cli);
    let mut h = crate::framework::kittest()
        .with_size(vec2(SCREEN[0], SCREEN[1]))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

/// A drawn hand whose palm is where the camera would see it for the cursor to start at `cursor`
/// (the default work box, mirrored).
fn hand(shape: Shape, side: Side, cursor: Pos2) -> Hand {
    let b = HandsSetting::default().work_box;
    let at = [cursor.x / SCREEN[0], cursor.y / SCREEN[1]];
    let v = [b[0] + at[0] * (b[2] - b[0]), b[1] + at[1] * (b[3] - b[1])];
    let target = [(1.0 - v[0]) * PICTURE[0], v[1] * PICTURE[1]];
    let mut h = synth(Synth { shape, side, size: 90.0, ..Synth::default() });
    let palm = Features::of(&h).palm;
    for p in &mut h.points {
        p[0] += target[0] - palm[0];
        p[1] += target[1] - palm[1];
    }
    h
}

/// One frame with these hands in front of the camera. The pointer events the mode makes go to
/// egui with the next frame, all together, as `raw_input_hook` hands them over in the app.
fn frame(h: &mut Harness<'static, WeaveApp>, hands: Vec<Hand>) {
    h.state_mut().hands.feed(hands, PICTURE);
    h.step();
    let events = h.state_mut().hands.take_events();
    h.input_mut().events.extend(events);
}

fn hold(h: &mut Harness<'static, WeaveApp>, hands: &[Hand], frames: usize) {
    for _ in 0..frames {
        frame(h, hands.to_vec());
    }
}

/// Moves the right hand from `from` to `to` slowly (so the cursor follows one to one), then
/// lets it settle; `other` hands stay as they are.
fn glide(h: &mut Harness<'static, WeaveApp>, shape: Shape, from: Pos2, to: Pos2, other: &[Hand]) {
    let steps = ((to - from).length() / 8.0).ceil().max(1.0) as usize;
    for i in 1..=steps {
        let p = from + (to - from) * (i as f32 / steps as f32);
        let mut hands = vec![hand(shape, Side::Right, p)];
        hands.extend_from_slice(other);
        frame(h, hands);
    }
    let mut hands = vec![hand(shape, Side::Right, to)];
    hands.extend_from_slice(other);
    hold(h, &hands, 20);
}

/// Hands on and awake, the right hand pointing at `at`.
fn awake_at(h: &mut Harness<'static, WeaveApp>, at: Pos2) {
    h.state_mut().set_hands(true);
    h.step();
    h.step();
    hold(h, &[hand(Shape::Open, Side::Right, at)], 50);
    assert!(h.state().hands.reader.awake, "an open palm held for 0.6 s wakes the hands");
    hold(h, &[hand(Shape::Point, Side::Right, at)], 12);
}

fn cursor(h: &Harness<'static, WeaveApp>) -> Pos2 {
    h.state().hands.shown.first().map_or(Pos2::ZERO, |s| s.cursor)
}

/// Hands on over a graph of one node in the middle of the editor: its id and a point on its
/// header's middle (clear of the ports at its sides).
fn one_node(h: &mut Harness<'static, WeaveApp>) -> (weavecraft_graph::NodeId, Pos2) {
    let spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).expect("a Value node");
    let Some(weavecraft_engine::Applied::Node(id)) = h.state_mut().apply(weavecraft_engine::Command::AddNode { node: spec }) else { panic!("no node") };
    h.step();
    h.state_mut().graph.centre_on([86.0, 20.0]);
    h.state_mut().set_hands(true);
    h.step();
    h.step();
    let seen = h.state().hands.seen();
    let n = seen.nodes.first().expect("the editor noted its node");
    assert!(seen.graph.is_some_and(|canvas| canvas.contains_rect(n.rect.expand(120.0))), "the node is well inside the canvas");
    (id, pos2(n.rect.center().x, n.rect.top() + 14.0))
}

fn pos_of(h: &Harness<'static, WeaveApp>, id: weavecraft_graph::NodeId) -> [f32; 2] {
    h.state().session.document().graph.node(id).map_or([0.0, 0.0], |n| n.pos)
}

#[test]
fn hands_turn_on_by_key_say_what_is_missing_and_turn_off_leaving_the_view_as_it_was() {
    let mut h = harness(Cli::default());
    let zoom = h.state().graph.zoom;
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::H);
    h.run();
    assert!(h.state().hands.on);
    assert!(h.state().graph.zoom > zoom, "the editor is drawn larger for hand targets");
    assert!(h.state().status.contains("no hand model"), "nothing pretends a camera is being read: {}", h.state().status);
    assert!(h.query_all_by_label_contains("no tracker").next().is_some(), "the strip says so too");
    assert!(h.query_all_by_label("Hold to play").next().is_some() && h.query_all_by_label("Hold to rewind").next().is_some());
    // Show lock by key, and the strip says it
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::K);
    h.run();
    assert!(h.state().hands.reader.show_lock);
    assert!(h.query_all_by_label_contains("Show lock").next().is_some());
    // the chip is a button for the keyboard too
    let chip = h.get_by_label("Hold to play");
    chip.focus();
    h.run();
    h.key_press(Key::Enter);
    h.step();
    assert!(h.state().playing);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::H);
    h.step();
    h.step();
    assert!(!h.state().hands.on);
    assert!((h.state().graph.zoom - zoom).abs() < 1.0e-4);
    assert!(h.query_all_by_label("Hold to rewind").next().is_none(), "the strip goes with the mode");
}

#[test]
fn a_pinch_drags_a_node_as_one_undo_step_and_hands_asleep_move_nothing() {
    let mut h = harness(Cli::default());
    let (id, grab) = one_node(&mut h);
    let before = pos_of(&h, id);
    // asleep: a pinch and a drag on the node do nothing
    hold(&mut h, &[hand(Shape::Point, Side::Right, grab)], 6);
    hold(&mut h, &[hand(Shape::Pinch, Side::Right, grab)], 10);
    glide(&mut h, Shape::Pinch, grab, grab + vec2(60.0, 90.0), &[]);
    hold(&mut h, &[], 30);
    assert_eq!(pos_of(&h, id), before);
    // awake: the cursor goes where the hand points, and a pinch drags the node there
    let start = pos2(900.0, 640.0);
    awake_at(&mut h, start);
    glide(&mut h, Shape::Point, start, grab, &[]);
    let c = cursor(&h);
    assert!((c - grab).length() < 4.0, "a slow hand moves the cursor one to one: {c:?} for {grab:?}");
    hold(&mut h, &[hand(Shape::Pinch, Side::Right, grab)], 10);
    glide(&mut h, Shape::Pinch, grab, grab + vec2(60.0, 90.0), &[]);
    assert_eq!(pos_of(&h, id), before, "nothing is committed while the pinch holds");
    hold(&mut h, &[hand(Shape::Open, Side::Right, grab + vec2(60.0, 90.0))], 12);
    let after = pos_of(&h, id);
    let zoom = h.state().graph.zoom;
    assert!(
        ((after[0] - before[0]) * zoom - 60.0).abs() < 20.0 && ((after[1] - before[1]) * zoom - 90.0).abs() < 20.0,
        "{before:?} to {after:?} at zoom {zoom}"
    );
    assert_eq!(h.state().selected, Some(id));
    h.state_mut().undo();
    assert_eq!(pos_of(&h, id), before, "one undo step puts it back");
}

#[test]
fn show_lock_refuses_a_node_drag_until_the_other_palm_is_the_clutch() {
    let mut h = harness(Cli::default());
    let (id, grab) = one_node(&mut h);
    let before = pos_of(&h, id);
    let start = pos2(900.0, 640.0);
    awake_at(&mut h, start);
    h.state_mut().set_show_lock(true);
    glide(&mut h, Shape::Point, start, grab, &[]);
    hold(&mut h, &[hand(Shape::Pinch, Side::Right, grab)], 10);
    glide(&mut h, Shape::Pinch, grab, grab + vec2(60.0, 90.0), &[]);
    hold(&mut h, &[hand(Shape::Open, Side::Right, grab + vec2(60.0, 90.0))], 12);
    assert_eq!(pos_of(&h, id), before, "an edit in Show lock needs the clutch");
    assert!(h.state().status.contains("clutch"), "{}", h.state().status);
    // the left palm open, low at the side: the clutch
    let clutch = [hand(Shape::Open, Side::Left, pos2(300.0, 880.0))];
    let with = |right: Hand| vec![right, clutch[0]];
    hold(&mut h, &with(hand(Shape::Point, Side::Right, grab + vec2(60.0, 90.0))), 14);
    glide(&mut h, Shape::Point, grab + vec2(60.0, 90.0), grab, &clutch);
    assert!(h.state().hands.reader.clutch);
    hold(&mut h, &with(hand(Shape::Pinch, Side::Right, grab)), 10);
    glide(&mut h, Shape::Pinch, grab, grab + vec2(60.0, 90.0), &clutch);
    hold(&mut h, &with(hand(Shape::Open, Side::Right, grab + vec2(60.0, 90.0))), 12);
    assert_ne!(pos_of(&h, id), before, "with the clutch held the node moves");
}

#[test]
fn a_loop_drawn_in_the_air_becomes_a_hand_zone_node_in_one_undo_step() {
    let mut h = harness(Cli::default());
    let centre = pos2(1000.0, 560.0);
    let on_ring = |turn: f32| centre + vec2((turn * std::f32::consts::TAU).cos(), (turn * std::f32::consts::TAU).sin()) * 150.0;
    awake_at(&mut h, on_ring(0.0));
    hold(&mut h, &[hand(Shape::Pen, Side::Right, on_ring(0.0))], 10);
    for i in 1..=90 {
        frame(&mut h, vec![hand(Shape::Pen, Side::Right, on_ring(i as f32 / 96.0))]);
    }
    assert!(h.state().hands.reader.trail.len() > 20, "the stroke is drawn as it is made");
    // the pen is lifted near where it started: a ghost, kept after its hold
    hold(&mut h, &[hand(Shape::Point, Side::Right, on_ring(0.98))], 14);
    assert!(h.state().hands.reader.ghost.is_some(), "a closed loop reads as a zone");
    assert_eq!(h.state().session.document().graph.node_count(), 0, "a ghost is not yet in the document");
    hold(&mut h, &[hand(Shape::Relaxed, Side::Right, on_ring(0.98))], 60);
    let (count, zone) = {
        let g = &h.state().session.document().graph;
        (g.node_count(), g.nodes().find(|n| n.kind == weavecraft_nodes::hands::HAND_ZONE).map(|n| (n.params.get("rx").copied(), n.params.get("kind").copied())))
    };
    assert_eq!(count, 1);
    let (rx, kind) = zone.expect("a Hand Zone node");
    assert_eq!(kind, Some(0.0));
    assert!(rx.is_some_and(|r| r > 0.02 && r < 0.3), "the region has the size that was drawn: {rx:?}");
    h.state_mut().undo();
    assert_eq!(h.state().session.document().graph.node_count(), 0, "the node and its shape are one step");
}

#[test]
fn the_devices_pane_has_the_hands_row_and_its_choices_are_the_documents() {
    let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
    let mut h = crate::framework::kittest().with_size(vec2(520.0, 1400.0)).with_accessibility_check(true).with_max_steps(8).build_ui_state(
        |ui, app: &mut WeaveApp| {
            egui::ScrollArea::vertical().show(ui, |ui| crate::hands::devices_section(app, ui));
        },
        app,
    );
    h.run();
    for label in ["Hands mode", "Hands camera", "Editing hand", "Hands profile", "Show skeleton", "Calibrate work box"] {
        assert!(h.query_all_by_label_contains(label).next().is_some(), "{label}");
    }
    assert!(h.state().hands_setting().mirror);
    let mirror = h.get_by_label("Mirror");
    mirror.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(!h.state().hands_setting().mirror, "saved with the document");
    assert!(h.state().session.can_undo(), "through the Change Devices command");
    // calibrating with no hands in view says what to do and changes nothing
    let cal = h.get_by_label("Calibrate work box");
    cal.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().status.contains("both hands"), "{}", h.state().status);
    assert_eq!(h.state().hands_setting().work_box, HandsSetting::default().work_box);
    // turning the mode on from here says what is missing, in the row itself
    let on = h.get_by_label("Hands mode");
    on.focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.state().hands.on);
    assert!(h.query_all_by_label_contains("no hand model").next().is_some());
}
