//! Hands mode: play and edit the patch with bare hands in front of a camera.
//!
//! Once a frame ([`frame`]) the newest detections go through the tracker
//! (`weavecraft_vision::hands`), each tracked hand gets a cursor, the gesture reader
//! (`hands_reader.rs`) turns poses and motion into intents, and each intent becomes what it
//! stands for: an action of the action table, an engine command (one undo step), a change of the
//! view, or pointer events for egui, so a pinch drags whatever the mouse could drag. The same
//! tracked hands are handed to the AI Hands and Hand Zone nodes, so a hand is tracked once even
//! when it steers and plays at the same time.
//!
//! The cursor is where the hand is: the palm's place in the work box, laid over the whole window,
//! in every pose (an open palm moves it like any other). Moving the real mouse takes the pointer
//! back for a second.
//!
//! Detections come from a [`HandDetector`] on a worker thread, fed with the frames of the live
//! video source picked in the Devices pane. The detector is AI Hand Tracking on the shared model
//! runtime ([`detector`]); while its model is not downloaded the mode says so and reads no hands.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, Rect, Ui, Vec2, pos2, vec2};
use weavecraft_ai::card::HAND_TRACKING;
use weavecraft_ai::{Input, Lane, LaneState, Output, Picture, Request};
use weavecraft_engine::Command;
use weavecraft_graph::{Edge, HandsProfile, HandsSetting, NodeId};
use weavecraft_nodes::Image;
use weavecraft_vision::hands::{Hand, HandDetector, HandTracker, Side, Tracked, joint};
use weavecraft_vision::image::Rgba;

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::gestures::{self, MOUSE_WINS};
use crate::hands_reader::{Chip, HandIn, Intent, ParamRow, Reader, Scene, SceneNode, ZoneShape};

/// How much larger the node editor is drawn while Hands is on: hand targets need the room.
pub const NODE_SCALE: f32 = 1.4;
/// Seconds a toast stays up.
const TOAST: f64 = 2.5;
/// Seconds of continuous use after which the status bar suggests a rest, once.
const REST_AFTER: f64 = 20.0 * 60.0;

/// AI Hand Tracking as a [`HandDetector`]: each picture is one job on the model's lane.
struct LaneDetector {
    lane: Lane,
}

impl HandDetector for LaneDetector {
    fn detect(&mut self, image: &Rgba) -> Result<Vec<Hand>, String> {
        let side = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        let picture = Picture::new(side(image.width), side(image.height), image.px.clone()).map_err(|e| e.to_string())?;
        let request = Request::new().with(Input::Picture(Arc::new(picture))).map_err(|e| e.to_string())?;
        let before = self.lane.latest().map(|f| f.seq);
        self.lane.submit(request, 0.0);
        // the first picture also waits for the model to load
        let frame = self.lane.wait(Duration::from_secs(20));
        if let LaneState::Failed(e) = self.lane.state() {
            return Err(e.to_string());
        }
        let frame = frame.filter(|f| Some(f.seq) != before).ok_or_else(|| tl!("the model did not answer in time").to_string())?;
        let Output::Vector(numbers) = &frame.output else { return Err(tl!("the model gave no hands").to_string()) };
        let hands = weavecraft_ai_burn::hands::unpack(numbers);
        Ok(hands.into_iter().map(|h| Hand { side: if h.left { Side::Left } else { Side::Right }, score: h.score, points: h.points }).collect())
    }
}

/// The detector that reads hands from a camera frame: AI Hand Tracking, on the shared model
/// runtime.
pub fn detector() -> Box<dyn HandDetector> {
    Box::new(LaneDetector { lane: weavecraft_ai::runtime().lane(&HAND_TRACKING) })
}

/// One frame's detections with the size of the picture they were found in.
struct Detected {
    hands: Result<Vec<Hand>, String>,
    size: [f32; 2],
    took_ms: f32,
}

/// The detector on its own thread: the newest frame in, its hands out. A frame that arrives
/// while the detector is busy is dropped, never queued.
struct Worker {
    frames: mpsc::SyncSender<Arc<Image>>,
    found: mpsc::Receiver<Detected>,
}

impl Worker {
    fn spawn(mut detector: Box<dyn HandDetector>) -> Option<Worker> {
        let (frames, taken) = mpsc::sync_channel::<Arc<Image>>(1);
        let (out, found) = mpsc::channel();
        let run = move || {
            while let Ok(frame) = taken.recv() {
                let started = Instant::now();
                let image = Rgba { width: frame.width as usize, height: frame.height as usize, px: frame.px.clone() };
                let hands = detector.detect(&image);
                let sent = out.send(Detected { hands, size: [frame.width as f32, frame.height as f32], took_ms: started.elapsed().as_secs_f32() * 1000.0 });
                if sent.is_err() {
                    break;
                }
            }
        };
        std::thread::Builder::new().name("weavecraft-hands".into()).spawn(run).ok()?;
        Some(Worker { frames, found })
    }
}

/// A hand as it is drawn: its tracked points in the camera view as shown, and its cursor.
#[derive(Clone, Copy, Debug)]
pub struct Shown {
    pub id: u32,
    /// The points in the camera view as shown: 0..1 across (mirrored when the mirror is on) and
    /// 0..1 down.
    pub points: [[f32; 2]; weavecraft_vision::hands::LANDMARKS],
    pub cursor: Pos2,
    /// The point of the hand the cursor sits on (the pinch point, or the index fingertip).
    pub anchor: [f32; 2],
    pub in_box: bool,
    pub score: f32,
    pub unseen: f64,
}

