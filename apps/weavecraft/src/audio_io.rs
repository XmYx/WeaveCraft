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
//!
//! MIDI: the pane picks an input and an output port (saved in the document) and starts both.
//! The input port's callback queues what arrives; the window's runner is fed from that queue each
//! frame, and while audio is on the audio clock reads a queue of its own, so the keyboard reaches
//! the sound without the window. What the MIDI Out nodes make goes to the output port's sending
//! thread: from the audio clock while audio is on, else from the window's runner. A port that goes
//! away is reopened when it is back.

use std::time::{Duration, Instant};

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_graph::{CameraSetting, DeviceSettings, NodeId};
use weavecraft_nodes::proto::midi::{Message, MidiMsg};
use weavecraft_rt_io::{
    AudioClock, CameraFeed, CameraInfo, CameraMode, ClockConfig, DeviceInfo, DeviceWatch, InputStream, InputTap, MidiIn, MidiOut, MidiPort, MidiPorts, MidiTx,
    MidiWatch, OutputStream, PixelFormat,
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
    pub midi: MidiIo,
}

/// The MIDI ports and, while MIDI is on, the open ones.
#[derive(Default)]
pub struct MidiIo {
    /// The ports last listed.
    pub ports: MidiPorts,
    /// Whether the ports were listed at least once.
    pub listed: bool,
    /// MIDI was started (a port may still be away and waited for).
    pub on: bool,
    pub input: Option<MidiIn>,
    pub output: Option<MidiOut>,
    /// The window's own queue to the output port, used while audio is off.
    window_out: Option<MidiTx>,
    /// A port that went away and is reopened when it is back.
    pub waiting_in: bool,
    pub waiting_out: bool,
    watch: Option<MidiWatch>,
    seen: u64,
    scratch: Vec<MidiMsg>,
    /// Messages per second in and out, the counts they were measured from and when.
    rate: (f64, f64),
    counted: (u64, u64, Option<Instant>),
    /// A parameter or channel waiting to be linked to the next controller that moves.
    pub learn: Option<Learn>,
}

/// What the next controller that moves gets linked to.
#[derive(Clone, Debug, PartialEq)]
pub enum Learn {
    Param(NodeId, String),
    Channel(String),
}

impl MidiIo {
    /// The controller messages that arrived this frame: channel (0-based), number, value.
    pub fn controllers(&self) -> impl Iterator<Item = (u8, u8, u8)> + '_ {
        self.scratch.iter().filter_map(|m| match m.message() {
            Some(Message::Controller { channel, number, value }) => Some((channel, number, value)),
            _ => None,
        })
    }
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
        let outputs = if d.output_channels == 0 { 2 } else { d.output_channels.clamp(1, 64) };
        let config = ClockConfig { input_channels: usize::from(channels), channels: usize::from(outputs), ..ClockConfig::default() };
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
                self.sync_midi();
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
        // a bound parameter's partners move with it
        let partners = self.session.document().extras.bound(id, key, value);
        for (id, key, value) in std::iter::once((id, key.to_string(), value)).chain(partners) {
            self.runner.set_param_live(id, &key, value);
            if let Some(live) = &self.audio.live {
                live.clock.set_param(id, &key, value);
            }
        }
    }

    /// Advances the window's runner by `dt` seconds, feeding it the live input that arrived, and
    /// sends what its MIDI Out nodes made while audio is off.
    pub(crate) fn advance_runner(&mut self, dt: f64) {
        // what edits took out of the audio clock's graph is freed here, not on its thread
        if let Some(live) = &self.audio.live {
            live.clock.collect_garbage();
        }
        self.step_runner(dt);
        self.flush_midi_out();
    }

    fn step_runner(&mut self, dt: f64) {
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
        self.check_midi();
        self.check_osc_learn();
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

    /// Starts the camera of source `k` (0-based) and the engine, so its nodes show it.
    pub fn start_camera(&mut self, k: usize) {
        if self.open_camera(k) {
            self.playing = true;
        }
    }

    /// Opens the camera the document picks for source `k` (0-based); a source with no camera
    /// picked takes the first camera this machine lists, and the document keeps that choice.
    /// Says in the status bar what happened; true when the camera is running.
    pub(crate) fn open_camera(&mut self, k: usize) -> bool {
        self.watch_devices();
        let source = k as u8 + 1;
        let mut d = self.device_settings();
        if d.camera(source).is_none()
            && let Some(first) = self.video.cameras.first()
        {
            d.cameras.push(CameraSetting { source, camera: first.id.clone(), ..Default::default() });
            self.set_devices(d);
            d = self.device_settings();
        }
        let Some(src) = self.video.sources.get_mut(k) else { return false };
        src.feed = None;
        src.waiting = false;
        let Some(c) = d.camera(source) else {
            self.status = tl!("Pick a camera first: no connected camera was found to use instead").to_string();
            return false;
        };
        match CameraFeed::open(&c.camera, saved_mode(c)) {
            Ok(feed) => {
                self.status = tlf!("Camera on: {camera}, {mode}", camera = feed.name().to_string(), mode = mode_label(&feed.mode()));
                src.feed = Some(feed);
                true
            }
            Err(e) => {
                self.status = tlf!("The camera could not start: {error}", error = e);
                false
            }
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
                self.hands.offer(k, &self.session.document().extras.devices.hands, &frame);
                self.runner.set_live_video(k, Some(frame));
            }
        }
        if let Some(k) = lost {
            self.watch_devices();
            self.status = tlf!("The camera of source {source} went away; it reconnects when it is back.", source = k);
        }
    }
}

