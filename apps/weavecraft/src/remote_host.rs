//! The Remote panel: the open document served for remote control from the app itself. A phone
//! or tablet browser plays it at `/remote` (its Perform controls, macros, channels and cues);
//! control apps read the OSCQuery tree at `/` and send OSC to the OSC port; scripts post engine
//! commands to `/command`. With **Announce** the service is discoverable on the local network
//! (DNS-SD, `_oscjson._tcp`).
//!
//! The server runs on its own thread and reads a copy of the document; every change it is asked
//! for comes back here and is applied as an engine command, one undo step, as if made in a panel.
//!
//! With **Agent tools** on, an MCP client drives this window: `/mcp` (JSON-RPC) and
//! `/tool/<name>` are answered here, on the window's own session and undo history, with file
//! tools held to the automation folders set in the panel (house rule 18). `weavecraft-cli mcp
//! --connect http://127.0.0.1:7700` bridges a stdio MCP client to it. `/ws` is a WebSocket for
//! the same messages, which also streams the window's status (edits, the transport, run-queue
//! progress).

use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use egui::Ui;
use serde_json::{Value, json};
use weavecraft_engine::{Command, Session};
use weavecraft_graph::Document;
use weavecraft_mcp::dnssd;
use weavecraft_mcp::remote::AgentCall;

use crate::app::WeaveApp;

/// Changes taken from the remote in one frame, at most.
const PER_FRAME: usize = 64;

/// A running remote.
pub struct Host {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    changes: Receiver<Command>,
    doc: Arc<Mutex<Document>>,
    pub http: SocketAddr,
    pub osc: SocketAddr,
    /// The address other devices use, when it takes requests from the network.
    pub lan: Option<std::net::Ipv4Addr>,
    announce: Option<dnssd::Responder>,
    /// Agent calls waiting for the window, and the MCP server that answers them on its session.
    agent: Option<(Receiver<AgentCall>, weavecraft_mcp::Server<weavecraft_mcp::WeaveTools>)>,
    /// What WebSocket clients hear without asking.
    status: Arc<Mutex<Value>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What the Remote panel keeps.
pub struct RemoteUi {
    pub host: Option<Host>,
    /// Take requests from other devices on the network, not only this machine.
    pub lan: bool,
    /// Make the remote discoverable on the local network.
    pub announce: bool,
    pub port: u16,
    pub osc_port: u16,
    /// The document changed since the server's copy was made.
    pub dirty: bool,
    frames: u32,
    /// Answer MCP and tool calls on this window's session.
    pub agent: bool,
    /// The folders agent file tools may read and write (both needed for agent tools).
    pub read_root: String,
    pub write_root: String,
    /// Counts document changes, for the WebSocket status.
    pub revision: u64,
}

impl Default for RemoteUi {
    fn default() -> Self {
        RemoteUi {
            host: None,
            lan: false,
            announce: false,
            port: 7700,
            osc_port: 7701,
            dirty: true,
            frames: 0,
            agent: false,
            read_root: String::new(),
            write_root: String::new(),
            revision: 0,
        }
    }
}

/// Starts serving the open document; `wake` repaints the window when a request waits for it.
pub fn start(app: &mut WeaveApp, wake: egui::Context) -> Result<(), String> {
    weavecraft_core::network::allowed("the remote control server")?;
    let r = &app.ui.remote;
    // house rule 18: agent tools only with the folders their file tools may use
    let agent = if r.agent {
        let (read, write) = (r.read_root.trim(), r.write_root.trim());
        if read.is_empty() || write.is_empty() {
            return Err(tl!("Agent tools need a folder to read from and one to write to").to_string());
        }
        let roots = weavecraft_mcp::Roots::new(std::path::Path::new(read), std::path::Path::new(write))?;
        let mut server = weavecraft_mcp::server(Session::new(""), roots);
        weavecraft_mcp::remote::start(&mut server);
        Some(server)
    } else {
        None
    };
    let ip = if r.lan { std::net::Ipv4Addr::UNSPECIFIED } else { std::net::Ipv4Addr::LOCALHOST };
    let http = TcpListener::bind((ip, r.port)).map_err(|e| tlf!("Cannot listen on port {port}: {error}", port = r.port, error = e))?;
    let osc = UdpSocket::bind((ip, r.osc_port)).map_err(|e| tlf!("Cannot listen for OSC on port {port}: {error}", port = r.osc_port, error = e))?;
    let (http_addr, osc_addr) = (http.local_addr().map_err(|e| e.to_string())?, osc.local_addr().map_err(|e| e.to_string())?);
    let lan = if r.lan { dnssd::local_address() } else { None };
    let announce = match (r.announce, lan) {
        (true, Some(address)) => {
            let a = dnssd::Announce {
                instance: format!("WeaveCraft {}", app.session.document().title),
                host: "weavecraft".into(),
                port: http_addr.port(),
                address,
            };
            Some(dnssd::Responder::start(a)?)
        }
        (true, None) => return Err(tl!("Announcing needs Other devices on and a network to announce on").to_string()),
        _ => None,
    };
    let doc = Arc::new(Mutex::new(app.session.document().clone()));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx): (Sender<Command>, Receiver<Command>) = channel();
    let (agent_tx, agent_rx): (Sender<AgentCall>, Receiver<AgentCall>) = channel();
    let status = Arc::new(Mutex::new(Value::Null));
    let (d2, s2, st2, with_agent) = (doc.clone(), stop.clone(), status.clone(), agent.is_some());
    let thread = std::thread::Builder::new()
        .name("weavecraft-remote".into())
        .spawn(move || {
            let wake = move || wake.request_repaint();
            let w = weavecraft_mcp::remote::Window { doc: &d2, changes: &tx, agent: with_agent.then_some(&agent_tx), status: &st2, wake: &wake };
            if let Err(e) = weavecraft_mcp::remote::serve_window(&w, &http, Some(&osc), &s2) {
                log::error!("remote control: {e}");
            }
        })
        .map_err(|e| e.to_string())?;
    let agent = agent.map(|server| (agent_rx, server));
    app.ui.remote.host = Some(Host { stop, thread: Some(thread), changes: rx, doc, http: http_addr, osc: osc_addr, lan, announce, agent, status });
    app.ui.remote.dirty = false;
    Ok(())
}

