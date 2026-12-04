//! Sound and pictures from the devices: the Devices pane and the app's side of the real-time host.
//!
//! The pane picks the output and input device, input channels and buffer size, starts and stops
//! audio and shows latency, dropouts and meters; it picks a camera with its size, rate and format
//! for each live video source. Those choices are the document's (`Extras::devices`, changed
//! through `Command::SetDevices`), so a saved show opens on the same hardware.
//!
//! While audio is on, the audio clock (`weavecraft-rt-io`) plays the document on the output
//! device and feeds its live input nodes from the input device. The window keeps its own runner
//! for the viewers and feeds it the same input through the clock's tap and each camera's newest
//! frame.
//!
//! The device manager: a device watch lists devices every two seconds, so hot-plugged devices
//! appear in the pane. When an audio device or a camera goes away, the graph keeps running; the
//! device is reopened as soon as it is back, with its saved settings, and the status bar says
//! so.

use std::time::{Duration, Instant};

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_graph::{CameraSetting, DeviceSettings, NodeId};
use weavecraft_rt_io::{
    AudioClock, CameraFeed, CameraInfo, CameraMode, ClockConfig, DeviceInfo, DeviceWatch, InputStream, InputTap, OutputStream, PixelFormat,
};

use crate::app::WeaveApp;

/// The device buffer sizes offered, in frames.
pub const BUFFERS: [u32; 6] = [64, 128, 256, 512, 1024, 2048];
/// The input channel counts offered.
pub const CHANNELS: [u16; 8] = [1, 2, 4, 6, 8, 16, 32, 64];
/// The buffer used when the document names none.
const DEFAULT_BUFFER: u32 = 256;
/// How often a lost device is looked for even when the device list did not change.
const RETRY: Duration = Duration::from_secs(3);

/// The app's audio devices and, while audio is on, the running host.
#[derive(Default)]
pub struct AudioIo {
    pub devices: Vec<DeviceInfo>,
    pub live: Option<Live>,
    /// Lists devices in the background once the pane or a device is in use.
    pub watch: Option<DeviceWatch>,
    seen: u64,
    last_try: Option<Instant>,
    scratch: Vec<f32>,
}

/// A running host: the audio clock and its open streams. Dropping it stops the sound.
pub struct Live {
    pub clock: AudioClock,
    /// `None` while the output device is away (the clock keeps the graph's state).
    pub output: Option<OutputStream>,
    pub input: Option<InputStream>,
    /// Whether live input was asked for (and is reopened with the output).
    with_input: bool,
    tap: Option<InputTap>,
}

impl Live {
    /// Input buffer, ring and output buffer, in milliseconds.
    pub fn latency_ms(&self) -> f64 {
        let rate = f64::from(self.clock.sample_rate().max(1));
        let input = self.input.as_ref().map_or(0, |i| i.info().buffer_frames.unwrap_or(0));
        let output = self.output.as_ref().map_or(0, |o| o.info().buffer_frames.unwrap_or(0));
        (f64::from(input) + self.clock.latency_frames() as f64 + f64::from(output)) * 1000.0 / rate
    }

    /// Waiting for a device that went away.
    pub fn waiting(&self) -> bool {
        self.output.is_none() || (self.with_input && self.input.is_none())
    }
}

/// One live video source (a camera node's "Source" number picks it).
#[derive(Default)]
pub struct VideoSource {
    /// The modes the chosen camera offers (read when it is picked).
    pub modes: Vec<CameraMode>,
    pub feed: Option<CameraFeed>,
    /// The camera went away; it is reopened when it is back.
    pub waiting: bool,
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

const FORMATS: [PixelFormat; 6] = [PixelFormat::Mjpeg, PixelFormat::Yuyv, PixelFormat::Nv12, PixelFormat::Gray, PixelFormat::Rgb, PixelFormat::Bgr];

/// The mode a saved camera setting asks for; `None` for the camera's own choice.
fn saved_mode(c: &CameraSetting) -> Option<CameraMode> {
    let format = FORMATS.into_iter().find(|f| f.label() == c.format)?;
    (c.width > 0 && c.height > 0 && c.fps > 0).then_some(CameraMode { width: c.width, height: c.height, fps: c.fps, format })
}

fn with_mode(c: &mut CameraSetting, m: Option<CameraMode>) {
    match m {
        Some(m) => {
            (c.width, c.height, c.fps) = (m.width, m.height, m.fps);
            c.format = m.format.label().to_string();
        }
        None => {
            (c.width, c.height, c.fps) = (0, 0, 0);
            c.format.clear();
        }
    }
}

impl WeaveApp {
    /// The devices the document plays on.
    pub fn device_settings(&self) -> DeviceSettings {
        self.session.document().extras.devices.clone()
    }