/// A parameter being turned.
pub struct Turning {
    node: NodeId,
    key: String,
    pub label: String,
    start: f64,
    pub value: f64,
    min: f64,
    max: f64,
    log: bool,
}

impl Turning {
    /// Where the value and the value it started from are in the parameter's range, 0 to 1.
    pub fn places(&self) -> (f32, f32) {
        let u = |v: f64| crate::perform::to_unit(v, self.min, self.max, self.log) as f32;
        (u(self.value), u(self.start))
    }
}

/// What Hands mode keeps.
pub struct Hands {
    /// The mode is on (View ▸ Hands).
    pub on: bool,
    pub reader: Reader,
    tracker: HandTracker,
    /// What is on screen this frame, being noted by the panels as they draw.
    scene: Scene,
    /// What was on screen last frame: what the reader reaches.
    seen: Scene,
    /// The newest detections not yet taken.
    fed: Option<(Vec<Hand>, [f32; 2])>,
    /// The camera picture's size.
    picture: [f32; 2],
    pub shown: Vec<Shown>,
    /// Hands was switched on before this machine's cameras were listed: the first one listed
    /// becomes the hands camera.
    want_camera: bool,
    /// Pointer events for egui's next frame.
    events: Vec<Event>,
    pressed: bool,
    /// When the real mouse last moved.
    mouse_at: Option<f64>,
    now: f64,
    pub toast: Option<(String, f64)>,
    pub turning: Option<Turning>,
    glide: Vec2,
    worker: Option<Worker>,
    /// What stops hands from being read, in words for the user.
    pub problem: Option<String>,
    /// Detections a second, and the detector's time for the last one in milliseconds.
    pub rate: f32,
    pub took_ms: f32,
    fed_at: Option<f64>,
    awake_since: Option<f64>,
    rest_told: bool,
    bookmark: usize,
    pedal_down: bool,
    pedal_learn: bool,
    fed_live: bool,
}

impl Default for Hands {
    fn default() -> Self {
        Hands {
            on: false,
            reader: Reader::default(),
            tracker: HandTracker::default(),
            scene: Scene::default(),
            seen: Scene::default(),
            fed: None,
            picture: [1280.0, 720.0],
            shown: Vec::new(),
            want_camera: false,
            events: Vec::new(),
            pressed: false,
            mouse_at: None,
            now: 0.0,
            toast: None,
            turning: None,
            glide: Vec2::ZERO,
            worker: None,
            problem: None,
            rate: 0.0,
            took_ms: 0.0,
            fed_at: None,
            awake_since: None,
            rest_told: false,
            bookmark: 0,
            pedal_down: false,
            pedal_learn: false,
            fed_live: false,
        }
    }
}

impl Hands {
    /// Hands this frame's detections to the mode: from the detector's thread, or from a test.
    /// `size` is the camera picture's size in pixels.
    pub fn feed(&mut self, hands: Vec<Hand>, size: [f32; 2]) {
        self.fed = Some((hands, size));
    }

    /// Whether the hands act (the mode is on and they are awake).
    pub fn awake(&self) -> bool {
        self.on && self.reader.awake
    }

    /// The real mouse moved a moment ago: the hand cursors stand back.
    pub fn mouse_has_it(&self) -> bool {
        self.mouse_at.is_some_and(|m| self.now - m < MOUSE_WINS)
    }

    /// The time of this frame, in seconds.
    pub fn now(&self) -> f64 {
        self.now
    }

    /// The camera picture's width over its height.
    pub fn aspect(&self) -> f32 {
        (self.picture[0] / self.picture[1].max(1.0)).clamp(0.25, 4.0)
    }

    /// What was on screen last frame.
    pub fn seen(&self) -> &Scene {
        &self.seen
    }

    /// The pointer events made since they were last taken: `raw_input_hook` hands them to egui.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The node editor notes what it drew: its canvas, its nodes with their ports, its wires.
    pub fn note_graph(&mut self, canvas: Rect, nodes: Vec<SceneNode>, wires: Vec<(Edge, Pos2, Pos2)>) {
        if self.on {
            self.scene.graph = Some(canvas);
            self.scene.nodes = nodes;
            self.scene.wires = wires;
        }
    }

    /// A parameter row a hand can grab and turn.
    pub fn note_param(&mut self, node: NodeId, key: &str, rect: Rect) {
        if self.on && self.scene.params.len() < 256 {
            self.scene.params.push(ParamRow { node, key: key.to_string(), rect });
        }
    }

    /// A surface that plays the patch: live in Show lock without the clutch.
    pub fn note_play(&mut self, rect: Rect) {
        if self.on && self.scene.play.len() < 256 {
            self.scene.play.push(rect);
        }
    }

    /// A chip of the Hands strip a pinch can hold.
    pub fn note_chip(&mut self, chip: Chip, rect: Rect) {
        self.scene.chips.push((chip, rect));
    }

    /// Where a held node is thrown away.
    pub fn note_bin(&mut self, rect: Rect) {
        self.scene.bin = Some(rect);
    }

