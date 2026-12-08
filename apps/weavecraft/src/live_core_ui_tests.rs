//! UI tests for the live core pass (parity pass 4): the Clip Grid, the Run Queue, Sync between
//! two windows, agent tools and the WebSocket on the app's remote, the Merge panel, the path
//! editor and the exports. The accessibility check is on.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use weavecraft_engine::Command;
use weavecraft_graph::{Edge, NodeId, Socket};

use crate::Cli;
use crate::app::WeaveApp;
use crate::dock::Pane;

fn harness(app: WeaveApp) -> Harness<'static, WeaveApp> {
    let mut h = crate::framework::kittest()
        .with_size(vec2(1600.0, 1000.0))
        .with_accessibility_check(true)
        .with_max_steps(8)
        .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
    h.run();
    h
}

fn app_with(panel: Pane) -> WeaveApp {
    WeaveApp::with_context(&egui::Context::default(), Cli { panel: Some(panel), ..Cli::default() })
}

fn add(app: &mut WeaveApp, kind: &str) -> NodeId {
    app.add_node(kind);
    app.selected.unwrap_or(NodeId(0))
}

fn temp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("weavecraft-core-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Runs the window until `done` or five seconds.
fn pump(h: &mut Harness<'static, WeaveApp>, mut done: impl FnMut(&Harness<'static, WeaveApp>) -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        h.run();
        if done(h) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn the_clip_grid_launches_a_clip_on_its_layer_and_stops_it() {
    let mut app = app_with(Pane::ClipGrid);
    let deck = add(&mut app, "texture.clip_deck");
    let solid = add(&mut app, "texture.solid");
    app.apply(Command::Rename { title: "Grid".into() });
    app.apply(Command::Connect { edge: Edge { from: Socket { node: solid, port: 0 }, to: Socket { node: deck, port: 1 } } });
    let mut h = harness(app);
    let cell = h.get_all_by_label_contains("Launch clip 2 on").find(|n| n.accesskit_node().role() == Role::Button).expect("the wired clip's cell");
    cell.click();
    h.run();
    let clip = |h: &Harness<'static, WeaveApp>| h.state().session.document().graph.node(deck).and_then(|n| n.params.get("clip").copied());
    assert_eq!(clip(&h), Some(2.0), "clip 2 launched");
    h.get_by_label_contains("Stop layer").click();
    h.run();
    assert_eq!(clip(&h), Some(0.0), "the layer stopped");
    assert!(h.query_all_by_label_contains("Follow MIDI clock").next().is_some(), "the tempo controls sit above the grid");
}

#[test]
fn the_run_queue_renders_the_open_document_in_the_background() {
    let dir = temp("queue");
    let mut app = app_with(Pane::RunQueue);
    app.new_from_template("synth");
    app.ui.run_queue.dir = dir.display().to_string();
    app.ui.run_queue.seconds = 0.3;
    app.ui.run_queue.takes = 2;
    let mut h = harness(app);
    h.get_by_label("Add open document").click();
    h.run();
    assert_eq!(h.state().ui.run_queue.entries.len(), 1);
    h.get_by_label("Run").click();
    assert!(pump(&mut h, |h| h.state().ui.run_queue.job.is_none() && !h.state().ui.run_queue.done.is_empty()), "{}", h.state().status);
    let wavs = std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().is_ok_and(|e| e.path().extension().is_some_and(|x| x == "wav"))).count();
    assert_eq!(wavs, 2, "two takes rendered");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_follower_window_gets_the_leaders_document_and_edits() {
    let mut leader = app_with(Pane::Sync);
    leader.ui.sync.port = 0;
    crate::machine_sync::lead(&mut leader);
    let addr = leader.ui.sync.leader.as_ref().map(|l| l.addr).expect("leading");
    leader.apply(Command::Rename { title: "Shared".into() });
    let mut follower = app_with(Pane::Sync);
    follower.ui.sync.address = addr.to_string();
    crate::machine_sync::follow(&mut follower);
    assert!(follower.ui.sync.follower.is_some(), "{}", follower.status);
    let until = Instant::now() + Duration::from_secs(5);
    let mut added = false;
    while Instant::now() < until {
        crate::machine_sync::tick(&mut leader);
        crate::machine_sync::tick(&mut follower);
        if follower.session.document().title == "Shared" && !added {
            leader.add_node("audio.osc");
            added = true;
        }
        if added && follower.session.document().graph.nodes().any(|n| n.kind == "audio.osc") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(follower.session.document().title, "Shared", "the document on joining");
    assert!(follower.session.document().graph.nodes().any(|n| n.kind == "audio.osc"), "an edit made after joining");
    assert!(follower.ui.sync.rtt >= 0.0);
}

/// Sends a raw HTTP request on a thread and runs the window until the answer is back.
fn ask(h: &mut Harness<'static, WeaveApp>, addr: std::net::SocketAddr, raw: String) -> String {
    let t = std::thread::spawn(move || {
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        c.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        out
    });
    let until = Instant::now() + Duration::from_secs(10);
    while !t.is_finished() && Instant::now() < until {
        h.run();
        std::thread::sleep(Duration::from_millis(5));
    }
    t.join().unwrap()
}

#[test]
fn an_agent_edits_the_open_window_over_mcp_and_a_websocket() {
    let dir = temp("agent");
    let mut app = app_with(Pane::Remote);
    (app.ui.remote.port, app.ui.remote.osc_port) = (0, 0);
    app.ui.remote.agent = true;
    app.ui.remote.read_root = dir.display().to_string();
    app.ui.remote.write_root = dir.display().to_string();
    let mut h = harness(app);
    h.get_by_label("Serve remote control").click();
    h.run();
    let addr = h.state().ui.remote.host.as_ref().map(|s| s.http).expect("serving");
    let body = r#"{"kind": "audio.osc"}"#;
    let answer = ask(&mut h, addr, format!("POST /tool/add_node HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(h.state().session.document().graph.nodes().any(|n| n.kind == "audio.osc"), "the tool changed the window's document");
    h.state_mut().undo();
    assert!(!h.state().session.document().graph.nodes().any(|n| n.kind == "audio.osc"), "and undoes like a panel's edit");
    // JSON-RPC
    let rpc = r#"{"jsonrpc": "2.0", "id": 3, "method": "tools/list"}"#;
    let answer = ask(&mut h, addr, format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n{rpc}", rpc.len()));
    assert!(answer.contains("add_node"), "{answer}");
    // a WebSocket: a command in, its answer and a status event out
    let t = std::thread::spawn(move || {
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        c.write_all(b"GET /ws HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            c.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        assert!(String::from_utf8_lossy(&head).contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "the standard's own example key");
        let msg = br#"{"id": 1, "command": {"cmd": "rename", "title": "From WS"}}"#;
        let mask = [9u8, 8, 7, 6];
        let mut f = vec![0x81, 0x80 | msg.len() as u8];
        f.extend(mask);
        f.extend(msg.iter().enumerate().map(|(k, x)| x ^ mask[k % 4]));
        c.write_all(&f).unwrap();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut h2 = [0u8; 2];
            c.read_exact(&mut h2).unwrap();
            let n = match h2[1] & 0x7F {
                126 => {
                    let mut l = [0u8; 2];
                    c.read_exact(&mut l).unwrap();
                    usize::from(u16::from_be_bytes(l))
                }
                n => usize::from(n),
            };
            let mut p = vec![0u8; n];
            c.read_exact(&mut p).unwrap();
            texts.push(String::from_utf8(p).unwrap());
        }
        texts
    });
    let until = Instant::now() + Duration::from_secs(10);
    while !t.is_finished() && Instant::now() < until {
        h.run();
        std::thread::sleep(Duration::from_millis(5));
    }
    let texts = t.join().unwrap();
    assert!(texts.iter().any(|m| m.contains("\"id\":1") && m.contains("202")), "{texts:?}");
    assert!(texts.iter().any(|m| m.contains("\"event\":\"status\"")), "{texts:?}");
    assert!(pump(&mut h, |h| h.state().session.document().title == "From WS"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_merge_panel_joins_two_versions_and_opens_the_result() {
    let dir = temp("merge");
    let base = weavecraft_graph::Document::new("Base");
    let mut ours = base.clone();
    ours.graph.add_node(weavecraft_nodes::spec("audio.osc", [0.0, 0.0]).unwrap()).unwrap();
    let mut theirs = base.clone();
    theirs.title = "Theirs".into();
    for (name, d) in [("base", &base), ("ours", &ours), ("theirs", &theirs)] {
        weavecraft_format::save(d, &dir.join(format!("{name}.weave"))).unwrap();
    }
    let mut app = app_with(Pane::Merge);
    app.ui.merge.base = dir.join("base.weave").display().to_string();
    app.ui.merge.ours = dir.join("ours.weave").display().to_string();
    app.ui.merge.theirs = dir.join("theirs.weave").display().to_string();
    let mut h = harness(app);
    h.get_by_label("Merge files").click();
    h.run();
    assert!(h.state().ui.merge.result.as_ref().is_some_and(|m| m.conflicts.is_empty()), "{}", h.state().status);
    h.get_by_label("Open result").click();
    h.run();
    let doc = h.state().session.document();
    assert_eq!(doc.title, "Theirs", "their change");
    assert_eq!(doc.graph.node_count(), 1, "and ours");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clicking_the_path_editor_adds_a_line_as_one_undo_step() {
    let mut app = app_with(Pane::Inspector);
    let id = add(&mut app, crate::path_editor::KIND);
    let mut h = harness(app);
    let before = h.state().session.document().graph.node(id).and_then(|n| n.texts.get("path").cloned());
    h.get_by_label_contains("Path editor").click();
    h.run();
    let after = h.state().session.document().graph.node(id).and_then(|n| n.texts.get("path").cloned()).unwrap_or_default();
    assert_ne!(Some(after.clone()), before, "the click changed the path");
    assert!(weavecraft_nodes::paths::parse_path(&after).is_ok(), "{after}");
    h.state_mut().undo();
    assert_eq!(h.state().session.document().graph.node(id).and_then(|n| n.texts.get("path").cloned()), before);
}

#[test]
fn the_export_panel_writes_an_embed_kit_a_device_bundle_and_a_web_page() {
    let dir = temp("export");
    let mut app = app_with(Pane::Export);
    app.new_from_template("synth");
    app.ui.export.seconds = 0.5;
    for (k, kind) in [crate::export_ui::Kind::Embed, crate::export_ui::Kind::Device, crate::export_ui::Kind::Web].into_iter().enumerate() {
        app.ui.export.dir = dir.join(k.to_string()).display().to_string();
        assert!(crate::export_ui::export(&app, kind).is_ok_and(|f| !f.is_empty()));
    }
    assert!(dir.join("0/params.json").is_file() && dir.join("1/run.sh").is_file() && dir.join("2/index.html").is_file());
    let mut h = harness(app);
    assert!(h.query_by_label("Embed Kit").is_some() && h.query_by_label("Web Page").is_some());
    h.run();
    let _ = std::fs::remove_dir_all(&dir);
}
