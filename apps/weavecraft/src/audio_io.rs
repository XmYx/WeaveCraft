//! Sound and pictures from the devices: the Devices pane (output and input device, input
//! channels, buffer size, start and stop, latency, xruns and meters; cameras per live video
//! source with size, rate and format) and the app's side of the real-time host.
//!
//! While audio is on, the audio clock (`weavecraft-rt-io`) plays the document on the output
//! device and feeds its live input nodes from the input device. The window keeps its own runner
//! for the viewers and feeds it the same input through the clock's tap, so scopes and probes show
//! the live signal too.

use egui::Ui;
use weavecraft_graph::NodeId;
use weavecraft_rt_io::{AudioClock, CameraFeed, CameraInfo, CameraMode, ClockConfig, DeviceInfo, InputStream, InputTap, OutputStream};

use crate::app::WeaveApp;

/// The device buffer sizes offered, in frames.
pub const BUFFERS: [u32; 6] = [64, 128, 256, 512, 1024, 2048];

/// The app's audio devices and, while audio is on, the running host.
pub struct AudioIo {
    pub devices: Vec<DeviceInfo>,
    /// The output device's id; empty for the system default.
    pub output: String,
    /// Whether the input device is opened for live input nodes.
    pub use_input: bool,
    /// The input device's id; empty for the system default.
    pub input: String,
    pub input_channels: u16,
    pub buffer: u32,
    pub live: Option<Live>,
    scratch: Vec<f32>,
}

impl Default for AudioIo {
    fn default() -> Self {
        AudioIo {
            devices: Vec::new(),
            output: String::new(),
            use_input: true,
            input: String::new(),
            input_channels: 2,
            buffer: 256,
            live: None,
            scratch: Vec::new(),
        }
    }
}

/// A running host: the audio clock and its open streams. Dropping it stops the sound.
pub struct Live {
    pub clock: AudioClock,
    pub output: OutputStream,
    pub input: Option<InputStream>,
    tap: Option<InputTap>,
}

impl Live {
    /// Input buffer, ring and output buffer, in milliseconds.
    pub fn latency_ms(&self) -> f64 {
        let rate = f64::from(self.clock.sample_rate().max(1));
        let input = self.input.as_ref().map_or(0, |i| i.info().buffer_frames.unwrap_or(0));
        let output = self.output.info().buffer_frames.unwrap_or(0);
        (f64::from(input) + self.clock.latency_frames() as f64 + f64::from(output)) * 1000.0 / rate
    }

    pub fn lost(&self) -> bool {
        self.output.lost() || self.input.as_ref().is_some_and(InputStream::lost)
    }
}

impl WeaveApp {
    /// Opens the chosen devices and starts the audio clock over the document.
    pub fn start_audio(&mut self) {
        self.stop_audio();
        let doc = self.session.document();
        let channels = if self.audio.use_input { self.audio.input_channels.clamp(1, 64) } else { 0 };
        let config = ClockConfig { input_channels: usize::from(channels), ..ClockConfig::default() };
        let (output_id, input_id, buffer) = (self.audio.output.clone(), self.audio.input.clone(), self.audio.buffer);
        let pick = |id: &str| (!id.is_empty()).then(|| id.to_string());
        let opened = AudioClock::spawn(doc, config).and_then(|(mut clock, out_side, in_side)| {
            let rate = clock.sample_rate();
            let output = weavecraft_rt_io::open_output(pick(&output_id).as_deref(), rate, clock.config().channels as u16, Some(buffer), out_side)?;
            let input = match in_side {
                Some(side) => Some(weavecraft_rt_io::open_input(pick(&input_id).as_deref(), rate, channels, Some(buffer), side)?),
                None => None,
            };
            let tap = clock.take_input_tap();
            Ok(Live { clock, output, input, tap })
        });
        match opened {
            Ok(live) => {
                self.status = tlf!("Audio on: {device}, {ms} ms latency", device = live.output.info().device.clone(), ms = format!("{:.1}", live.latency_ms()));
                self.audio.live = Some(live);
                self.playing = true;
            }
            Err(e) => self.status = tlf!("Audio could not start: {error}", error = e),
        }
    }

