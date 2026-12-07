//! The running tempo and where it comes from: the document's, MIDI clock from another program or
//! device, or the tempo peers on the network (other WeaveCraft machines on one beat timeline).
//! The window's runner and the audio clock change together, and the beat stays continuous.
//!
//! A followed tempo is live state, not a document edit: it leaves the undo history alone, and
//! **Keep** writes it into the document as one undo step.

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_mcp::tempo_net::{self, TempoPeer};
use weavecraft_sched::tempo::TempoSettings;

use crate::app::WeaveApp;

/// Beats the window lets the shared timeline and this machine drift apart before it lines up.
const DRIFT: f64 = 0.03;

/// What the tempo controls keep.
#[derive(Default)]
pub struct TempoUi {
    pub settings: TempoSettings,
    /// Sharing the tempo with peers on the network.
    pub peer: Option<TempoPeer>,
    /// The tempo field's text while it is being typed.
    pub edit_bpm: f64,
}

impl WeaveApp {
    /// Runs at `bpm` from now on (`None`: the document's tempo), in the window and on the audio
    /// clock, keeping the beat.
    pub fn retime(&mut self, bpm: Option<f64>) {
        self.runner.retime(bpm);
        if let Some(live) = &self.audio.live {
            live.clock.retime(bpm);
        }
    }

    /// Moves the window and the audio clock to `beat`. The audio clock runs its ring ahead of
    /// the device, so it is put that far ahead too: what is heard lands on the beat.
    pub fn set_beat(&mut self, beat: f64) {
        self.runner.set_beat(beat);
        if let Some(live) = &self.audio.live {
            let ahead = live.latency_ms() / 1000.0 * self.runner.bpm() / 60.0;
            live.clock.set_beat(beat + ahead);
        }
    }

    /// Follows MIDI clock in and sends MIDI clock out, in the window and on the audio clock.
    pub fn set_tempo_settings(&mut self, settings: TempoSettings) {
        self.ui.tempo.settings = settings;
        self.runner.set_tempo_settings(settings);
        if let Some(live) = &self.audio.live {
            live.clock.set_tempo(settings);
        }
    }

    /// The tempo the audio clock runs at, or the window's while audio is off.
    pub fn running_bpm(&self) -> f64 {
        match &self.audio.live {
            Some(live) if live.clock.info().bpm > 0.0 => live.clock.info().bpm,
            _ => self.runner.bpm(),
        }
    }
}

/// Starts or stops sharing the tempo with peers on the network.
pub fn share(app: &mut WeaveApp, on: bool) {
    if !on {
        app.ui.tempo.peer = None;
        app.retime(None);
        app.status = tl!("Tempo sharing is off").to_string();
        return;
    }
    match TempoPeer::start(tempo_net::PORT, app.runner.bpm(), app.runner.beat()) {
        Ok(p) => {
            app.ui.tempo.peer = Some(p);
            app.status = tl!("Sharing the tempo with WeaveCraft peers on the network").to_string();
        }
        Err(e) => app.status = tlf!("Tempo sharing did not start: {error}", error = e),
    }
}

/// Once a frame: follows the shared timeline, and the MIDI clock follower's tempo into the window.
pub fn tick(app: &mut WeaveApp) {
    // the audio clock follows MIDI clock itself; the window's runner gets no MIDI while audio
    // runs, so it takes the clock's tempo
    if app.ui.tempo.settings.follow_clock
        && let Some(live) = &app.audio.live
    {
        let bpm = live.clock.info().bpm;
        if bpm > 0.0 && (bpm - app.runner.bpm()).abs() > 0.01 {
            app.runner.retime(Some(bpm));
        }
    }
    let Some(peer) = &app.ui.tempo.peer else { return };
    let line = peer.timeline();
    if (line.bpm - app.runner.bpm()).abs() > 0.001 {
        app.retime(Some(line.bpm));
    }
    if app.playing {
        let want = line.beat_at(tempo_net::now());
        if (want - app.runner.beat()).abs() > DRIFT {
            app.set_beat(want);
        }
    }
}

/// The tempo controls: the tempo in force and where it comes from.
pub fn section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let doc_bpm = app.session.document().transport.bpm;
    let bpm = app.running_bpm();
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Tempo")).strong().color(pal.text));
        if app.ui.tempo.edit_bpm <= 0.0 {
            app.ui.tempo.edit_bpm = bpm;
        }
        let r = ui.add(egui::DragValue::new(&mut app.ui.tempo.edit_bpm).range(20.0..=400.0).speed(0.1).suffix(" BPM"));
        let r = r.on_hover_text(tl!("The tempo every beat-synced node and clip launch follows"));
        if r.changed() {
            let new = app.ui.tempo.edit_bpm;
            match &app.ui.tempo.peer {
                Some(peer) => peer.set_bpm(new),
                None => {
                    let mut t = app.session.document().transport;
                    t.bpm = new;
                    app.apply(Command::SetTransport { transport: t });
                }
            }
        } else if !r.has_focus() {
            app.ui.tempo.edit_bpm = bpm;
        }
        let mut s = app.ui.tempo.settings;
        let mut changed = ui
            .checkbox(&mut s.follow_clock, tl!("Follow MIDI clock"))
            .on_hover_text(tl!("Take the tempo, and Start, from MIDI clock on the MIDI input port"))
            .changed();
        changed |= ui.checkbox(&mut s.send_clock, tl!("Send MIDI clock")).on_hover_text(tl!("Send MIDI clock, 24 a beat, on the MIDI output port")).changed();
        if changed {
            app.set_tempo_settings(s);
        }
        let mut sharing = app.ui.tempo.peer.is_some();
        if ui
            .checkbox(&mut sharing, tl!("Share with peers"))
            .on_hover_text(tl!("Keep one tempo and beat with other WeaveCraft machines on the network"))
            .changed()
        {
            share(app, sharing);
        }
        if (bpm - doc_bpm).abs() > 0.05 && ui.button(tl!("Keep")).on_hover_text(tl!("Write the followed tempo into the document")).clicked() {
            let mut t = app.session.document().transport;
            t.bpm = (bpm * 10.0).round() / 10.0;
            app.apply(Command::SetTransport { transport: t });
        }
    });
    let source = if app.ui.tempo.peer.is_some() {
        tlf!("Shared with {count} peers on the network", count = app.ui.tempo.peer.as_ref().map_or(0, TempoPeer::peers))
    } else if app.ui.tempo.settings.follow_clock {
        tl!("Following MIDI clock (the document's tempo until clock arrives)").to_string()
    } else {
        tl!("The document's tempo").to_string()
    };
    let beat = app.runner.beat();
    let bar = (beat / 4.0).floor() as i64 + 1;
    let in_bar = beat.rem_euclid(4.0).floor() as i64 + 1;
    ui.label(
        egui::RichText::new(tlf!("{source} · {bpm} BPM · bar {bar} beat {beat}", source = source, bpm = format!("{bpm:.1}"), bar = bar, beat = in_bar))
            .color(pal.weak),
    );
}
