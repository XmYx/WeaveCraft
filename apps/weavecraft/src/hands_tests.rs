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

/// Moves the right hand from `from` to `to` slowly, then lets it settle; `other` hands stay as
/// they are.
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

/// Hands on, with the Models window that asks for the hand model put away as Not Now does.
fn hands_on(h: &mut Harness<'static, WeaveApp>) {
    h.state_mut().set_hands(true);
    h.state_mut().ui.dialog = crate::state::Dialog::None;
}

/// Hands on and awake, the right hand pointing at `at`.
fn awake_at(h: &mut Harness<'static, WeaveApp>, at: Pos2) {
    hands_on(h);
    h.step();
    h.step();
    hold(h, &[hand(Shape::Open, Side::Right, at)], 50);
    assert!(h.state().hands.reader.awake, "an open palm held for 0.6 s wakes the hands");
    hold(h, &[hand(Shape::Point, Side::Right, at)], 12);
}

/// A drawn hand whose cursor is exactly at `cursor` on the hands' stage (the default work box,
/// mirrored), for places at the stage's very edges.
fn hand_on(stage: egui::Rect, shape: Shape, side: Side, cursor: Pos2) -> Hand {
    let at = (cursor - stage.min) / stage.size();
    hand(shape, side, pos2(at.x * SCREEN[0], at.y * SCREEN[1]))
}

/// Carries one hand from `from` to `to` at an easy pace and lets it settle; `other` hands stay
/// as they are.
fn carry(h: &mut Harness<'static, WeaveApp>, shape: Shape, side: Side, from: Pos2, to: Pos2, other: &[Hand]) {
    let stage = h.state().hands.seen().screen;
    let steps = ((to - from).length() / 24.0).ceil().max(1.0) as usize;
    for i in 1..=steps {
        let p = from + (to - from) * (i as f32 / steps as f32);
        let mut hands = vec![hand_on(stage, shape, side, p)];
        hands.extend_from_slice(other);
        frame(h, hands);
    }
    let mut hands = vec![hand_on(stage, shape, side, to)];
    hands.extend_from_slice(other);
    hold(h, &hands, 15);
}

/// Every hand in the work box has its cursor at one of `places`, and every place has a cursor.
fn cursors_are_at(h: &Harness<'static, WeaveApp>, places: &[Pos2], why: &str) {
    let cursors: Vec<Pos2> = h.state().hands.shown.iter().filter(|s| s.in_box).map(|s| s.cursor).collect();
    assert_eq!(cursors.len(), places.len(), "{why}: {cursors:?} for {places:?}");
    for place in places {
        assert!(cursors.iter().any(|c| (*c - *place).length() < 4.0), "{why}: no cursor at {place:?}, they are at {cursors:?}");
    }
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
    hands_on(h);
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
    // the request for the model comes by itself, names it, and Not Now puts it away by keyboard
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::Models);
    assert!(h.query_all_by_label_contains("AI Hand Tracking (").next().is_some(), "the Models window lists the hand model");
    let later = h.get_by_label("Not Now");
    later.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::None);
    assert!(h.state().hands.on, "saying not now leaves the mode on");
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