    pub fn stop_audio(&mut self) {
        if self.audio.live.take().is_some() {
            self.status = tl!("Audio off").to_string();
        }
    }

    /// Sends the document to the audio clock after an edit (a plan swap at a block boundary).
    pub(crate) fn audio_sync(&mut self) {
        if let Some(live) = &self.audio.live {
            live.clock.update(self.session.document());
        }
    }

    /// Moves a parameter live in the window's runner and on the audio clock.
    pub fn param_live(&mut self, id: NodeId, key: &str, value: f64) {
        self.runner.set_param_live(id, key, value);
        if let Some(live) = &self.audio.live {
            live.clock.set_param(id, key, value);
        }
    }

    /// Advances the window's runner by `dt` seconds, feeding it the live input that arrived.
    pub(crate) fn advance_runner(&mut self, dt: f64) {
        let Some(tap) = self.audio.live.as_mut().and_then(|l| l.tap.as_mut()) else {
            self.runner.run_for(dt);
            return;
        };
        let block = self.runner.block();
        let channels = tap.channels();
        let blocks = (dt * f64::from(self.runner.sample_rate()) / block as f64).ceil() as usize;
        for _ in 0..blocks.min(64) {
            self.audio.scratch.clear();
            tap.read(&mut self.audio.scratch, block);
            self.runner.set_live_input(&self.audio.scratch, channels);
            self.runner.step();
        }
    }

    /// Stops the sound when a device went away, and says so.
    pub(crate) fn check_audio(&mut self) {
        if self.audio.live.as_ref().is_some_and(Live::lost) {
            self.audio.live = None;
            self.status = tl!("The audio device went away; audio is off. Pick a device and start again.").to_string();
        }
    }
}

fn device_name(list: &[DeviceInfo], id: &str) -> String {
    if id.is_empty() {
        return tl!("System default").to_string();
    }
    list.iter().find(|d| d.id == id).map_or_else(|| id.to_string(), |d| d.name.clone())
}

/// The Devices pane.
pub fn devices_pane(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.horizontal(|ui| {
        let on = app.audio.live.is_some();
        let label = if on { tl!("Stop audio") } else { tl!("Start audio") };
        if ui.button(label).on_hover_text(tl!("Play the document on the output device and feed its live inputs")).clicked() {
            if on { app.stop_audio() } else { app.start_audio() }
        }
        if ui.button(tl!("Refresh devices")).on_hover_text(tl!("List the audio devices again")).clicked() {
            app.audio.devices = weavecraft_rt_io::devices();
        }
    });
    if app.audio.devices.is_empty() {
        ui.label(egui::RichText::new(tl!("Refresh to list the devices; until then the system default is used.")).color(pal.weak));
    }
    let running = app.audio.live.is_some();
    ui.add_enabled_ui(!running, |ui| {
        let outs: Vec<(String, String)> = app.audio.devices.iter().filter(|d| d.outputs > 0).map(|d| (d.id.clone(), d.name.clone())).collect();
        egui::ComboBox::from_label(tl!("Output device")).selected_text(device_name(&app.audio.devices, &app.audio.output)).show_ui(ui, |ui| {
            ui.selectable_value(&mut app.audio.output, String::new(), tl!("System default"));
            for (id, name) in outs {
                ui.selectable_value(&mut app.audio.output, id, name);
            }
        });
        ui.checkbox(&mut app.audio.use_input, tl!("Live input"));
        ui.add_enabled_ui(app.audio.use_input, |ui| {
            let ins: Vec<(String, String)> = app.audio.devices.iter().filter(|d| d.inputs > 0).map(|d| (d.id.clone(), d.name.clone())).collect();
            egui::ComboBox::from_label(tl!("Input device")).selected_text(device_name(&app.audio.devices, &app.audio.input)).show_ui(ui, |ui| {
                ui.selectable_value(&mut app.audio.input, String::new(), tl!("System default"));
                for (id, name) in ins {
                    ui.selectable_value(&mut app.audio.input, id, name);
                }
            });
            ui.add(egui::Slider::new(&mut app.audio.input_channels, 1..=64).text(tl!("Input channels")));
        });
        egui::ComboBox::from_label(tl!("Buffer (frames)")).selected_text(app.audio.buffer.to_string()).show_ui(ui, |ui| {
            for b in BUFFERS {
                ui.selectable_value(&mut app.audio.buffer, b, b.to_string());
            }
        });
    });
    ui.add_space(6.0);
    audio_readout(app, ui);
    cameras_section(app, ui);
}