/// Stops serving.
pub fn stop(app: &mut WeaveApp) {
    app.ui.remote.host = None;
}

/// Answers the agent calls waiting for the window, on its own session: the session is lent to
/// the MCP server for the call and taken back, so the call is part of the window's undo history.
fn answer_agents(app: &mut WeaveApp) {
    let Some(host) = app.ui.remote.host.as_mut() else { return };
    let Some((rx, _)) = host.agent.as_ref() else { return };
    let calls: Vec<AgentCall> = rx.try_iter().take(PER_FRAME).collect();
    if calls.is_empty() {
        return;
    }
    let osc_port = Some(host.osc.port());
    for (req, reply) in calls {
        let Some((_, server)) = app.ui.remote.host.as_mut().and_then(|h| h.agent.as_mut()) else { return };
        let before = app.session.document().clone();
        server.tools().session = std::mem::replace(&mut app.session, Session::new(""));
        let answer = weavecraft_mcp::remote::handle(server, &req, osc_port);
        app.session = std::mem::replace(&mut server.tools().session, Session::new(""));
        if *app.session.document() != before {
            app.sync();
            app.status = tl!("An agent changed the document").to_string();
        }
        let _ = reply.send(answer);
    }
}

/// What WebSocket clients hear without asking: the document, the transport, run-queue progress.
fn status(app: &WeaveApp) -> Value {
    let doc = app.session.document();
    let queue = app.ui.run_queue.progress().map(|(done, total)| json!({"done": done, "total": total}));
    json!({
        "event": "status",
        "title": doc.title,
        "nodes": doc.graph.node_count(),
        "wires": doc.graph.edges().len(),
        "revision": app.ui.remote.revision,
        "playing": app.playing,
        "time": (app.runner.time() * 10.0).round() / 10.0,
        "bpm": app.runner.bpm(),
        "queue": queue,
    })
}

/// Once a frame: applies what the remote asked for and keeps its copy of the document current.
pub fn tick(app: &mut WeaveApp) {
    let Some(host) = &app.ui.remote.host else { return };
    let cmds: Vec<Command> = host.changes.try_iter().take(PER_FRAME).collect();
    for c in cmds {
        app.apply(c);
    }
    answer_agents(app);
    if app.ui.remote.dirty {
        app.ui.remote.revision += 1;
    }
    let now = status(app);
    if let Some(host) = &app.ui.remote.host {
        match host.status.lock() {
            Ok(mut s) => *s = now,
            Err(p) => *p.into_inner() = now,
        }
    }
    let r = &mut app.ui.remote;
    r.frames = r.frames.wrapping_add(1);
    // a document opened or replaced elsewhere is picked up within a second too
    if r.dirty || r.frames.is_multiple_of(60) {
        r.dirty = false;
        if let Some(host) = &r.host {
            let now = app.session.document().clone();
            match host.doc.lock() {
                Ok(mut d) => *d = now,
                Err(p) => *p.into_inner() = now,
            }
        }
    }
}