#[test]
fn each_hand_reaches_every_part_of_the_window_in_every_pose_open_palms_included() {
    let mut h = harness(Cli::default());
    awake_at(&mut h, pos2(SCREEN[0] * 0.5, SCREEN[1] * 0.5));
    // the hands' stage is everything the app draws on: the whole window (the test window keeps
    // a few points of margin round the app)
    let stage = h.state().hands.seen().screen;
    assert!(stage.width() > SCREEN[0] - 20.0 && stage.height() > SCREEN[1] - 20.0, "{stage:?}");
    let (l, r, top, bot, mid) = (stage.left(), stage.right(), stage.top(), stage.bottom(), stage.center());
    let open = |side: Side, at: Pos2| hand_on(stage, Shape::Open, side, at);

    // two open palms: one stays put while the other visits the stage's corners, the middles of
    // its edges and its centre; then they swap. The waiting palm is low while the other is in
    // the upper rows and high while it is on the bottom row, so they are never both raised
    // (which would be the Show lock gesture) and never in the same place.
    let (low, high) = (pos2(mid.x, bot), pos2(mid.x, top));
    let upper = [pos2(mid.x, top), pos2(r, top), pos2(r, mid.y), mid, pos2(l, mid.y), pos2(l, bot)];
    let bottom = [pos2(mid.x, bot), pos2(r, bot)];
    let mut at = [mid, low];
    let mut sides = [Side::Right, Side::Left];
    hold(&mut h, &[open(sides[0], at[0]), open(sides[1], at[1])], 20);
    cursors_are_at(&h, &at, "two open palms, each with its own cursor");
    carry(&mut h, Shape::Open, sides[0], at[0], pos2(l, top), &[open(sides[1], at[1])]);
    at[0] = pos2(l, top);
    cursors_are_at(&h, &at, "an open palm carried to the top left corner");
    for round in 0..2 {
        for to in upper {
            carry(&mut h, Shape::Open, sides[0], at[0], to, &[open(sides[1], at[1])]);
            at[0] = to;
            cursors_are_at(&h, &at, "an open palm carried along the upper rows");
        }
        carry(&mut h, Shape::Open, sides[1], at[1], high, &[open(sides[0], at[0])]);
        at[1] = high;
        cursors_are_at(&h, &at, "the waiting palm raised");
        for to in bottom {
            carry(&mut h, Shape::Open, sides[0], at[0], to, &[open(sides[1], at[1])]);
            at[0] = to;
            cursors_are_at(&h, &at, "an open palm carried along the bottom row");
        }
        if round == 0 {
            // the other hand's turn: it goes to the top left corner, and this one waits low
            carry(&mut h, Shape::Open, sides[1], at[1], pos2(l, top), &[open(sides[0], at[0])]);
            at[1] = pos2(l, top);
            carry(&mut h, Shape::Open, sides[0], at[0], low, &[open(sides[1], at[1])]);
            at[0] = low;
            at.swap(0, 1);
            sides.swap(0, 1);
            cursors_are_at(&h, &at, "the hands swapped their parts");
        }
    }
    assert!(h.state().hands.reader.awake, "moving open palms about does not send the hands to sleep");

    // one hand alone, in the other poses, round the four corners (the hand that left is
    // forgotten after a moment)
    let mut here = at[1];
    let side = sides[1];
    hold(&mut h, &[open(side, here)], 40);
    for shape in [Shape::Point, Shape::Relaxed, Shape::Fist] {
        hold(&mut h, &[hand_on(stage, shape, side, here)], 20);
        cursors_are_at(&h, &[here], "the pose changed and the hand stayed");
        for to in [pos2(l, bot), pos2(l, top), pos2(r, top), pos2(r, bot)] {
            carry(&mut h, shape, side, here, to, &[]);
            here = to;
            cursors_are_at(&h, &[here], &format!("a hand in the pose {shape:?} carried to a corner"));
        }
    }
}

#[test]
fn switching_hands_on_gives_them_the_first_camera_and_keeps_a_choice_already_made() {
    use weavecraft_graph::CameraSetting;
    use weavecraft_rt_io::CameraInfo;
    // names no machine has: the test never opens a real camera
    let listed = || {
        vec![
            CameraInfo { id: "weavecraft-test-camera-a".into(), name: "First".into() },
            CameraInfo { id: "weavecraft-test-camera-b".into(), name: "Second".into() },
        ]
    };

    // nothing picked: source 1 becomes the hands camera, on the first camera listed
    let mut h = harness(Cli::default());
    h.state_mut().video.cameras = listed();
    assert_eq!((h.state().hands_setting().source, h.state().device_settings().cameras.len()), (0, 0));
    h.state_mut().set_hands(true);
    h.step();
    let d = h.state().device_settings();
    assert_eq!(d.hands.source, 1);
    assert_eq!(d.camera(1).map(|c| c.camera.as_str()), Some("weavecraft-test-camera-a"));
    assert!(!h.state().playing, "reading hands does not start the patch");
    // and with a hands camera the document needs the hand model, so the Models window lists it
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::Models);
    assert!(h.state().missing_models().iter().any(|n| n.card.id == "hands"));

    // a document that already has a camera on source 3: hands read that one, as it was picked
    let mut h = harness(Cli::default());
    h.state_mut().video.cameras = listed();
    let mut d = h.state().device_settings();
    d.cameras.push(CameraSetting { source: 3, camera: "weavecraft-test-camera-b".into(), ..Default::default() });
    h.state_mut().set_devices(d);
    h.state_mut().set_hands(true);
    h.step();
    let d = h.state().device_settings();
    assert_eq!(d.hands.source, 3);
    assert_eq!(d.cameras.len(), 1, "no other source was given a camera: {:?}", d.cameras);
    assert_eq!(d.camera(3).map(|c| c.camera.as_str()), Some("weavecraft-test-camera-b"));

    // no camera at all: the mode is on, says so, and still asks for the model
    let mut h = harness(Cli::default());
    h.state_mut().set_hands(true);
    h.step();
    assert!(h.state().hands.on && h.state().device_settings().cameras.is_empty());
    assert_eq!(h.state().ui.dialog, crate::state::Dialog::Models);
}
