//! The Sync panel: one graph across several machines. **Lead** serves this window's document;
//! **Follow** joins a leader by its address. The leader sends its document, then every edit as it
//! is made (and the whole document again after undo, redo or opening another), and answers the
//! followers' time pings; a follower applies the edits and keeps its time within half a frame of
//! the leader's, so frame-locked outputs on every machine show the same frame
//! ([`weavecraft_mcp::sync_net`]).

use std::time::{Duration, Instant};

use egui::Ui;
use weavecraft_engine::{Command, Session};
use weavecraft_graph::Document;
use weavecraft_mcp::sync_net::{self, Follower, Heard, Leader};

use crate::app::WeaveApp;

/// How often a follower asks for the leader's time.
const PING: Duration = Duration::from_millis(250);
/// Messages taken from the leader in one frame, at most.
const PER_FRAME: usize = 256;

/// What the Sync panel keeps.
pub struct SyncUi {
    pub port: u16,
    pub lan: bool,
    pub address: String,
    pub leader: Option<Leader>,
    pub follower: Option<Follower>,
    /// The document the followers last got (leading), to notice changes that were not commands.
    sent: Option<Document>,
    last_ping: Option<Instant>,
    /// The last round trip and how far this machine was from the leader's time, in seconds.
    pub rtt: f64,
    pub off: f64,
    /// Times this machine moved to the leader's time.
    pub corrections: u64,
}

impl Default for SyncUi {
    fn default() -> Self {
        SyncUi {
            port: sync_net::PORT,
            lan: false,
            address: format!("127.0.0.1:{}", sync_net::PORT),
            leader: None,
            follower: None,
            sent: None,
            last_ping: None,
            rtt: 0.0,
            off: 0.0,
            corrections: 0,
        }
    }
}

impl SyncUi {
    pub fn leading(&self) -> bool {
        self.leader.is_some()
    }
}

/// After an edit is applied while leading: sends it to the followers.
pub fn forward(app: &mut WeaveApp, cmd: &Command) {
    let doc = app.session.document();
    if let Some(l) = &app.ui.sync.leader {
        l.send_command(cmd, doc);
        app.ui.sync.sent = Some(doc.clone());
    }
}

pub fn lead(app: &mut WeaveApp) {
    app.ui.sync.follower = None;
    let s = &app.ui.sync;
    match Leader::start(s.port, s.lan, app.session.document()) {
        Ok(l) => {
            app.status = tlf!("Leading on port {port}", port = l.addr.port());
            app.ui.sync.leader = Some(l);
            app.ui.sync.sent = Some(app.session.document().clone());
        }
        Err(e) => app.status = tlf!("Leading did not start: {error}", error = e),
    }
}

pub fn follow(app: &mut WeaveApp) {
    app.ui.sync.leader = None;
    let addr = app.ui.sync.address.trim().to_string();
    match Follower::connect(&addr) {
        Ok(f) => {
            app.ui.sync.follower = Some(f);
            app.status = tlf!("Following {address}", address = addr);
        }
        Err(e) => app.status = tlf!("Cannot follow: {error}", error = e),
    }
}

pub fn stop(app: &mut WeaveApp) {
    app.ui.sync.leader = None;
    app.ui.sync.follower = None;
    app.ui.sync.sent = None;
    app.status = tl!("Sync is off").to_string();
}

/// Puts the leader's document in place, keeping what still runs running.
fn take_document(app: &mut WeaveApp, doc: Document) {
    match Session::from_document(doc) {
        Ok(s) => {
            app.workspace = s.document().workspace;
            app.session = s;
            app.sync();
        }
        Err(e) => app.status = tlf!("The leader's document was refused: {error}", error = e),
    }
}

/// Once a frame.
pub fn tick(app: &mut WeaveApp) {
    if let Some(l) = &app.ui.sync.leader {
        l.set_time(app.runner.time(), app.playing);
        let doc = app.session.document();
        if app.ui.sync.sent.as_ref() != Some(doc) {
            l.send_doc(doc);
            app.ui.sync.sent = Some(doc.clone());
        }
        return;
    }
    let Some(f) = app.ui.sync.follower.as_mut() else { return };
    if !f.connected() {
        app.ui.sync.follower = None;
        app.status = tl!("The leader went away; this machine runs on its own").to_string();
        return;
    }
    if app.ui.sync.last_ping.is_none_or(|t| t.elapsed() >= PING) {
        f.ping();
        app.ui.sync.last_ping = Some(Instant::now());
    }
    let heard = f.poll(PER_FRAME);
    for h in heard {
        match h {
            Heard::Doc(d) => take_document(app, *d),
            Heard::Command(c) => {
                app.apply(*c);
            }
            Heard::Time { t, playing, rtt } => {
                app.ui.sync.rtt = rtt;
                if playing != app.playing {
                    app.set_playing(playing);
                }
                let off = t - app.runner.time();
                app.ui.sync.off = off;
                let frame = 1.0 / app.session.document().transport.frame_rate.max(1.0);
                // within half a frame the outputs show the same frame: leave it
                if off.abs() > frame / 2.0 || !playing && off.abs() > 1.0e-6 {
                    app.runner.move_to(t);
                    let bpm = app.runner.bpm();
                    app.set_beat(t * bpm / 60.0);
                    app.ui.sync.corrections += 1;
                }
            }
        }
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let (leading, following) = (app.ui.sync.leader.is_some(), app.ui.sync.follower.is_some());
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(!leading && !following, tl!("Off")).clicked() && (leading || following) {
            stop(app);
        }
        if ui.selectable_label(leading, tl!("Lead")).on_hover_text(tl!("Serve this document to other machines")).clicked() && !leading {
            lead(app);
        }
        if ui.selectable_label(following, tl!("Follow")).on_hover_text(tl!("Run the document of a leader at the address below")).clicked() && !following {
            follow(app);
        }
    });
    ui.add_enabled_ui(!leading && !following, |ui| {
        ui.horizontal_wrapped(|ui| {
            let s = &mut app.ui.sync;
            ui.add(egui::DragValue::new(&mut s.port).range(1024..=65535).clamp_existing_to_range(false).prefix(format!("{} ", tl!("Port"))));
            ui.checkbox(&mut s.lan, tl!("Other machines")).on_hover_text(tl!("Lead for the network, not only this machine"));
            let l = ui.label(tl!("Leader"));
            ui.add(egui::TextEdit::singleline(&mut s.address).desired_width(160.0).hint_text("192.168.1.20:7730")).labelled_by(l.id);
        });
    });
    let s = &app.ui.sync;
    let line = if let Some(l) = &s.leader {
        tlf!("Leading on port {port}: {count} machines follow", port = l.addr.port(), count = l.followers())
    } else if s.follower.is_some() {
        tlf!(
            "Following: round trip {rtt} ms, {off} ms from the leader's time, moved {n} times",
            rtt = format!("{:.1}", s.rtt * 1000.0),
            off = format!("{:+.1}", s.off * 1000.0),
            n = s.corrections
        )
    } else {
        tl!("Off. Lead on one machine and follow it from the others to run one graph on all of them.").to_string()
    };
    ui.label(egui::RichText::new(line).color(pal.weak));
    if leading || following {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}