    /// A camera frame of live video source `source` (0-based): passed to the detector when it is
    /// the source hands are read from.
    pub fn offer(&mut self, source: usize, setting: &HandsSetting, frame: &Arc<Image>) {
        if self.on
            && usize::from(setting.source) == source + 1
            && let Some(w) = &self.worker
        {
            // a busy detector skips the frame: the newest wins
            let _ = w.frames.try_send(frame.clone());
        }
    }

    fn say(&mut self, text: String) {
        self.toast = Some((text, self.now));
    }

    fn pointer_event(&mut self, pos: Pos2, pressed: Option<bool>) {
        self.events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed
            && pressed != self.pressed
        {
            self.pressed = pressed;
            self.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
    }

    fn key_event(&mut self, key: Key) {
        for pressed in [true, false] {
            self.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        }
    }

    /// Starts or stops the detector as the mode and its source ask, and says what is missing.
    fn ensure_worker(&mut self, setting: &HandsSetting) {
        if !self.on {
            self.worker = None;
            self.problem = None;
            return;
        }
        if setting.source == 0 {
            self.worker = None;
        }
        if self.worker.is_some() {
            return;
        }
        match weavecraft_ai::runtime().status(&HAND_TRACKING).error(&HAND_TRACKING) {
            Some(e) => {
                self.problem =
                    Some(tlf!("AI Hand Tracking has no hand model here yet ({reason}). Check Models… in the File menu offers the download.", reason = e));
            }
            None if setting.source == 0 => self.problem = Some(tl!("Pick the camera source hands are read from in the Devices pane.").to_string()),
            None => match Worker::spawn(detector()) {
                Some(w) => {
                    self.worker = Some(w);
                    self.problem = None;
                }
                None => self.problem = Some(tl!("AI Hand Tracking could not start its thread.").to_string()),
            },
        }
    }
}

/// The app's part of `raw_input_hook`: notes whether the real mouse moved, then adds the hand
/// pointer's events for this frame.
pub fn before_input(app: &mut WeaveApp, raw: &mut egui::RawInput) {
    if !app.hands.on {
        return;
    }
    let mouse = raw.events.iter().any(|e| matches!(e, Event::PointerMoved(_) | Event::PointerButton { .. } | Event::MouseWheel { .. }));
    if mouse {
        app.hands.mouse_at = Some(raw.time.unwrap_or(app.hands.now));
    }
    raw.events.append(&mut app.hands.take_events());
}

impl WeaveApp {
    /// The hands setting of the document.
    pub fn hands_setting(&self) -> HandsSetting {
        self.session.document().extras.devices.hands
    }

    /// Turns Hands mode on or off. On, the node editor is drawn larger for hand targets; off,
    /// anything a hand was doing is dropped and the editor goes back to its size.
    pub fn set_hands(&mut self, on: bool) {
        if self.hands.on == on {
            return;
        }
        self.hands.on = on;
        self.hands.want_camera = false;
        // a camera first, then the detector; what the camera step said is kept for the status
        let before = std::mem::take(&mut self.status);
        let camera = on && self.give_hands_a_camera();
        let camera_said = std::mem::replace(&mut self.status, before);
        let setting = self.hands_setting();
        self.hands.ensure_worker(&setting);
        if on {
            self.graph.zoom_by(NODE_SCALE);
            let no_model = weavecraft_ai::runtime().status(&HAND_TRACKING).error(&HAND_TRACKING).is_some();
            if no_model && self.ui.dialog == crate::state::Dialog::None {
                // the request for the model comes to the user; nothing is fetched before a yes
                self.ui.dialog = crate::state::Dialog::Models;
            }
            self.status = match &self.hands.problem {
                Some(p) => tlf!("Hands on. {problem}", problem = p.clone()),
                None if !camera && camera_said.is_empty() => tl!("Hands on, with no camera yet: connect one, or pick one in the Devices pane").to_string(),
                None if !camera => tlf!("Hands on. {problem}", problem = camera_said),
                None => tl!("Hands on: hold an open palm to the camera to wake them").to_string(),
            };
        } else {
            let mut out = Vec::new();
            let at = self.hands.seen.screen.center();
            self.hands.reader.drop_all(at, &mut out);
            self.hands.reader.awake = false;
            self.hands.events.clear();
            if self.hands.pressed {
                self.graph.cancel_drag();
                self.hands.pointer_event(at, Some(false));
            }
            self.end_turn(false);
            self.hands.tracker.clear();
            self.hands.shown.clear();
            self.hands.scene = Scene::default();
            self.hands.seen = Scene::default();
            self.hands.awake_since = None;
            self.hands.glide = Vec2::ZERO;
            self.feed_hand_nodes(&[]);
            self.graph.zoom_by(1.0 / NODE_SCALE);
            self.status = tl!("Hands off").to_string();
        }
    }

    /// Gives Hands a camera to read when the document has not picked one: the hands source
    /// becomes the first live video source that has a camera (source 1 when none has), a source
    /// with no camera takes the first camera this machine lists, and that camera is started. The
    /// document keeps the choices (one undo step). True when a camera is running or waited for.
    fn give_hands_a_camera(&mut self) -> bool {
        let mut d = self.device_settings();
        if d.hands.source == 0 {
            d.hands.source = d.cameras.iter().map(|c| c.source).filter(|s| *s >= 1).min().unwrap_or(1);
            self.set_devices(d);
            d = self.device_settings();
        }
        let source = d.hands.source;
        let Some(k) = usize::from(source).checked_sub(1) else { return false };
        if d.camera(source).is_none() && self.video.cameras.is_empty() {
            // the cameras are not listed yet: the first one that is becomes the hands camera
            // (tests list their own cameras and never wait for this machine's)
            self.hands.want_camera = !cfg!(test);
            if self.hands.want_camera {
                self.watch_devices();
            }
            return false;
        }
        match self.video.sources.get(k) {
            Some(src) if src.feed.is_some() || src.waiting => true,
            Some(_) => self.open_camera(k),
            None => false,
        }
    }