impl WeaveApp {
    /// Opens the document's MIDI ports. A port that cannot open is reported in the status bar;
    /// MIDI is on when at least one port opened.
    pub fn start_midi(&mut self) {
        self.close_midi();
        let d = self.device_settings();
        if d.midi_input.is_empty() && d.midi_output.is_empty() {
            self.status = tl!("Pick a MIDI input or output port first").to_string();
            return;
        }
        let mut errors = Vec::new();
        let midi = &mut self.audio.midi;
        if !d.midi_input.is_empty() {
            match MidiIn::open(&d.midi_input) {
                Ok(i) => midi.input = Some(i),
                Err(e) => errors.push(e.to_string()),
            }
        }
        if !d.midi_output.is_empty() {
            match MidiOut::open(&d.midi_output) {
                Ok(o) => midi.output = Some(o),
                Err(e) => errors.push(e.to_string()),
            }
        }
        if midi.input.is_none() && midi.output.is_none() {
            self.status = tlf!("MIDI could not start: {error}", error = errors.join("; "));
            return;
        }
        midi.on = true;
        midi.window_out = midi.output.as_ref().and_then(MidiOut::queue);
        midi.watch = weavecraft_rt_io::MidiWatch::start(2.0).ok();
        midi.counted = (0, 0, None);
        let names: Vec<String> = midi.input.iter().map(|i| i.name().to_string()).chain(midi.output.iter().map(|o| o.name().to_string())).collect();
        self.status = if errors.is_empty() {
            tlf!("MIDI on: {ports}", ports = names.join(", "))
        } else {
            tlf!("MIDI on: {ports}; not opened: {error}", ports = names.join(", "), error = errors.join("; "))
        };
        self.sync_midi();
    }

    /// Closes the MIDI ports.
    pub fn stop_midi(&mut self) {
        if self.audio.midi.on {
            self.status = tl!("MIDI off").to_string();
        }
        self.close_midi();
    }

    fn close_midi(&mut self) {
        let midi = &mut self.audio.midi;
        midi.input = None;
        midi.window_out = None;
        midi.output = None;
        midi.watch = None;
        midi.on = false;
        midi.waiting_in = false;
        midi.waiting_out = false;
        midi.learn = None;
        self.sync_midi();
    }

    /// Links parameter `key` of node `id` to the next controller (knob, fader) that moves on the
    /// MIDI input; the link spans the parameter's range and is one undo step.
    pub fn learn_midi(&mut self, id: NodeId, key: &str) {
        if self.audio.midi.input.is_none() {
            self.status = tl!("Start a MIDI input in the Devices pane first").to_string();
            return;
        }
        self.audio.midi.learn = Some(Learn::Param(id, key.to_string()));
        self.status = tl!("Turn a knob or fader on the MIDI input to link the parameter").to_string();
    }