fn audio_readout(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let Some(live) = &app.audio.live else {
        ui.label(egui::RichText::new(tl!("Audio is off: sound is drawn, not heard.")).color(pal.weak));
        return;
    };
    let s = live.clock.stats().snapshot();
    ui.label(tlf!(
        "{rate} Hz · {ms} ms latency (input buffer, engine ring and output buffer)",
        rate = live.clock.sample_rate(),
        ms = format!("{:.1}", live.latency_ms())
    ));
    let color = if s.xruns > 0 || s.late_blocks > 0 { pal.warn } else { pal.weak };
    ui.label(
        egui::RichText::new(tlf!(
            "{xruns} dropouts · {overruns} input overruns · {late} late blocks · load {load}%",
            xruns = s.xruns,
            overruns = s.overruns,
            late = s.late_blocks,
            load = format!("{:.0}", s.load * 100.0)
        ))
        .color(color),
    );
    let meter = |ui: &mut Ui, name: String, peak: f32| {
        let db = if peak > 0.0 { 20.0 * peak.log10() } else { f32::NEG_INFINITY };
        let text = if db.is_finite() { tlf!("{name} level: {db} dB", name = name, db = format!("{db:.1}")) } else { tlf!("{name} level: silent", name = name) };
        ui.add(egui::ProgressBar::new(peak.clamp(0.0, 1.0)).desired_width(240.0).text(text));
    };
    if live.input.is_some() {
        meter(ui, tl!("Input").to_string(), s.peak_in);
    }
    meter(ui, tl!("Output").to_string(), s.peak_out);
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

/// One live video source (a camera node's "Source" number picks it).
#[derive(Default)]
pub struct VideoSource {
    /// The camera's id; empty for none.
    pub camera: String,
    /// The modes the camera offers (read when it is picked).
    pub modes: Vec<CameraMode>,
    /// The chosen mode; `None` for the camera's fastest.
    pub mode: Option<CameraMode>,
    pub feed: Option<CameraFeed>,
}

/// The cameras and the live video sources.
pub struct VideoIo {
    pub cameras: Vec<CameraInfo>,
    pub sources: Vec<VideoSource>,
    /// The source the pane edits (0-based).
    pub editing: usize,
}

impl Default for VideoIo {
    fn default() -> Self {
        VideoIo { cameras: Vec::new(), sources: (0..weavecraft_nodes::live::MAX_LIVE_VIDEO).map(|_| VideoSource::default()).collect(), editing: 0 }
    }
}

pub fn mode_label(m: &CameraMode) -> String {
    format!("{}×{} · {} fps · {}", m.width, m.height, m.fps, m.format.label())
}

impl WeaveApp {
    /// Starts the camera picked for source `k`.
    pub fn start_camera(&mut self, k: usize) {
        let Some(src) = self.video.sources.get_mut(k) else { return };
        src.feed = None;
        if src.camera.is_empty() {
            self.status = tl!("Pick a camera first").to_string();
            return;
        }
        match CameraFeed::open(&src.camera, src.mode) {
            Ok(feed) => {
                self.status = tlf!("Camera on: {camera}, {mode}", camera = feed.name().to_string(), mode = mode_label(&feed.mode()));
                src.feed = Some(feed);
                self.playing = true;
            }
            Err(e) => self.status = tlf!("The camera could not start: {error}", error = e),
        }
    }

    pub fn stop_camera(&mut self, k: usize) {
        if let Some(src) = self.video.sources.get_mut(k)
            && src.feed.take().is_some()
        {
            self.runner.set_live_video(k, None);
            self.status = tl!("Camera off").to_string();
        }
    }

    /// Hands each running camera's newest frame to the window's runner; stops a camera that
    /// went away and says so.
    pub(crate) fn feed_cameras(&mut self) {
        let mut lost = None;
        for (k, src) in self.video.sources.iter_mut().enumerate() {
            let Some(feed) = src.feed.as_mut() else { continue };
            if feed.lost() {
                src.feed = None;
                self.runner.set_live_video(k, None);
                lost = Some(k + 1);
                continue;
            }
            if let Some(frame) = feed.latest() {
                self.runner.set_live_video(k, Some(frame));
            }
        }
        if let Some(k) = lost {
            self.status = tlf!("The camera of source {source} went away; it is off.", source = k);
        }
    }
}

/// The cameras part of the Devices pane.
pub fn cameras_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Cameras")).strong().color(pal.text));
    ui.horizontal(|ui| {
        let mut k = app.video.editing + 1;
        ui.add(egui::Slider::new(&mut k, 1..=weavecraft_nodes::live::MAX_LIVE_VIDEO).text(tl!("Source")));
        app.video.editing = k.saturating_sub(1).min(weavecraft_nodes::live::MAX_LIVE_VIDEO - 1);
        if ui.button(tl!("Refresh cameras")).on_hover_text(tl!("List the cameras again")).clicked() {
            app.video.cameras = weavecraft_rt_io::cameras();
            if app.video.cameras.is_empty() {
                app.status = tl!("No cameras found").to_string();
            }
        }
    });
    let k = app.video.editing;
    let cams = app.video.cameras.clone();
    let mut pick = None;
    let Some(src) = app.video.sources.get_mut(k) else { return };
    let running = src.feed.is_some();
    ui.add_enabled_ui(!running, |ui| {
        let shown = if src.camera.is_empty() {
            tl!("None").to_string()
        } else {
            cams.iter().find(|c| c.id == src.camera).map_or_else(|| src.camera.clone(), |c| c.name.clone())
        };
        egui::ComboBox::from_label(tl!("Camera")).selected_text(shown).show_ui(ui, |ui| {
            for c in &cams {
                if ui.selectable_label(src.camera == c.id, &c.name).clicked() && src.camera != c.id {
                    pick = Some(c.id.clone());
                }
            }
        });
        let shown = src.mode.as_ref().map_or_else(|| tl!("Fastest").to_string(), mode_label);
        egui::ComboBox::from_label(tl!("Size, rate and format")).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut src.mode, None, tl!("Fastest"));
            for m in &src.modes {
                ui.selectable_value(&mut src.mode, Some(*m), mode_label(m));
            }
        });
    });
    if let Some(id) = pick {
        src.modes = weavecraft_rt_io::camera_modes(&id).unwrap_or_default();
        src.mode = None;
        src.camera = id;
    }
    let line = src.feed.as_ref().map(|f| {
        tlf!(
            "{mode} · {frames} frames, {dropped} dropped, {bad} unreadable",
            mode = mode_label(&f.mode()),
            frames = f.frames(),
            dropped = f.dropped(),
            bad = f.bad_frames()
        )
    });
    let label = if running { tl!("Stop camera") } else { tl!("Start camera") };
    if ui.button(label).on_hover_text(tl!("Feed this source's camera to the Live Camera In nodes")).clicked() {
        if running { app.stop_camera(k) } else { app.start_camera(k) }
    }
    if let Some(line) = line {
        ui.label(egui::RichText::new(line).color(pal.weak));
    }
}