    /// Switches Show lock: on, only gestures that play the patch are live and editing by hand
    /// needs the clutch.
    pub fn set_show_lock(&mut self, on: bool) {
        self.hands.reader.show_lock = on;
        self.status = if on { tl!("Show lock on: editing by hand needs the clutch").to_string() } else { tl!("Show lock off: hands edit freely").to_string() };
        let text = if on { tl!("Show lock") } else { tl!("Edit") };
        self.hands.say(text.to_string());
    }

    /// Hands the tracked hands to the hand nodes, in the window's runner and on the audio clock.
    fn feed_hand_nodes(&mut self, hands: &[Tracked]) {
        let setting = self.hands_setting();
        let live = weavecraft_nodes::hands::live_value(hands, self.hands.picture, setting.mirror);
        let any = live.iter().any(|v| !matches!(v, weavecraft_nodes::Value::None));
        // nothing to say while no hand is seen and none was
        if any || self.hands.fed_live {
            self.runner.set_live_hands(&live);
            if let Some(clock) = self.audio.live.as_ref().map(|l| &l.clock) {
                clock.set_hands(&live);
            }
        }
        self.hands.fed_live = any;
    }

    /// Ends a turn in flight: sets the value as one undo step, or puts back the value it had.
    fn end_turn(&mut self, commit: bool) {
        let Some(turn) = self.hands.turning.take() else { return };
        if commit && (turn.value - turn.start).abs() > f64::EPSILON {
            if self.apply(Command::SetParam { id: turn.node, key: turn.key.clone(), value: Some(turn.value) }).is_some() {
                self.hands.say(tlf!("Set {name}", name = turn.label));
            }
        } else {
            self.param_live(turn.node, &turn.key, turn.start);
        }
    }

    /// Adds the Hand Zone node of a zone drawn in the air, shape and all, as one undo step.
    fn add_zone(&mut self, zone: ZoneShape) {
        let at = self.graph.next_pos(self.session.document().graph.node_count());
        let Some(mut spec) = weavecraft_nodes::spec(weavecraft_nodes::hands::HAND_ZONE, at) else { return };
        let unit = |v: f32| f64::from(v.clamp(0.0, 1.0));
        let params: Vec<(&str, f64)> = match zone {
            ZoneShape::Region { centre, radius } => {
                vec![("kind", 0.0), ("x", unit(centre[0])), ("y", unit(centre[1])), ("rx", unit(radius[0]).max(0.01)), ("ry", unit(radius[1]).max(0.01))]
            }
            ZoneShape::String { a, b } => vec![("kind", 1.0), ("x", unit(a[0])), ("y", unit(a[1])), ("x2", unit(b[0])), ("y2", unit(b[1]))],
        };
        for (key, value) in params {
            spec.params.insert(key.into(), value);
        }
        if let Some(weavecraft_engine::Applied::Node(id)) = self.apply(Command::AddNode { node: spec }) {
            self.selected = Some(id);
            self.hands.say(tl!("Hand Zone added").to_string());
        }
    }

    /// A copy of `node` at the editor point `at` (beside it when there is none), with its
    /// parameters and texts, selected: what Copy off leaves where the second hand lets go. The
    /// wires are not copied.
    fn copy_node_to(&mut self, node: NodeId, at: Option<[f32; 2]>) {
        let Some(node) = self.session.document().graph.node(node).cloned() else { return };
        let spec = weavecraft_graph::NodeSpec {
            kind: node.kind.clone(),
            name: node.name.clone(),
            clock: node.clock,
            inputs: node.inputs.clone(),
            outputs: node.outputs.clone(),
            params: node.params.clone(),
            pos: at.filter(|p| p[0].is_finite() && p[1].is_finite()).map_or([node.pos[0] + 24.0, node.pos[1] + 24.0], |p| self.graph.snapped(p)),
        };
        let Some(weavecraft_engine::Applied::Node(id)) = self.apply(Command::AddNode { node: spec }) else { return };
        for (key, value) in &node.texts {
            self.apply(Command::SetText { id, key: key.clone(), value: Some(value.clone()) });
        }
        self.selected = Some(id);
        self.status = tlf!("Duplicated {name}", name = node.name);
    }

