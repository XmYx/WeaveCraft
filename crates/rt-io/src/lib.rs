//! The real-time host (docs/SPEC.md §2): audio devices, the audio clock thread, paced threads for
//! the other clocks and the lock-free rings between them.
//!
//! This is the one crate allowed to depend on cpal and rtrb, audited crates that contain `unsafe`
//! internally (AGENTS.md §0, approved by the maintainer on 2026-12-03). Our own code here stays
//! `forbid(unsafe_code)` like every other WeaveCraft crate.
//!
//! The threads and what may happen on each:
//!
//! - **Device callbacks** (owned by the OS audio API): [`OutputSide::fill`] and
//!   [`InputSide::push`] only copy samples between the device buffer and a lock-free ring and
//!   bump atomic counters. They never allocate, lock, wait or do I/O; the tests count allocations
//!   on them. A ring that runs dry (the clock fell behind) plays silence and counts an xrun; a
//!   full input ring drops the newest samples and counts an overrun.
//! - **The audio clock** ([`AudioClock`]): one thread that owns the scheduler's
//!   [`Runner`](weavecraft_sched::Runner) and keeps the output ring a few blocks ahead of the
//!   device. Edits arrive as messages and are applied between blocks, so a new compiled plan is
//!   swapped in at a block boundary and the device never waits for a compile. The control and
//!   physics plans tick inside each audio block, sample-accurately, as the scheduler defines.
//! - **Paced clocks** ([`ClockThread`]): a thread per further clock that ticks at a fixed rate
//!   and counts ticks it ran late.
//! - **Cameras** ([`CameraFeed`]): a capture thread per camera that converts frames to textures
//!   and hands the newest to the render clock through a lock-free ring.
//!
//! The scheduler's step still allocates (node outputs are fresh buffers each block, and the
//! runner builds small lists per tick), which is why it runs on the audio clock thread behind the
//! ring and never inside a device callback. Making the step itself allocation-free, so the ring
//! can shrink to one block, is follow-up work in `weavecraft-sched` and the node families.
//!
//! A [`DeviceWatch`] lists devices on its own thread, so hot-plugged devices appear and a lost
//! one can be reopened with [`AudioClock::reattach_output`] without stopping the graph.
//!
//! The latency the performer hears is the device buffer plus the output ring
//! ([`AudioClock::latency_frames`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod camera;
mod clock;
mod device;
mod midi;
mod player;
mod ring;
mod watch;

pub use camera::{CameraFeed, CameraInfo, CameraMode, PixelFormat, camera_modes, cameras, to_image};
pub use clock::{AudioClock, ClockConfig, ClockInfoSnapshot, ClockThread, InputTap};
pub use device::{DeviceInfo, InputStream, OutputStream, StreamInfo, devices, open_input, open_output};
pub use midi::{MIDI_QUEUE, MidiError, MidiFeed, MidiIn, MidiOut, MidiPort, MidiPorts, MidiRx, MidiStats, MidiTx, MidiWatch, midi_ports, midi_queue};
pub use player::{Feed, PlayOptions, Player};
pub use ring::{InputSide, OutputSide, Stats, StatsSnapshot};
pub use watch::{DeviceList, DeviceWatch};

/// The largest channel count the host opens on one device.
pub const MAX_CHANNELS: usize = 64;
/// The most blocks the output ring holds ahead of the device.
pub const MAX_LATENCY_BLOCKS: usize = 16;

/// Why the real-time host could not do what was asked. Every variant is something the user can
/// act on (pick another device, rate or buffer size); none is a crash.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RtError {
    #[error("no audio device matches “{0}”")]
    NoDevice(String),
    #[error("no default audio {0} device")]
    NoDefault(&'static str),
    #[error("the device does not offer 32-bit float samples at {rate} Hz")]
    Unsupported { rate: u32 },
    #[error("the audio device failed: {0}")]
    Device(String),
    #[error("the audio clock thread could not start: {0}")]
    Thread(String),
    #[error("the camera failed: {0}")]
    Camera(String),
}
