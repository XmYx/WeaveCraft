//! Runtime behaviour with the stand-in engine. Each test uses its own card id, because the
//! runtime is one per process and tests run in parallel.

use std::sync::Arc;
use std::time::Duration;

use weavecraft_core::Clock;
use weavecraft_graph::{Document, NodeSpec};

use crate::card::{DEPTH_SMALL, ModelCard};
use crate::fake::{Behaviour, Echo, FAKE};
use crate::media::{Input, Picture, Request};
use crate::runtime::{LaneState, ModelStatus, runtime};
use crate::{AiError, document};

const WAIT: Duration = Duration::from_secs(20);

fn picture(v: f32) -> Request {
    let p = Picture::new(4, 2, vec![[v, v, v, 1.0]; 8]).unwrap();
    Request::new().with(Input::Picture(Arc::new(p))).unwrap()
}

#[test]
fn a_job_lands_as_a_frame_stamped_with_its_input_time() {
    static CARD: ModelCard = ModelCard { id: "t-frame", ..FAKE };
    runtime().register(Echo::new(&CARD)).unwrap();
    let lane = runtime().lane(&CARD);
    assert_eq!(lane.state(), LaneState::Idle);
    lane.submit(picture(0.5), 1.25);
    let frame = lane.wait(WAIT).expect("a frame");
    assert_eq!(frame.at, 1.25);
    assert_eq!(frame.seq, 1);
    let field = frame.output.field().unwrap();
    assert_eq!((field.width, field.height), (4, 2));
    assert!((field.values[0] - 0.5).abs() < 1e-6);
    assert_eq!(lane.state(), LaneState::Ready);
}

#[test]
fn latest_wins_while_the_model_is_busy() {
    static CARD: ModelCard = ModelCard { id: "t-latest", ..FAKE };
    runtime().register(Echo::with(&CARD, Duration::from_millis(200), Behaviour::Echo)).unwrap();
    let lane = runtime().lane(&CARD);
    for k in 0..10 {
        lane.submit(picture(k as f32 / 10.0), f64::from(k));
    }
    let frame = lane.wait(WAIT).unwrap();
    // The first may have started; everything between it and the last was replaced.
    assert_eq!(frame.at, 9.0, "the newest request is the one shown");
    assert!(lane.replaced() >= 8, "replaced {}", lane.replaced());
    assert!(frame.seq <= 2, "at most the first and the last ran");
}

#[test]
fn a_failure_or_a_panic_is_a_lane_error_and_the_lane_recovers() {
    static FAILS: ModelCard = ModelCard { id: "t-fail", ..FAKE };
    static PANICS: ModelCard = ModelCard { id: "t-panic", ..FAKE };
    runtime().register(Echo::with(&FAILS, Duration::ZERO, Behaviour::Fail)).unwrap();
    runtime().register(Echo::with(&PANICS, Duration::ZERO, Behaviour::Panic)).unwrap();
    for card in [&FAILS, &PANICS] {
        let lane = runtime().lane(card);
        lane.submit(picture(0.1), 0.0);
        assert!(lane.wait(WAIT).is_none());
        assert!(matches!(lane.state(), LaneState::Failed(AiError::Run { .. })), "{:?}", lane.state());
    }
    // Swap in a working engine for the panicking card: the next job reloads and runs.
    runtime().register(Echo::new(&PANICS)).unwrap();
    runtime().unload_all();
    let lane = runtime().lane(&PANICS);
    lane.submit(picture(0.2), 3.0);
    assert_eq!(lane.wait(WAIT).map(|f| f.at), Some(3.0));
}

#[test]
fn cancel_stops_a_waiting_request() {
    static CARD: ModelCard = ModelCard { id: "t-cancel", ..FAKE };
    runtime().register(Echo::with(&CARD, Duration::from_millis(300), Behaviour::Echo)).unwrap();
    let lane = runtime().lane(&CARD);
    lane.submit(picture(0.3), 0.0);
    lane.cancel();
    let started = std::time::Instant::now();
    lane.wait(WAIT);
    assert!(started.elapsed() < Duration::from_secs(5), "cancel ends the wait");
    assert!(matches!(lane.state(), LaneState::Failed(AiError::Cancelled) | LaneState::Waiting | LaneState::Ready | LaneState::Idle), "{:?}", lane.state());
}

#[test]
fn a_model_without_an_engine_or_files_says_so_and_queues_nothing() {
    static NO_ENGINE: ModelCard = ModelCard { id: "t-no-engine", ..FAKE };
    assert_eq!(runtime().status(&NO_ENGINE), ModelStatus::NoEngine);
    let lane = runtime().lane(&NO_ENGINE);
    lane.submit(picture(0.4), 0.0);
    assert!(matches!(lane.state(), LaneState::Failed(AiError::NoEngine { .. })));
    assert!(lane.latest().is_none());
}

#[test]
fn a_restricted_model_cannot_be_registered() {
    static NC: ModelCard = ModelCard { id: "t-nc", licence: "CC-BY-NC-4.0", ..FAKE };
    assert!(runtime().register(Echo::new(&NC)).is_err());
    assert!(matches!(runtime().status(&NC), ModelStatus::Refused(_)));
}

#[test]
fn a_document_lists_its_missing_models_once() {
    let mut doc = Document::new("ai");
    let spec = |model: f64| NodeSpec {
        kind: "ai.depth".into(),
        name: "Depth".into(),
        clock: Clock::Ai,
        inputs: Vec::new(),
        outputs: Vec::new(),
        params: [("model".to_string(), model)].into_iter().collect(),
        pos: [0.0, 0.0],
    };
    doc.graph.add_node(spec(0.0)).unwrap();
    // An out-of-range choice still names a card (the first).
    doc.graph.add_node(spec(99.0)).unwrap();
    let needs = document::needs(&doc, runtime());
    assert_eq!(needs.len(), 2);
    assert!(needs.iter().all(|n| n.card.id == DEPTH_SMALL.id));
    let missing = document::missing(&doc, runtime());
    // In this test process no engine for the depth card is registered.
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].0.id, DEPTH_SMALL.id);
    assert_eq!(missing[0].1, ModelStatus::NoEngine);
    assert_eq!(document::download_bytes(&missing), 0, "nothing to download until an engine can run it");
    assert!(document::missing(&Document::new("empty"), runtime()).is_empty());
}

#[test]
fn an_optional_model_is_needed_only_while_its_switch_is_on() {
    let mut doc = Document::new("track");
    let spec = |params: Vec<(&str, f64)>| NodeSpec {
        kind: "track.auto".into(),
        name: "Auto Track".into(),
        clock: Clock::Render,
        inputs: Vec::new(),
        outputs: Vec::new(),
        params: params.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        pos: [0.0, 0.0],
    };
    // Off by default and when switched off: a tracker that never asks for a model needs no download.
    doc.graph.add_node(spec(vec![])).unwrap();
    doc.graph.add_node(spec(vec![("ai", 0.0)])).unwrap();
    assert!(document::needs(&doc, runtime()).is_empty());
    doc.graph.add_node(spec(vec![("ai", 1.0)])).unwrap();
    let needs = document::needs(&doc, runtime());
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].card.id, crate::card::MOTION.id);
}