    /// Does what the reader asked. `pointer` is off while the real mouse has the pointer.
    fn hand_intent(&mut self, ctx: &Context, intent: Intent, pointer: bool) {
        match intent {
            Intent::Wake => {
                self.hands.awake_since = Some(self.hands.now);
                self.status = tl!("Hands awake").to_string();
                self.hands.say(tl!("Hands awake").to_string());
            }
            Intent::Sleep => {
                self.hands.awake_since = None;
                if self.hands.pressed {
                    let at = self.hands.seen.screen.center();
                    self.hands.pointer_event(at, Some(false));
                }
                self.status = tl!("Hands asleep").to_string();
            }
            Intent::ToggleShowLock => self.set_show_lock(self.hands.reader.show_lock),
            Intent::Move(p) => {
                if pointer {
                    self.hands.pointer_event(p, None);
                }
            }
            Intent::Down(p) => {
                if pointer {
                    self.hands.pointer_event(p, Some(true));
                }
            }
            Intent::Up(p) => {
                if self.hands.pressed {
                    self.hands.pointer_event(p, Some(false));
                }
            }
            Intent::Click(p) => {
                if pointer && self.hands.seen.chips.iter().all(|(_, r)| !r.contains(p)) {
                    self.hands.pointer_event(p, Some(true));
                    self.hands.pointer_event(p, Some(false));
                }
            }
            Intent::CancelDrag(p) => {
                // as Escape: the node goes back, the half-made wire is dropped, nothing commits
                self.graph.cancel_drag();
                self.hands.key_event(Key::Escape);
                if self.hands.pressed {
                    self.hands.pointer_event(p, Some(false));
                }
                self.status = tl!("Cancelled").to_string();
            }
            Intent::Denied(id) => {
                self.status = tlf!("{gesture} needs the clutch in Show lock", gesture = tl!(gestures::gesture(id).name));
                self.hands.say(tl!("Hold the clutch to edit").to_string());
            }
            Intent::Pan(by) => self.graph.pan += by,
            Intent::Zoom { factor, about } => {
                if let Some(canvas) = self.hands.seen.graph {
                    let old = self.graph.zoom.max(0.01);
                    let new = (old * factor).clamp(*crate::graph_view::ZOOM.start(), *crate::graph_view::ZOOM.end());
                    let rel = about - canvas.min;
                    self.graph.pan = rel - (rel - self.graph.pan) * (new / old);
                    self.graph.zoom = new;
                }
            }
            Intent::Glide(speed) => self.hands.glide = speed,
            Intent::Act(a) => {
                self.act(ctx, a);
                self.hands.say(self.status.clone());
            }
            Intent::Bookmark(step) => {
                let marks = &self.session.document().extras.bookmarks;
                if marks.is_empty() {
                    self.status = tl!("No bookmarks yet").to_string();
                } else {
                    let n = marks.len() as i64;
                    let k = (self.hands.bookmark as i64 + i64::from(step)).rem_euclid(n) as usize;
                    if let Some(b) = marks.get(k) {
                        let (name, at) = (b.name.clone(), b.pan);
                        self.hands.bookmark = k;
                        self.graph.goto = Some(at);
                        self.status = tlf!("Bookmark {name}", name = name.clone());
                        self.hands.say(name);
                    }
                }
            }
            Intent::Escape => self.hands.key_event(Key::Escape),
            Intent::OpenPicker(at) => {
                // the ring of node families; the family picked opens the node search, and the
                // node picked there lands between the hands
                let place = self.hands.seen.graph.map(|canvas| self.graph.editor_point(canvas.min, at));
                crate::radial::open_at(self, ctx, at, crate::radial::Ring::Families, place);
            }
            Intent::Snip(at) => match self.hands.seen.wire_near(at, 24.0) {
                Some(edge) => {
                    self.apply(Command::Disconnect { edge });
                    self.hands.say(self.status.clone());
                }
                None => self.status = tl!("No wire between the fingers").to_string(),
            },
            Intent::Delete(node) => {
                let name = self.session.document().graph.node(node).map(|n| n.name.clone()).unwrap_or_default();
                self.selected = Some(node);
                self.act(ctx, Action::Delete);
                self.hands.say(tlf!("Deleted {name} · Undo brings it back", name = name));
            }
            Intent::Duplicate { node, at } => {
                let to = self.hands.seen.graph.map(|canvas| self.graph.editor_point(canvas.min, at));
                self.copy_node_to(node, to);
                self.hands.say(self.status.clone());
            }
            Intent::TurnStart { node, key } => {
                let found = self.session.document().graph.node(node).and_then(|n| {
                    let p = weavecraft_nodes::def(&n.kind)?.params.iter().find(|p| p.key == key)?;
                    let start = n.params.get(&key).copied().unwrap_or(p.default);
                    Some(Turning { node, key: key.clone(), label: tl!(p.label.as_str()).to_string(), start, value: start, min: p.min, max: p.max, log: p.log })
                });
                self.hands.turning = found;
            }
            Intent::Turn { delta } => {
                let moved = self.hands.turning.as_mut().map(|turn| {
                    let u = crate::perform::to_unit(turn.start, turn.min, turn.max, turn.log) + f64::from(delta);
                    turn.value = crate::perform::from_unit(u, turn.min, turn.max, turn.log);
                    (turn.node, turn.key.clone(), turn.value)
                });
                if let Some((node, key, value)) = moved {
                    self.param_live(node, &key, value);
                }
            }
            Intent::TurnEnd { commit } => self.end_turn(commit),
            Intent::Zone(zone) => self.add_zone(zone),
        }
    }
}

fn view(p: [f32; 2], size: [f32; 2], mirror: bool) -> [f32; 2] {
    let x = p[0] / size[0].max(1.0);
    [if mirror { 1.0 - x } else { x }, p[1] / size[1].max(1.0)]
}

/// The palm in the work box: 0..1 across and down inside it.
fn in_work_box(v: [f32; 2], b: [f32; 4]) -> [f32; 2] {
    [(v[0] - b[0]) / (b[2] - b[0]).max(0.05), (v[1] - b[1]) / (b[3] - b[1]).max(0.05)]
}

/// A hand's cursor: its palm's place in the work box, laid over the whole window. A hand past an
/// edge of the box keeps its cursor on that edge of the window.
fn cursor_at(screen: Rect, at: [f32; 2]) -> Pos2 {
    let within = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 };
    pos2(screen.left() + within(at[0]) * screen.width(), screen.top() + within(at[1]) * screen.height())
}