    /// Binds channel `name` to the next controller that moves on the MIDI input, as one undo
    /// step.
    pub fn learn_channel_midi(&mut self, name: &str) {
        if self.audio.midi.input.is_none() {
            self.status = tl!("Start a MIDI input in the Devices pane first").to_string();
            return;
        }
        self.audio.midi.learn = Some(Learn::Channel(name.to_string()));
        self.status = tl!("Turn a knob or fader on the MIDI input to link the channel").to_string();
    }

    /// The link a waiting learn makes from the controller that moved last in what arrived this
    /// frame, if one did.
    fn learned(&mut self) -> Option<Command> {
        let midi = &mut self.audio.midi;
        let (channel, number) = midi.scratch.iter().rev().find_map(|m| match m.message() {
            Some(Message::Controller { channel, number, .. }) => Some((channel, number)),
            _ => None,
        })?;
        Some(match midi.learn.take()? {
            Learn::Param(node, key) => {
                let source = weavecraft_graph::LinkSource::MidiController { channel: channel + 1, number };
                Command::SetLink { link: weavecraft_graph::Link { node, key, source, depth: 1.0, replace: true } }
            }
            Learn::Channel(name) => Command::SetChannelMidi { name, midi: Some([channel + 1, number]) },
        })
    }

    /// Tells the window's runner and the audio clock which MIDI ports are open, and gives the
    /// clock queues of its own to them.
    pub(crate) fn sync_midi(&mut self) {
        let midi = &self.audio.midi;
        self.runner.set_midi_ports(midi.input.is_some(), midi.output.is_some());
        if let Some(live) = &self.audio.live {
            live.clock.set_midi_input(midi.input.as_ref().and_then(MidiIn::engine_queue));
            live.clock.set_midi_output(midi.output.as_ref().and_then(MidiOut::queue));
        }
    }

    /// MIDI's turn, once a frame: hands what arrived to the window's runner, measures the
    /// activity, and drops and reopens ports that went away and came back.
    pub(crate) fn check_midi(&mut self) {
        if !self.audio.midi.on {
            return;
        }
        let playing = self.playing;
        let midi = &mut self.audio.midi;
        // Cheap, and keeps a runner rebuilt for another document told about the ports.
        self.runner.set_midi_ports(midi.input.is_some(), midi.output.is_some());
        if let Some(input) = midi.input.as_mut() {
            midi.scratch.clear();
            input.read(&mut midi.scratch);
            if playing {
                self.runner.push_midi(&midi.scratch);
            }
        }
        if self.audio.midi.learn.is_some()
            && let Some(cmd) = self.learned()
        {
            self.apply(cmd);
        }
        let midi = &mut self.audio.midi;
        let now = Instant::now();
        let ins = midi.input.as_ref().map_or(0, |i| i.stats().messages());
        let outs = midi.output.as_ref().map_or(0, |o| o.stats().messages());
        match midi.counted.2 {
            Some(t) if now.duration_since(t) >= Duration::from_secs(1) => {
                let secs = now.duration_since(t).as_secs_f64();
                midi.rate = (ins.saturating_sub(midi.counted.0) as f64 / secs, outs.saturating_sub(midi.counted.1) as f64 / secs);
                midi.counted = (ins, outs, Some(now));
            }
            Some(_) => {}
            None => midi.counted = (ins, outs, Some(now)),
        }
        let Some(watch) = &midi.watch else { return };
        let generation = watch.generation();
        let output_died = midi.output.as_ref().is_some_and(|o| !o.running());
        if generation == midi.seen && !output_died {
            return;
        }
        midi.seen = generation;
        midi.ports = watch.ports();
        midi.listed = true;
        if midi.ports.error.is_some() {
            return;
        }
        let d = self.session.document().extras.devices.clone();
        let midi = &mut self.audio.midi;
        let mut changed = false;
        let mut status = None;
        if midi.input.is_some() && !midi.ports.has_input(&d.midi_input) {
            midi.input = None;
            midi.waiting_in = true;
            changed = true;
            status = Some(tl!("A MIDI port went away; it reconnects when it is back.").to_string());
        }
        if (midi.output.is_some() && !midi.ports.has_output(&d.midi_output)) || output_died {
            midi.output = None;
            midi.window_out = None;
            midi.waiting_out = true;
            changed = true;
            status = Some(tl!("A MIDI port went away; it reconnects when it is back.").to_string());
        }
        if midi.waiting_in
            && midi.ports.has_input(&d.midi_input)
            && let Ok(i) = MidiIn::open(&d.midi_input)
        {
            midi.input = Some(i);
            midi.waiting_in = false;
            changed = true;
            status = Some(tl!("MIDI port back: reconnected").to_string());
        }
        if midi.waiting_out
            && midi.ports.has_output(&d.midi_output)
            && let Ok(o) = MidiOut::open(&d.midi_output)
        {
            midi.window_out = o.queue();
            midi.output = Some(o);
            midi.waiting_out = false;
            changed = true;
            status = Some(tl!("MIDI port back: reconnected").to_string());
        }
        if let Some(s) = status {
            self.status = s;
        }
        if changed {
            self.sync_midi();
        }
    }

