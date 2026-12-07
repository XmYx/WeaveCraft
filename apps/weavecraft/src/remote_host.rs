//! The Remote panel: the open document served for remote control from the app itself. A phone
//! or tablet browser plays it at `/remote` (its Perform controls, macros, channels and cues);
//! control apps read the OSCQuery tree at `/` and send OSC to the OSC port; scripts post engine
//! commands to `/command`. With **Announce** the service is discoverable on the local network
//! (DNS-SD, `_oscjson._tcp`).
//!
//! The server runs on its own thread and reads a copy of the document; every change it is asked
//! for comes back here and is applied as an engine command, one undo step, as if made in a panel.

use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_graph::Document;
use weavecraft_mcp::dnssd;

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
}

impl Default for RemoteUi {
    fn default() -> Self {
        RemoteUi { host: None, lan: false, announce: false, port: 7700, osc_port: 7701, dirty: true, frames: 0 }
    }
}

/// Starts serving the open document.
pub fn start(app: &mut WeaveApp) -> Result<(), String> {
    weavecraft_core::network::allowed("the remote control server")?;
    let r = &app.ui.remote;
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
    let (d2, s2) = (doc.clone(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("weavecraft-remote".into())
        .spawn(move || {
            if let Err(e) = weavecraft_mcp::remote::serve_shared(&d2, &tx, &http, Some(&osc), &s2) {
                log::error!("remote control: {e}");
            }
        })
        .map_err(|e| e.to_string())?;
    app.ui.remote.host = Some(Host { stop, thread: Some(thread), changes: rx, doc, http: http_addr, osc: osc_addr, lan, announce });
    app.ui.remote.dirty = false;
    Ok(())
}

/// Stops serving.
pub fn stop(app: &mut WeaveApp) {
    app.ui.remote.host = None;
}

/// Once a frame: applies what the remote asked for and keeps its copy of the document current.
pub fn tick(app: &mut WeaveApp) {
    let Some(host) = &app.ui.remote.host else { return };
    let cmds: Vec<Command> = host.changes.try_iter().take(PER_FRAME).collect();
    for c in cmds {
        app.apply(c);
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
                match start(app) {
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
            ui.add(egui::DragValue::new(&mut app.ui.remote.port).range(1024..=65535).prefix(format!("{} ", tl!("HTTP port"))));
            ui.add(egui::DragValue::new(&mut app.ui.remote.osc_port).range(1024..=65535).prefix(format!("{} ", tl!("OSC port"))));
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
        }
        _ => {
            ui.label(
                egui::RichText::new(tl!("Off. Turn it on to play the document's Perform controls, macros, channels and cues from a browser.")).color(pal.weak),
            );
        }
    }
}
