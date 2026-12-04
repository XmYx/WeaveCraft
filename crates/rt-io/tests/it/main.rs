//! The real-time host's behaviour without a sound card: the tests act as the device callback.

use std::time::{Duration, Instant};

use weavecraft_graph::{Document, Edge, NodeId, Socket};
use weavecraft_rt_io::{AudioClock, ClockConfig, ClockThread, OutputSide, RtError};

fn add(doc: &mut Document, kind: &str, params: &[(&str, f64)]) -> NodeId {
    let mut spec = weavecraft_nodes::spec(kind, [0.0, 0.0]).unwrap();
    for (k, v) in params {
        spec.params.insert((*k).into(), *v);
    }
    doc.graph.add_node(spec).unwrap()
}

/// An oscillator into the audio output, and the same oscillator with no output.
fn tone() -> (Document, Document) {
    let mut d = Document::new("t");
    let osc = add(&mut d, "audio.osc", &[("amp", 0.5)]);
    let silent = d.clone();
    let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
    d.graph.connect(Edge { from: Socket { node: osc, port: 0 }, to: Socket { node: out, port: 0 } }).unwrap();
    (d, silent)
}

/// Plays like a device would for up to `secs`, stopping early once `done` says so.
fn play_until(side: &mut OutputSide, secs: f64, mut done: impl FnMut(&[f32]) -> bool) -> bool {
    let mut buf = vec![0.0f32; 256];
    let until = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < until {
        side.fill(&mut buf);
        if done(&buf) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn the_output_callback_never_allocates_full_or_dry() {
    let (doc, _) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let mut small = vec![0.0f32; 64];
    // More than the ring holds, so the dry path (silence and an xrun) runs too.
    let mut large = vec![0.0f32; 1 << 14];
    let info = allocation_counter::measure(|| {
        for _ in 0..64 {
            side.fill(&mut small);
        }
        side.fill(&mut large);
        let _ = clock.stats().snapshot();
    });
    assert_eq!(info.count_total, 0, "the device callback allocated");
}

#[test]
fn the_input_callback_never_allocates_and_counts_overruns() {
    let (doc, _) = tone();
    let config = ClockConfig { input_channels: 2, ..ClockConfig::default() };
    let (clock, _out, input) = AudioClock::spawn(&doc, config).unwrap();
    let mut input = input.unwrap();
    let block = vec![0.25f32; 64];
    let flood = vec![0.25f32; 1 << 15];
    let info = allocation_counter::measure(|| {
        input.push(&block);
        input.push(&flood);
    });
    assert_eq!(info.count_total, 0, "the device callback allocated");
    assert!(clock.stats().snapshot().overruns > 0, "a flood that does not fit is counted");
}

#[test]
fn a_dry_ring_plays_silence_and_counts_an_xrun() {
    let (doc, _) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let before = clock.stats().snapshot().xruns;
    let mut large = vec![1.0f32; 1 << 16];
    side.fill(&mut large);
    assert!(clock.stats().snapshot().xruns > before);
    assert!(large.iter().rev().take(1024).all(|s| *s == 0.0), "the part the ring could not cover is silent");
    assert!(large.iter().take(64).any(|s| *s != 0.0), "what the ring held is played");
}

#[test]
fn the_clock_keeps_the_device_fed_with_sound() {
    let (doc, _) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let blocks = clock.stats().snapshot().blocks;
    assert!(play_until(&mut side, 5.0, |b| b.iter().any(|s| s.abs() > 0.1)), "the oscillator is heard");
    assert!(play_until(&mut side, 5.0, |_| clock.stats().snapshot().blocks > blocks + 8), "the clock thread keeps computing blocks");
    assert!(clock.running());
    assert!(clock.latency_frames() >= clock.config().block);
}

#[test]
fn an_edit_is_swapped_in_without_stopping_the_clock() {
    let (doc, silent) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    assert!(play_until(&mut side, 5.0, |b| b.iter().any(|s| s.abs() > 0.1)));
    assert!(clock.update(&silent));
    // Once the ring drains past the swap, every block is silent.
    let mut quiet_run = 0;
    let went_quiet = play_until(&mut side, 5.0, |b| {
        quiet_run = if b.iter().all(|s| *s == 0.0) { quiet_run + 1 } else { 0 };
        quiet_run > 8
    });
    assert!(went_quiet, "the graph without an output is silent");
    assert!(clock.running(), "the swap did not stop the clock");
}

#[test]
fn dropping_the_clock_stops_its_thread() {
    let (doc, _) = tone();
    let (clock, _side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let stats = clock.stats().clone();
    drop(clock);
    let blocks = stats.snapshot().blocks;
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(stats.snapshot().blocks, blocks, "no block after the clock was dropped");
}

#[test]
fn hostile_configs_are_held_to_what_the_host_supports() {
    let (doc, _) = tone();
    let config = ClockConfig { block: 0, channels: 100_000, input_channels: usize::MAX, latency_blocks: usize::MAX };
    let (clock, _side, input) = AudioClock::spawn(&doc, config).unwrap();
    let c = clock.config();
    assert!(c.block >= 16 && c.channels <= weavecraft_rt_io::MAX_CHANNELS && c.latency_blocks <= weavecraft_rt_io::MAX_LATENCY_BLOCKS);
    assert!(input.is_some());
}

#[test]
fn a_paced_clock_ticks_and_stops_when_dropped() {
    let t = ClockThread::spawn("test", 500.0, |_| {}).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while t.ticks() < 5 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(t.ticks() >= 5);
    drop(t);
    drop(ClockThread::spawn("nan", f64::NAN, |_| {}).unwrap());
}

#[test]
fn a_missing_device_is_an_error_not_a_crash() {
    // Lists whatever the machine has (none on CI) without failing.
    let _ = weavecraft_rt_io::devices();
    let (doc, _) = tone();
    let (_clock, side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let r = weavecraft_rt_io::open_output(Some("no such device \u{1F50A}"), 48_000, 2, Some(128), side);
    assert!(matches!(r, Err(RtError::NoDevice(_)) | Err(RtError::Device(_))));
}

#[test]
fn live_input_is_heard_through_a_chain_and_reaches_the_window_tap() {
    let mut d = Document::new("t");
    let live = add(&mut d, weavecraft_nodes::live::AUDIO_INPUT, &[]);
    let echo = add(&mut d, "audio.delay", &[("mix", 0.0)]);
    let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
    d.graph.connect(Edge { from: Socket { node: live, port: 0 }, to: Socket { node: echo, port: 0 } }).unwrap();
    d.graph.connect(Edge { from: Socket { node: echo, port: 0 }, to: Socket { node: out, port: 0 } }).unwrap();
    let config = ClockConfig { input_channels: 1, ..ClockConfig::default() };
    let (mut clock, mut side, input) = AudioClock::spawn(&d, config).unwrap();
    let mut input = input.unwrap();
    let mut tap = clock.take_input_tap().unwrap();
    assert!(clock.take_input_tap().is_none(), "the tap is handed out once");
    let mic = vec![0.3f32; 128];
    let heard = play_until(&mut side, 5.0, |b| {
        input.push(&mic);
        b.iter().any(|s| *s > 0.1)
    });
    assert!(heard, "the microphone is heard through the effect");
    assert!(clock.stats().snapshot().peak_in > 0.1);
    let mut seen = Vec::new();
    assert!(tap.read(&mut seen, 4096) > 0 && seen.iter().any(|s| *s > 0.1), "the window sees the input too");
}

// --- cameras: frame conversion and a missing camera ---

use weavecraft_rt_io::{CameraFeed, PixelFormat, to_image};

#[test]
fn every_camera_format_decodes_a_grey_frame_to_the_same_grey() {
    let (w, h) = (4u32, 2u32);
    let yuyv: Vec<u8> = std::iter::repeat_n([126u8, 128, 126, 128], 4).flatten().collect();
    let nv12: Vec<u8> = [vec![126u8; 8], vec![128u8; 4]].concat();
    let frames = [
        (PixelFormat::Yuyv, yuyv),
        (PixelFormat::Nv12, nv12),
        (PixelFormat::Gray, vec![128u8; 8]),
        (PixelFormat::Rgb, vec![128u8; 24]),
        (PixelFormat::Bgr, vec![128u8; 24]),
    ];
    for (f, bytes) in frames {
        let img = to_image(f, w, h, &bytes).unwrap_or_else(|| panic!("{f:?} decodes"));
        for p in &img.px {
            assert!((p[0] - p[1]).abs() < 0.02 && (p[1] - p[2]).abs() < 0.02, "{f:?} is grey");
            assert!(p[0] > 0.15 && p[0] < 0.3, "{f:?}: mid grey in linear light");
        }
    }
}

#[test]
fn bgr_frames_swap_red_and_blue() {
    let rgb = to_image(PixelFormat::Rgb, 1, 1, &[255, 0, 0]).unwrap();
    let bgr = to_image(PixelFormat::Bgr, 1, 1, &[255, 0, 0]).unwrap();
    assert!(rgb.px[0][0] > 0.9 && bgr.px[0][2] > 0.9);
}

#[test]
fn hostile_camera_frames_are_skipped_not_a_crash() {
    for f in [PixelFormat::Mjpeg, PixelFormat::Yuyv, PixelFormat::Nv12, PixelFormat::Gray, PixelFormat::Rgb, PixelFormat::Bgr] {
        assert!(to_image(f, 640, 480, &[1, 2, 3]).is_none(), "{f:?}: short frame");
        assert!(to_image(f, 0, 480, &[0; 64]).is_none());
        assert!(to_image(f, u32::MAX, u32::MAX, &[0; 64]).is_none());
    }
    assert!(to_image(PixelFormat::Yuyv, 3, 1, &[0; 64]).is_none(), "odd width cannot be YUYV");
    assert!(to_image(PixelFormat::Mjpeg, 2, 2, &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]).is_none(), "a broken JPEG");
}

#[test]
fn a_missing_camera_is_an_error_not_a_crash() {
    let _ = weavecraft_rt_io::cameras();
    assert!(CameraFeed::open("no such camera", None).is_err());
}

// --- the device manager: reconnecting without stopping the show ---

#[test]
fn a_reattached_output_plays_on_without_restarting_the_graph() {
    let (doc, _) = tone();
    let (clock, side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    // The device goes away: its side is dropped with its stream.
    drop(side);
    std::thread::sleep(Duration::from_millis(20));
    assert!(clock.running(), "the clock waits for a device instead of ending");
    let mut again = clock.reattach_output().unwrap();
    assert!(play_until(&mut again, 5.0, |b| b.iter().any(|s| s.abs() > 0.1)), "the reopened device plays");
    assert!(clock.reattach_input().is_none(), "no input was configured");
}

#[test]
fn the_device_list_knows_defaults_and_ids() {
    let list = weavecraft_rt_io::DeviceList {
        generation: 1,
        audio: vec![weavecraft_rt_io::DeviceInfo { id: "a".into(), default_output: true, outputs: 2, ..Default::default() }],
        cameras: vec![weavecraft_rt_io::CameraInfo { id: "0".into(), name: "cam".into() }],
    };
    assert!(list.has_audio("", false) && !list.has_audio("", true));
    assert!(list.has_audio("a", true) && !list.has_audio("b", false));
    assert!(list.has_camera("0") && !list.has_camera("1"));
}