/// The address a browser opens for the web remote, while serving.
pub fn remote_url(app: &WeaveApp) -> Option<String> {
    let h = app.ui.remote.host.as_ref()?;
    let ip = h.lan.map_or_else(|| h.http.ip().to_string(), |ip| ip.to_string());
    Some(format!("http://{ip}:{}/remote", h.http.port()))
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let on = app.ui.remote.host.is_some();
    ui.horizontal_wrapped(|ui| {
        let mut want = on;
        if ui.checkbox(&mut want, tl!("Serve remote control")).on_hover_text(tl!("Play this document from a browser, a control app or OSC")).changed() {
            if want {
                match start(app, ui.ctx().clone()) {
                    Ok(()) => app.status = tl!("Remote control is on").to_string(),
                    Err(e) => app.status = tlf!("Remote control did not start: {error}", error = e),
                }
            } else {
                stop(app);
                app.status = tl!("Remote control is off").to_string();
            }
        }
        ui.add_enabled_ui(!on, |ui| {
            ui.checkbox(&mut app.ui.remote.lan, tl!("Other devices")).on_hover_text(tl!("Take requests from other machines on the network, not only this one"));
            ui.add_enabled(app.ui.remote.lan, egui::Checkbox::new(&mut app.ui.remote.announce, tl!("Announce")))
                .on_hover_text(tl!("Make the remote discoverable on the local network (DNS-SD)"));
            ui.add(egui::DragValue::new(&mut app.ui.remote.port).range(1024..=65535).clamp_existing_to_range(false).prefix(format!("{} ", tl!("HTTP port"))));
            ui.add(
                egui::DragValue::new(&mut app.ui.remote.osc_port).range(1024..=65535).clamp_existing_to_range(false).prefix(format!("{} ", tl!("OSC port"))),
            );
        });
    });
    ui.add_enabled_ui(!on, |ui| {
        ui.horizontal_wrapped(|ui| {
            let r = &mut app.ui.remote;
            ui.checkbox(&mut r.agent, tl!("Agent tools")).on_hover_text(tl!("Let an AI agent edit this window's document over MCP, on its undo history"));
            ui.add_enabled_ui(r.agent, |ui| {
                let l = ui.label(tl!("Read from"));
                ui.add(egui::TextEdit::singleline(&mut r.read_root).desired_width(140.0).hint_text(tl!("Folder"))).labelled_by(l.id);
                let l = ui.label(tl!("Write to"));
                ui.add(egui::TextEdit::singleline(&mut r.write_root).desired_width(140.0).hint_text(tl!("Folder"))).labelled_by(l.id);
            });
        });
    });
    ui.add_space(4.0);
    match (&app.ui.remote.host, remote_url(app)) {
        (Some(h), Some(url)) => {
            ui.label(egui::RichText::new(tlf!("Web remote: {url}", url = url)).color(pal.text));
            ui.label(
                egui::RichText::new(tlf!("OSCQuery tree at / on port {http}; OSC on port {osc}", http = h.http.port(), osc = h.osc.port())).color(pal.weak),
            );
            let reach = if h.lan.is_some() { tl!("Other devices on the network can reach it.") } else { tl!("Only this machine can reach it.") };
            ui.label(egui::RichText::new(reach).color(pal.weak));
            if h.announce.is_some() {
                ui.label(egui::RichText::new(tl!("Announced on the local network as an OSCQuery service.")).color(pal.weak));
            }
            let ip = h.lan.map_or_else(|| h.http.ip().to_string(), |ip| ip.to_string());
            ui.label(
                egui::RichText::new(tlf!("WebSocket: ws://{ip}:{port}/ws (commands, tool calls, a status stream)", ip = ip, port = h.http.port()))
                    .color(pal.weak),
            );
            if h.agent.is_some() {
                ui.label(
                    egui::RichText::new(tlf!(
                        "Agent tools: MCP at http://{ip}:{port}/mcp; connect a client with weavecraft-cli mcp --connect",
                        ip = ip,
                        port = h.http.port()
                    ))
                    .color(pal.weak),
                );
            }
        }
        _ => {
            ui.label(
                egui::RichText::new(tl!("Off. Turn it on to play the document's Perform controls, macros, channels and cues from a browser.")).color(pal.weak),
            );
        }
    }
}