/// The clutch pedal: a MIDI controller held down. Also learns the pedal when asked.
fn pedal(app: &mut WeaveApp, setting: &HandsSetting) {
    let moved: Vec<(u8, u8, u8)> = app.audio.midi.controllers().collect();
    if app.hands.pedal_learn
        && let Some((channel, number, _)) = moved.last().copied()
    {
        app.hands.pedal_learn = false;
        let mut d = app.device_settings();
        d.hands.pedal = Some([channel + 1, number]);
        app.set_devices(d);
        app.status = tlf!("Clutch pedal: controller {number} on channel {channel}", number = number, channel = channel + 1);
        return;
    }
    match setting.pedal {
        Some([channel, number]) => {
            for (c, n, value) in moved {
                if c + 1 == channel && n == number {
                    app.hands.pedal_down = value >= 64;
                }
            }
        }
        None => app.hands.pedal_down = false,
    }
}

/// Hands mode's turn, once a frame before anything is drawn. `screen` is the window's content.
pub fn frame(app: &mut WeaveApp, ctx: &Context, screen: Rect) {
    if !app.hands.on {
        return;
    }
    let t = ctx.input(|i| i.time);
    let dt = (t - app.hands.now).clamp(0.0, 0.1) as f32;
    app.hands.now = t;
    if app.hands.want_camera && !app.video.cameras.is_empty() {
        app.hands.want_camera = false;
        app.give_hands_a_camera();
    }
    let setting = app.hands_setting();
    app.hands.ensure_worker(&setting);
    pedal(app, &setting);
    // the camera is read while the app is otherwise still, so a hand can always wake it
    let fed = usize::from(setting.source).checked_sub(1).and_then(|k| app.video.sources.get(k)).is_some_and(|s| s.feed.is_some());
    if fed && app.hands.worker.is_some() {
        ctx.request_repaint_after(Duration::from_millis(33));
    }

    // what the panels drew last frame is what the hands reach this frame
    let mut seen = std::mem::take(&mut app.hands.scene);
    seen.screen = screen;
    seen.dragging = app.graph.dragging();
    app.hands.seen = seen;

    // the detector's newest answer
    let mut newest = None;
    if let Some(w) = &app.hands.worker {
        while let Ok(d) = w.found.try_recv() {
            newest = Some(d);
        }
    }
    if let Some(d) = newest {
        app.hands.took_ms = d.took_ms;
        match d.hands {
            Ok(hands) => {
                app.hands.problem = None;
                app.hands.feed(hands, d.size);
            }
            Err(e) => app.hands.problem = Some(tlf!("AI Hand Tracking failed: {error}", error = e)),
        }
    }
    if let Some((hands, size)) = app.hands.fed.take() {
        if size[0].is_finite() && size[1].is_finite() && size[0] >= 1.0 && size[1] >= 1.0 {
            app.hands.picture = size;
        }
        if let Some(before) = app.hands.fed_at.replace(t)
            && t > before
        {
            let now = (1.0 / (t - before)) as f32;
            app.hands.rate += 0.2 * (now - app.hands.rate);
        }
        let height = app.hands.picture[1];
        app.hands.tracker.update(&hands, height, t);
    } else if app.hands.fed_at.is_some_and(|f| t - f > 1.0) {
        // the detector went quiet: the hands it saw are stale
        let height = app.hands.picture[1];
        app.hands.tracker.update(&[], height, t);
        app.hands.rate = 0.0;
    }
    let tracked: Vec<Tracked> = app.hands.tracker.hands().to_vec();
    app.feed_hand_nodes(&tracked);

    // each tracked hand on the screen: where it is in the work box, and its cursor
    let size = app.hands.picture;
    let editing_side = if setting.left_handed { Side::Left } else { Side::Right };
    let (bw, bh) = ((setting.work_box[2] - setting.work_box[0]).max(0.05), (setting.work_box[3] - setting.work_box[1]).max(0.05));
    let flip = if setting.mirror { -1.0 } else { 1.0 };
    let mut inputs: Vec<HandIn> = Vec::new();
    let mut shown: Vec<Shown> = Vec::new();
    let mut editing_taken = false;
    for h in &tracked {
        let palm = view(h.features.palm, size, setting.mirror);
        let at = in_work_box(palm, setting.work_box);
        let in_box = (-0.08..=1.08).contains(&at[0]) && (-0.08..=1.08).contains(&at[1]);
        let speed = vec2(flip * h.velocity[0] / size[0].max(1.0) / bw, h.velocity[1] / size[1].max(1.0) / bh);
        // the cursor is where the hand is, whatever its pose: the work box is the whole window
        let cursor = cursor_at(screen, at);
        let editing = h.hand.side == editing_side && !editing_taken;
        editing_taken |= editing;
        let tip = view(h.hand.at(joint::INDEX_TIP), size, setting.mirror);
        let anchor = if h.pinching { view(h.features.pinch_point, size, setting.mirror) } else { tip };
        let mut points = [[0.0f32; 2]; weavecraft_vision::hands::LANDMARKS];
        for (out, p) in points.iter_mut().zip(&h.hand.points) {
            *out = view([p[0], p[1]], size, setting.mirror);
        }
        shown.push(Shown { id: h.id, points, cursor, anchor, in_box, score: h.hand.score, unseen: h.unseen });
        inputs.push(HandIn {
            id: h.id,
            shape: h.shape,
            pinching: h.pinching,
            unseen: h.unseen,
            in_box,
            editing,
            cursor,
            at,
            tip: [tip[0], 1.0 - tip[1]],
            speed,
            roll: flip * h.features.roll,
            facing: h.features.facing,
        });
    }
    app.hands.shown = shown;

    // Space is the clutch while the hands are awake in Show lock (it does not also play or stop)
    let mut clutch = app.hands.pedal_down;
    if app.hands.reader.awake && app.hands.reader.show_lock && !ctx.egui_wants_keyboard_input() {
        clutch |= ctx.input(|i| i.key_down(Key::Space));
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
    }
    let scene = std::mem::take(&mut app.hands.seen);
    let intents = app.hands.reader.step(t, &inputs, &scene, clutch, setting.profile, setting.reduce_motion);
    app.hands.seen = scene;
    let pointer = !app.hands.mouse_has_it();
    for intent in intents {
        app.hand_intent(ctx, intent, pointer);
    }

    // the view glides on after a grip is let go, and comes to rest
    if app.hands.glide.length() > 8.0 && !app.hands.reader.gripping {
        app.graph.pan += app.hands.glide * dt;
        app.hands.glide *= (-5.0 * dt).exp();
    } else if !app.hands.reader.gripping {
        app.hands.glide = Vec2::ZERO;
    }
    if app.hands.toast.as_ref().is_some_and(|(_, at)| t - at > TOAST) {
        app.hands.toast = None;
    }
    if !app.hands.rest_told && app.hands.awake_since.is_some_and(|s| t - s > REST_AFTER) {
        app.hands.rest_told = true;
        app.status = tl!("Twenty minutes of hands: lower them for a moment whenever the show allows").to_string();
    }
    if app.hands.reader.awake || !tracked.is_empty() {
        ctx.request_repaint();
    }
}