    /// Sends what the window's MIDI Out nodes made, while audio is off; with audio on the audio
    /// clock sends its own, and the window's copy is dropped.
    fn flush_midi_out(&mut self) {
        let midi = &mut self.audio.midi;
        midi.scratch.clear();
        self.runner.take_midi_out(&mut midi.scratch);
        if self.audio.live.is_some() {
            return;
        }
        if let Some(q) = midi.window_out.as_mut() {
            for m in &midi.scratch {
                let _ = q.send(*m);
            }
        }
    }
}

/// A MIDI message in words, for the activity read-out (channels counted from 1).
pub fn describe_midi(m: MidiMsg) -> String {
    let ch = |c: u8| u16::from(c) + 1;
    match m.message() {
        Some(Message::NoteOn { channel, key, velocity }) => {
            tlf!("Note on {key}, velocity {velocity}, channel {channel}", key = key, velocity = velocity, channel = ch(channel))
        }
        Some(Message::NoteOff { channel, key, .. }) => tlf!("Note off {key}, channel {channel}", key = key, channel = ch(channel)),
        Some(Message::Controller { channel, number, value }) => {
            tlf!("Controller {number} at {value}, channel {channel}", number = number, value = value, channel = ch(channel))
        }
        Some(Message::PitchBend { channel, value }) => tlf!("Pitch bend {value}, channel {channel}", value = value, channel = ch(channel)),
        Some(Message::Program { channel, program }) => tlf!("Program {program}, channel {channel}", program = program, channel = ch(channel)),
        Some(Message::KeyPressure { channel, pressure, .. } | Message::ChannelPressure { channel, pressure }) => {
            tlf!("Pressure {value}, channel {channel}", value = pressure, channel = ch(channel))
        }
        Some(Message::TimecodeQuarter(_)) => tl!("Time code").to_string(),
        _ => tl!("System message").to_string(),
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
        if ui.button(tl!("Refresh devices")).on_hover_text(tl!("List the audio devices, cameras and MIDI ports again")).clicked() {
            app.audio.devices = weavecraft_rt_io::devices();
            app.video.cameras = weavecraft_rt_io::cameras();
            app.audio.midi.ports = weavecraft_rt_io::midi_ports();
            app.audio.midi.listed = true;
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
        let shown = if d.output_channels == 0 { 2 } else { d.output_channels };
        egui::ComboBox::from_label(tl!("Output channels")).selected_text(shown.to_string()).show_ui(ui, |ui| {
            for c in CHANNELS {
                ui.selectable_value(&mut d.output_channels, c, c.to_string());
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
    crate::hands::devices_section(app, ui);
    midi_section(app, ui);
    crate::network_ui::section(app, ui);
}

/// A port choice: **None** or one of `ports`; a saved port that is not plugged in says so.
fn port_choice(ui: &mut Ui, label: String, value: &mut String, ports: &[MidiPort]) {
    let shown = if value.is_empty() {
        tl!("None").to_string()
    } else if ports.iter().any(|p| p.name == *value || p.id == *value) {
        value.clone()
    } else {
        tlf!("{device} (not connected)", device = value.clone())
    };
    egui::ComboBox::from_label(label).selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(value, String::new(), tl!("None"));
        for p in ports {
            ui.selectable_value(value, p.name.clone(), p.name.as_str());
        }
    });
}

/// The MIDI part of the Devices pane.
pub fn midi_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("MIDI")).strong().color(pal.text));
    if !app.audio.midi.listed {
        app.audio.midi.ports = weavecraft_rt_io::midi_ports();
        app.audio.midi.listed = true;
    }
    let ports = app.audio.midi.ports.clone();
    let on = app.audio.midi.on;
    let mut d = app.device_settings();
    ui.add_enabled_ui(!on, |ui| {
        port_choice(ui, tl!("MIDI input").to_string(), &mut d.midi_input, &ports.inputs);
        port_choice(ui, tl!("MIDI output").to_string(), &mut d.midi_output, &ports.outputs);
    });
    app.set_devices(d);
    if let Some(e) = &ports.error {
        ui.label(egui::RichText::new(tlf!("MIDI is not available on this computer: {error}", error = e.clone())).color(pal.warn));
    } else if ports.inputs.is_empty() && ports.outputs.is_empty() {
        ui.label(egui::RichText::new(tl!("No MIDI ports found. Plug in a device and press Refresh devices.")).color(pal.weak));
    }
    let label = if on { tl!("Stop MIDI") } else { tl!("Start MIDI") };
    if ui.button(label).on_hover_text(tl!("Open the chosen MIDI ports for the MIDI In and MIDI Out nodes")).clicked() {
        if on { app.stop_midi() } else { app.start_midi() }
    }
    let midi = &app.audio.midi;
    if midi.waiting_in || midi.waiting_out {
        ui.label(egui::RichText::new(tl!("Waiting for a MIDI port to come back.")).color(pal.warn));
    }
    let never = || tl!("nothing yet").to_string();
    if let Some(i) = &midi.input {
        let s = i.stats();
        let last = s.last().map_or_else(never, describe_midi);
        ui.label(tlf!(
            "In from {port}: {count} messages, {rate} a second; last: {last}",
            port = i.name().to_string(),
            count = s.messages(),
            rate = format!("{:.0}", midi.rate.0),
            last = last
        ));
        if s.dropped() > 0 {
            ui.label(egui::RichText::new(tlf!("{count} MIDI messages dropped: too many at once", count = s.dropped())).color(pal.warn));
        }
    }
    if let Some(o) = &midi.output {
        let s = o.stats();
        let last = s.last().map_or_else(never, describe_midi);
        ui.label(tlf!(
            "Out to {port}: {count} messages, {rate} a second; last: {last}",
            port = o.name().to_string(),
            count = s.messages(),
            rate = format!("{:.0}", midi.rate.1),
            last = last
        ));
        if s.errors() > 0 {
            ui.label(egui::RichText::new(tlf!("{count} MIDI messages the port refused", count = s.errors())).color(pal.warn));
        }
    }
    if on {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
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
    let info = live.clock.info();
    if info.swaps > 0 {
        let budget_us = live.latency_ms() * 1000.0;
        let colour = if info.max_swap_us as f64 > budget_us { pal.warn } else { pal.weak };
        ui.label(
            egui::RichText::new(tlf!(
                "Edits while playing: {swaps} swapped in, the last held the clock {last} µs (longest {max} µs); new nodes are built off the clock",
                swaps = info.swaps,
                last = info.last_swap_us,
                max = info.max_swap_us
            ))
            .color(colour),
        )
        .on_hover_text(tl!("Each edit is swapped in between two audio blocks; while the swap is shorter than the latency the sound never stops"));
    }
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