    /// Changes the document's devices (one undo step), when they changed.
    pub fn set_devices(&mut self, d: DeviceSettings) {
        if d.clone().sanitized() != self.session.document().extras.devices {
            self.apply(Command::SetDevices { devices: d });
        }
    }

    /// Starts the device watch, if it is not running.
    pub fn watch_devices(&mut self) {
        if self.audio.watch.is_none() {
            self.audio.watch = DeviceWatch::start(2.0).ok();
        }
    }

    /// Opens the document's devices and starts the audio clock over it.
    pub fn start_audio(&mut self) {
        self.stop_audio();
        self.watch_devices();
        let d = self.device_settings();
        let channels = if !d.use_input {
            0
        } else if d.input_channels == 0 {
            2
        } else {
            d.input_channels.clamp(1, 64)
        };
        let config = ClockConfig { input_channels: usize::from(channels), ..ClockConfig::default() };
        let opened = AudioClock::spawn(self.session.document(), config).and_then(|(mut clock, out_side, in_side)| {
            let output = open_output(&clock, &d, out_side)?;
            let input = match in_side {
                Some(side) => Some(open_input(&clock, &d, side)?),
                None => None,
            };
            let tap = clock.take_input_tap();
            Ok(Live { clock, output: Some(output), input, with_input: channels > 0, tap })
        });
        match opened {
            Ok(live) => {
                let device = live.output.as_ref().map(|o| o.info().device.clone()).unwrap_or_default();
                self.status = tlf!("Audio on: {device}, {ms} ms latency", device = device, ms = format!("{:.1}", live.latency_ms()));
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

    /// The device manager's turn, once a frame: drops streams of devices that went away (the
    /// graph keeps running), and reopens them, and lost cameras, when they are back.
    pub(crate) fn check_audio(&mut self) {
        if let Some(live) = self.audio.live.as_mut()
            && !live.waiting()
            && live.clock.stats().snapshot().lost
        {
            live.output = None;
            live.input = None;
            self.status = tl!("An audio device went away; the show keeps running and reconnects when it is back.").to_string();
        }
        let Some(watch) = &self.audio.watch else { return };
        let generation = watch.generation();
        let changed = generation != self.audio.seen;
        let due = self.audio.last_try.is_none_or(|t| t.elapsed() >= RETRY);
        if !changed && !due {
            return;
        }
        let list = watch.list();
        self.audio.seen = generation;
        self.audio.last_try = Some(Instant::now());
        if changed {
            self.audio.devices = list.audio.clone();
            self.video.cameras = list.cameras.clone();
        }
        let d = self.device_settings();
        if let Some(live) = self.audio.live.as_mut()
            && live.waiting()
            && list.has_audio(&d.audio_output, false)
            && (!live.with_input || list.has_audio(&d.audio_input, true))
        {
            self.status = match reopen(live, &d) {
                Ok(()) => tl!("Audio device back: reconnected").to_string(),
                Err(e) => tlf!("Audio device still unavailable: {error}", error = e),
            };
        }
        for (k, src) in self.video.sources.iter_mut().enumerate() {
            let Some(c) = d.camera(k as u8 + 1) else { continue };
            if src.waiting
                && list.has_camera(&c.camera)
                && let Ok(feed) = CameraFeed::open(&c.camera, saved_mode(c))
            {
                src.feed = Some(feed);
                src.waiting = false;
                self.status = tlf!("Camera of source {source} back: reconnected", source = k + 1);
            }
        }
    }

    /// Starts the camera the document picks for source `k` (0-based).
    pub fn start_camera(&mut self, k: usize) {
        self.watch_devices();
        let d = self.device_settings();
        let Some(src) = self.video.sources.get_mut(k) else { return };
        src.feed = None;
        src.waiting = false;
        let Some(c) = d.camera(k as u8 + 1) else {
            self.status = tl!("Pick a camera first").to_string();
            return;
        };
        match CameraFeed::open(&c.camera, saved_mode(c)) {
            Ok(feed) => {
                self.status = tlf!("Camera on: {camera}, {mode}", camera = feed.name().to_string(), mode = mode_label(&feed.mode()));
                src.feed = Some(feed);
                self.playing = true;
            }
            Err(e) => self.status = tlf!("The camera could not start: {error}", error = e),
        }
    }

    pub fn stop_camera(&mut self, k: usize) {
        if let Some(src) = self.video.sources.get_mut(k) {
            src.waiting = false;
            if src.feed.take().is_some() {
                self.runner.set_live_video(k, None);
                self.status = tl!("Camera off").to_string();
            }
        }
    }

    /// Hands each running camera's newest frame to the window's runner; a camera that went
    /// away waits to be reopened (its last frame stays on the camera nodes).
    pub(crate) fn feed_cameras(&mut self) {
        let mut lost = None;
        for (k, src) in self.video.sources.iter_mut().enumerate() {
            let Some(feed) = src.feed.as_mut() else { continue };
            if feed.lost() {
                src.feed = None;
                src.waiting = true;
                lost = Some(k + 1);
                continue;
            }
            if let Some(frame) = feed.latest() {
                self.runner.set_live_video(k, Some(frame));
            }
        }
        if let Some(k) = lost {
            self.watch_devices();
            self.status = tlf!("The camera of source {source} went away; it reconnects when it is back.", source = k);
        }
    }
}

/// Reopens the streams of a running host whose devices went away, on fresh rings of the same
/// clock: the graph never stopped.
fn reopen(live: &mut Live, d: &DeviceSettings) -> Result<(), weavecraft_rt_io::RtError> {
    live.clock.stats().clear_lost();
    if live.output.is_none() {
        let side = live.clock.reattach_output().ok_or_else(|| weavecraft_rt_io::RtError::Thread("the audio clock stopped".into()))?;
        live.output = Some(open_output(&live.clock, d, side)?);
    }
    if live.with_input
        && live.input.is_none()
        && let Some(side) = live.clock.reattach_input()
    {
        live.input = Some(open_input(&live.clock, d, side)?);
    }
    Ok(())
}

fn open_output(clock: &AudioClock, d: &DeviceSettings, side: weavecraft_rt_io::OutputSide) -> Result<OutputStream, weavecraft_rt_io::RtError> {
    let id = (!d.audio_output.is_empty()).then_some(d.audio_output.as_str());
    let buffer = if d.buffer == 0 { DEFAULT_BUFFER } else { d.buffer };
    weavecraft_rt_io::open_output(id, clock.sample_rate(), clock.config().channels as u16, Some(buffer), side)
}

fn open_input(clock: &AudioClock, d: &DeviceSettings, side: weavecraft_rt_io::InputSide) -> Result<InputStream, weavecraft_rt_io::RtError> {
    let id = (!d.audio_input.is_empty()).then_some(d.audio_input.as_str());
    let buffer = if d.buffer == 0 { DEFAULT_BUFFER } else { d.buffer };
    weavecraft_rt_io::open_input(id, clock.sample_rate(), clock.config().input_channels as u16, Some(buffer), side)
}

pub(crate) fn device_name(list: &[DeviceInfo], id: &str) -> String {
    if id.is_empty() {
        return tl!("System default").to_string();
    }
    list.iter().find(|d| d.id == id).map_or_else(|| tlf!("{device} (not connected)", device = id), |d| d.name.clone())
}

/// The Devices pane.
pub fn devices_pane(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    app.watch_devices();
    ui.horizontal(|ui| {
        let on = app.audio.live.is_some();
        let label = if on { tl!("Stop audio") } else { tl!("Start audio") };
        if ui.button(label).on_hover_text(tl!("Play the document on the output device and feed its live inputs")).clicked() {
            if on { app.stop_audio() } else { app.start_audio() }
        }
        if ui.button(tl!("Refresh devices")).on_hover_text(tl!("List the audio devices and cameras again")).clicked() {
            app.audio.devices = weavecraft_rt_io::devices();
            app.video.cameras = weavecraft_rt_io::cameras();
        }
    });
    let mut d = app.device_settings();
    let running = app.audio.live.is_some();
    ui.add_enabled_ui(!running, |ui| {
        let outs: Vec<(String, String)> = app.audio.devices.iter().filter(|x| x.outputs > 0).map(|x| (x.id.clone(), x.name.clone())).collect();
        egui::ComboBox::from_label(tl!("Output device")).selected_text(device_name(&app.audio.devices, &d.audio_output)).show_ui(ui, |ui| {
            ui.selectable_value(&mut d.audio_output, String::new(), tl!("System default"));
            for (id, name) in outs {
                ui.selectable_value(&mut d.audio_output, id, name);
            }
        });
        ui.checkbox(&mut d.use_input, tl!("Live input"));
        ui.add_enabled_ui(d.use_input, |ui| {
            let ins: Vec<(String, String)> = app.audio.devices.iter().filter(|x| x.inputs > 0).map(|x| (x.id.clone(), x.name.clone())).collect();
            egui::ComboBox::from_label(tl!("Input device")).selected_text(device_name(&app.audio.devices, &d.audio_input)).show_ui(ui, |ui| {
                ui.selectable_value(&mut d.audio_input, String::new(), tl!("System default"));
                for (id, name) in ins {
                    ui.selectable_value(&mut d.audio_input, id, name);
                }
            });
            let shown = if d.input_channels == 0 { 2 } else { d.input_channels };
            egui::ComboBox::from_label(tl!("Input channels")).selected_text(shown.to_string()).show_ui(ui, |ui| {
                for c in CHANNELS {
                    ui.selectable_value(&mut d.input_channels, c, c.to_string());
                }
            });
        });
        let shown = if d.buffer == 0 { DEFAULT_BUFFER } else { d.buffer };
        egui::ComboBox::from_label(tl!("Buffer (frames)")).selected_text(shown.to_string()).show_ui(ui, |ui| {
            for b in BUFFERS {
                ui.selectable_value(&mut d.buffer, b, b.to_string());
            }
        });
    });
    app.set_devices(d);
    let has_live_node = app.session.document().graph.nodes().any(|n| n.kind == weavecraft_nodes::live::AUDIO_INPUT);
    if has_live_node && !app.session.document().extras.devices.use_input {
        ui.label(egui::RichText::new(tl!("Live input is off: Live Audio In nodes are silent.")).color(pal.warn));
    }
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
    if live.waiting() {
        ui.label(egui::RichText::new(tl!("Waiting for the audio device to come back; the graph keeps running.")).color(pal.warn));
    }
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
    ui.ctx().request_repaint_after(Duration::from_millis(100));
}

/// The cameras part of the Devices pane.
pub fn cameras_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Cameras")).strong().color(pal.text));
    let mut k = app.video.editing + 1;
    ui.add(egui::Slider::new(&mut k, 1..=weavecraft_nodes::live::MAX_LIVE_VIDEO).text(tl!("Source")));
    app.video.editing = k.saturating_sub(1).min(weavecraft_nodes::live::MAX_LIVE_VIDEO - 1);
    let k = app.video.editing;
    let source = k as u8 + 1;
    let cams = app.video.cameras.clone();
    let mut d = app.device_settings();
    let mut setting = d.camera(source).cloned().unwrap_or(CameraSetting { source, ..Default::default() });
    let Some(src) = app.video.sources.get_mut(k) else { return };
    let running = src.feed.is_some() || src.waiting;
    ui.add_enabled_ui(!running, |ui| {
        let shown = if setting.camera.is_empty() {
            tl!("None").to_string()
        } else {
            cams.iter().find(|c| c.id == setting.camera).map_or_else(|| tlf!("{device} (not connected)", device = setting.camera.clone()), |c| c.name.clone())
        };
        let mut picked = None;
        egui::ComboBox::from_label(tl!("Camera")).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(setting.camera.is_empty(), tl!("None")).clicked() {
                picked = Some(String::new());
            }
            for c in &cams {
                if ui.selectable_label(setting.camera == c.id, &c.name).clicked() && setting.camera != c.id {
                    picked = Some(c.id.clone());
                }
            }
        });
        if let Some(id) = picked {
            src.modes = if id.is_empty() { Vec::new() } else { weavecraft_rt_io::camera_modes(&id).unwrap_or_default() };
            setting.camera = id;
            with_mode(&mut setting, None);
        }
        let mut mode = saved_mode(&setting);
        let shown = mode.as_ref().map_or_else(|| tl!("Fastest").to_string(), mode_label);
        egui::ComboBox::from_label(tl!("Size, rate and format")).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, None, tl!("Fastest"));
            for m in &src.modes {
                ui.selectable_value(&mut mode, Some(*m), mode_label(m));
            }
        });
        if mode != saved_mode(&setting) {
            with_mode(&mut setting, mode);
        }
    });
    let line = src.feed.as_ref().map(|f| {
        tlf!(
            "{mode} · {frames} frames, {dropped} dropped, {bad} unreadable",
            mode = mode_label(&f.mode()),
            frames = f.frames(),
            dropped = f.dropped(),
            bad = f.bad_frames()
        )
    });
    let waiting = src.waiting;
    d.cameras.retain(|c| c.source != source);
    if !setting.camera.is_empty() {
        d.cameras.push(setting);
    }
    app.set_devices(d);
    let label = if running { tl!("Stop camera") } else { tl!("Start camera") };
    if ui.button(label).on_hover_text(tl!("Feed this source's camera to the Live Camera In nodes")).clicked() {
        if running { app.stop_camera(k) } else { app.start_camera(k) }
    }
    if waiting {
        ui.label(egui::RichText::new(tl!("Waiting for the camera to come back.")).color(pal.warn));
    }
    if let Some(line) = line {
        ui.label(egui::RichText::new(line).color(pal.weak));
    }
}