/// The Hands part of the Devices pane.
pub fn devices_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Hands")).strong().color(pal.text));
    let mut on = app.hands.on;
    if ui.checkbox(&mut on, tl!("Hands mode")).on_hover_text(Action::ToggleHands.tip(app, ui.ctx())).changed() {
        app.set_hands(on);
    }
    let mut d = app.device_settings();
    let h = &mut d.hands;
    let source_text = |k: u8| if k == 0 { tl!("None").to_string() } else { tlf!("Source {number}", number = k) };
    egui::ComboBox::from_label(tl!("Hands camera")).selected_text(source_text(h.source)).show_ui(ui, |ui| {
        for k in 0..=weavecraft_graph::extras::MAX_CAMERA_SOURCES as u8 {
            ui.selectable_value(&mut h.source, k, source_text(k));
        }
    });
    ui.checkbox(&mut h.mirror, tl!("Mirror")).on_hover_text(tl!("Left and right as in a mirror, so moving right moves right"));
    let hand_text = |left: bool| if left { tl!("Left") } else { tl!("Right") };
    egui::ComboBox::from_label(tl!("Editing hand")).selected_text(hand_text(h.left_handed)).show_ui(ui, |ui| {
        ui.selectable_value(&mut h.left_handed, false, hand_text(false));
        ui.selectable_value(&mut h.left_handed, true, hand_text(true));
    });
    let profile_text = |p: HandsProfile| match p {
        HandsProfile::TwoHands => tl!("Two hands"),
        HandsProfile::OneHand => tl!("One hand"),
        HandsProfile::Dwell => tl!("Dwell (no pinch)"),
    };
    egui::ComboBox::from_label(tl!("Hands profile")).selected_text(profile_text(h.profile)).show_ui(ui, |ui| {
        for p in [HandsProfile::TwoHands, HandsProfile::OneHand, HandsProfile::Dwell] {
            ui.selectable_value(&mut h.profile, p, profile_text(p));
        }
    });
    ui.label(
        egui::RichText::new(tl!("One hand: the clutch is Space or a pedal, and a held pinch opens the node search. Dwell: holding the cursor still clicks."))
            .small()
            .color(pal.weak),
    );
    ui.checkbox(&mut h.skeleton, tl!("Show skeleton")).on_hover_text(tl!("The camera inset: the hands as the tracker sees them, and the work box"));
    ui.checkbox(&mut h.reduce_motion, tl!("Reduce motion")).on_hover_text(tl!("No trails, and no glide after a pan"));
    let mut calibrate = false;
    let mut reset = false;
    let mut learn = false;
    let mut forget = false;
    ui.horizontal_wrapped(|ui| {
        calibrate = ui
            .button(tl!("Calibrate work box"))
            .on_hover_text(tl!("Hold both hands at two opposite corners of the space you want to work in (low, between waist and chest), then press this"))
            .clicked();
        reset = ui.button(tl!("Reset work box")).clicked();
        learn = ui
            .button(tl!("Learn clutch pedal"))
            .on_hover_text(tl!("Then press the pedal: a MIDI controller that is the clutch while it is held down"))
            .clicked();
        if h.pedal.is_some() {
            forget = ui.button(tl!("Forget pedal")).clicked();
        }
    });
    if reset {
        let fresh = HandsSetting::default();
        (h.work_box, h.near, h.far) = (fresh.work_box, fresh.near, fresh.far);
    }
    if forget {
        h.pedal = None;
    }
    if calibrate {
        let size = app.hands.picture;
        let seen: Vec<&Tracked> = app.hands.tracker.hands().iter().filter(|t| t.unseen <= 0.0).collect();
        if let [a, b] = seen.as_slice() {
            let (p, q) = (view(a.features.palm, size, h.mirror), view(b.features.palm, size, h.mirror));
            let (lo, hi) = ([p[0].min(q[0]), p[1].min(q[1])], [p[0].max(q[0]), p[1].max(q[1])]);
            let pad = 0.04;
            h.work_box = [(lo[0] - pad).max(0.0), (lo[1] - pad).max(0.0), (hi[0] + pad).min(1.0), (hi[1] + pad).min(1.0)];
            let palm = (a.features.size + b.features.size) * 0.5 / size[1].max(1.0);
            (h.near, h.far) = (palm * 1.6, palm * 0.6);
            app.status = tl!("Work box calibrated").to_string();
        } else {
            app.status = tl!("Show both hands to the camera first, at two opposite corners of the work box").to_string();
        }
    }
    if learn {
        if app.audio.midi.input.is_some() {
            app.hands.pedal_learn = true;
            app.status = tl!("Press the pedal on the MIDI input to make it the clutch").to_string();
        } else {
            app.status = tl!("Start a MIDI input in the Devices pane first").to_string();
        }
    }
    let pedal = h.pedal;
    app.set_devices(d);
    if let Some([channel, number]) = pedal {
        ui.label(egui::RichText::new(tlf!("Clutch pedal: controller {number} on channel {channel}", number = number, channel = channel)).color(pal.weak));
    }
    if !app.hands.on {
        return;
    }
    if let Some(p) = &app.hands.problem {
        ui.label(egui::RichText::new(p).color(pal.warn));
        // the model is what is missing: the way to its download is one press away
        if weavecraft_ai::runtime().status(&HAND_TRACKING).error(&HAND_TRACKING).is_some() {
            crate::toolbar::action_button(app, ui, "hands-check-models", Action::CheckModels);
        }
    } else {
        let seen = app.hands.tracker.hands().iter().filter(|t| t.unseen <= 0.0).count();
        let line = tlf!(
            "{rate} detections a second · {ms} ms · {count} hands seen",
            rate = format!("{:.0}", app.hands.rate),
            ms = format!("{:.0}", app.hands.took_ms),
            count = seen
        );
        ui.label(egui::RichText::new(line).color(pal.weak));
    }
}

/// Where a point of the camera view as shown (0..1 across, 0..1 up) is on the screen: the view
/// is laid over the whole window, the way a mirror would be.
pub fn stage(screen: Rect, v: [f32; 2]) -> Pos2 {
    pos2(screen.left() + v[0] * screen.width(), screen.bottom() - v[1] * screen.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneHand;

    impl HandDetector for OneHand {
        fn detect(&mut self, image: &Rgba) -> Result<Vec<Hand>, String> {
            if image.width < 4 {
                return Err("too small".into());
            }
            Ok(vec![weavecraft_vision::hands::synth(weavecraft_vision::hands::Synth {
                wrist: [image.width as f32 * 0.5, image.height as f32 * 0.5],
                ..Default::default()
            })])
        }
    }

    #[test]
    fn the_worker_answers_each_frame_with_its_hands_and_reports_a_failure() {
        let w = Worker::spawn(Box::new(OneHand)).unwrap();
        w.frames.send(Arc::new(Image::new(64, 48))).unwrap();
        let d = w.found.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(d.size, [64.0, 48.0]);
        assert_eq!(d.hands.unwrap().len(), 1);
        w.frames.send(Arc::new(Image::new(2, 2))).unwrap();
        let d = w.found.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(d.hands.is_err());
    }

    #[test]
    fn the_view_is_mirrored_and_the_work_box_maps_to_the_unit_square() {
        assert_eq!(view([320.0, 180.0], [1280.0, 720.0], false), [0.25, 0.25]);
        assert_eq!(view([320.0, 180.0], [1280.0, 720.0], true), [0.75, 0.25]);
        let at = in_work_box([0.5, 0.65], [0.1, 0.4, 0.9, 0.9]);
        assert!((at[0] - 0.5).abs() < 1e-6 && (at[1] - 0.5).abs() < 1e-6);
        let s = Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 1000.0));
        assert_eq!(stage(s, [0.25, 1.0]), pos2(400.0, 0.0));
        // the box's corners are the window's, and a hand past an edge stays on it
        assert_eq!((cursor_at(s, [0.0, 0.0]), cursor_at(s, [1.0, 1.0])), (s.min, s.max));
        assert_eq!(cursor_at(s, [1.3, -0.2]), pos2(1600.0, 0.0));
        assert!(s.contains(cursor_at(s, [f32::NAN, f32::INFINITY])));
    }
}
