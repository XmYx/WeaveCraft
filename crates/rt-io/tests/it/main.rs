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

/// A tone routed by its Audio Out node: `route` 0 all, 1 one channel, 2 a pair; `first` 1-based.
fn routed(route: f64, first: f64) -> Document {
    let mut d = Document::new("r");
    let osc = add(&mut d, "audio.osc", &[("amp", 0.5)]);
    let out = add(&mut d, "audio.out", &[("volume", 1.0), ("route", route), ("channel", first)]);
    d.graph.connect(Edge { from: Socket { node: osc, port: 0 }, to: Socket { node: out, port: 0 } }).unwrap();
    d
}

/// Energy on each of `ch` interleaved channels over about a second of playing.
fn energy(side: &mut OutputSide, ch: usize) -> Vec<f32> {
    let mut e = vec![0.0f32; ch];
    let mut frames = 0;
    play_until(side, 1.0, |buf| {
        for (k, s) in buf.iter().enumerate() {
            e[k % ch] += s * s;
        }
        frames += buf.len() / ch;
        frames > 24_000
    });
    e
}

#[test]
fn an_audio_out_plays_on_the_channels_it_is_routed_to() {
    let config = ClockConfig { channels: 4, ..ClockConfig::default() };
    let (_c1, mut one, _) = AudioClock::spawn(&routed(1.0, 3.0), config).unwrap();
    let e = energy(&mut one, 4);
    assert!(e[2] > 1.0 && e[0] + e[1] + e[3] < 1.0e-6, "only the third channel: {e:?}");
    let (_c2, mut pair, _) = AudioClock::spawn(&routed(2.0, 1.0), config).unwrap();
    let e = energy(&mut pair, 4);
    assert!(e[0] > 1.0 && e[1] > 1.0 && e[2] + e[3] < 1.0e-6, "the first pair: {e:?}");
    let (_c3, mut all, _) = AudioClock::spawn(&routed(0.0, 1.0), config).unwrap();
    assert!(energy(&mut all, 4).iter().all(|x| *x > 1.0), "every channel, as before routing");
    // a channel past the device's last is silent, never out of bounds
    let (_c4, mut past, _) = AudioClock::spawn(&routed(1.0, 64.0), ClockConfig { channels: 2, ..config }).unwrap();
    assert!(energy(&mut past, 2).iter().all(|x| *x < 1.0e-6));
}

#[test]
fn a_routed_block_on_the_audio_clock_never_allocates_once_warm() {
    let mut r = weavecraft_sched::Runner::new(&routed(2.0, 2.0), 128);
    r.set_capture(false);
    r.set_output_channels(8);
    for _ in 0..200 {
        r.step();
    }
    let info = allocation_counter::measure(|| {
        for _ in 0..200 {
            r.step();
        }
    });
    assert_eq!(info.count_total, 0, "stepping the graph allocated");
    assert!(r.last_bus().iter().any(|s| *s != 0.0));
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
fn a_device_buffer_larger_than_the_latency_is_kept_fed() {
    // Before the clock learned the device's buffer size, a device asking for 1024 frames a
    // callback found only the configured two blocks queued and ran dry on every callback.
    let (doc, _) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    let frames = 1024;
    let mut buf = vec![0.0f32; frames * clock.config().channels];
    let period = Duration::from_secs_f64(frames as f64 / f64::from(clock.sample_rate()));
    for _ in 0..4 {
        side.fill(&mut buf);
        std::thread::sleep(period);
    }
    let warm = clock.stats().snapshot().xruns;
    let callbacks = 24;
    for _ in 0..callbacks {
        side.fill(&mut buf);
        std::thread::sleep(period);
    }
    let dry = clock.stats().snapshot().xruns - warm;
    assert!(dry * 4 < callbacks, "{dry} of {callbacks} callbacks ran dry once the buffer size was known");
    assert!(clock.latency_frames() >= frames, "the reported latency covers the device's buffer");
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
fn an_edit_swaps_in_prebuilt_and_hands_its_leftovers_back() {
    let (doc, _) = tone();
    let (clock, mut side, _) = AudioClock::spawn(&doc, ClockConfig::default()).unwrap();
    assert!(play_until(&mut side, 5.0, |b| b.iter().any(|s| s.abs() > 0.1)));
    let mut edited = doc.clone();
    add(&mut edited, "audio.noise", &[]);
    assert!(clock.update(&edited));
    let mut freed = 0;
    let swapped = play_until(&mut side, 5.0, |_| {
        freed += clock.collect_garbage();
        clock.info().swaps >= 1 && freed >= 1
    });
    assert!(swapped, "the edit was swapped in and the old document came back to be freed");
    // the oscillator kept running through the edit
    assert!(play_until(&mut side, 5.0, |b| b.iter().any(|s| s.abs() > 0.1)));
    assert!(clock.info().max_swap_us >= clock.info().last_swap_us);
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

// --- MIDI ports, without a device: the tests act as the MIDI system ---

use weavecraft_nodes::proto::midi::{Message, MidiMsg};
use weavecraft_rt_io::{MidiIn, MidiOut, midi_queue};

/// MIDI In into the Poly Synth into the audio output.
fn keyboard_synth() -> Document {
    let mut d = Document::new("k");
    let input = add(&mut d, weavecraft_nodes::midi_io::MIDI_INPUT, &[]);
    let synth = add(&mut d, "midi.synth", &[("gain", 0.8)]);
    let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
    d.graph.connect(Edge { from: Socket { node: input, port: 0 }, to: Socket { node: synth, port: 0 } }).unwrap();
    d.graph.connect(Edge { from: Socket { node: synth, port: 0 }, to: Socket { node: out, port: 0 } }).unwrap();
    d
}

#[test]
fn the_midi_input_callback_never_allocates_and_bounds_a_flood() {
    let (mut input, mut feed) = MidiIn::detached("test");
    let mut engine = input.engine_queue().unwrap();
    // The first call picks up the engine queue; after it nothing may allocate.
    feed.feed(&[0x90, 60, 100]);
    let mut flood = Vec::new();
    for k in 0..20_000u32 {
        flood.extend([0x90, (k % 128) as u8, 1 + (k % 126) as u8]);
    }
    let hostile: Vec<u8> = (0..4096u32).map(|k| (k.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let info = allocation_counter::measure(|| {
        feed.feed(&[0xB0, 1, 64, 0xF8, 0xE0, 0, 0x40]);
        feed.feed(&flood);
        feed.feed(&hostile);
        feed.feed(&[0xF0, 1, 2, 3]);
    });
    assert_eq!(info.count_total, 0, "the MIDI callback allocated");
    let mut got = Vec::new();
    input.read(&mut got);
    assert!(got.len() <= weavecraft_rt_io::MIDI_QUEUE);
    assert_eq!(got.first().and_then(MidiMsg::message), Some(Message::NoteOn { channel: 0, key: 60, velocity: 100 }));
    assert!(input.stats().dropped() > 0, "what did not fit is counted");
    assert!(engine.pop().is_some(), "the engine's queue is filled too");
}

#[test]
fn a_key_on_the_midi_queue_sounds_from_the_audio_clock() {
    let (clock, mut side, _) = AudioClock::spawn(&keyboard_synth(), ClockConfig::default()).unwrap();
    assert!(!play_until(&mut side, 0.1, |b| b.iter().any(|s| s.abs() > 0.01)), "silent before a key");
    let (mut keys, queue) = midi_queue(64);
    assert!(clock.set_midi_input(Some(queue)));
    assert!(keys.send(MidiMsg::note_on(0, 57, 127)));
    assert!(play_until(&mut side, 5.0, |b| b.iter().any(|s| s.abs() > 0.01)), "the key is heard from the clock's own runner");
}

#[test]
fn notes_from_the_audio_clock_reach_the_output_port_thread() {
    let mut d = Document::new("thru");
    let input = add(&mut d, weavecraft_nodes::midi_io::MIDI_INPUT, &[]);
    let output = add(&mut d, weavecraft_nodes::midi_io::MIDI_OUTPUT, &[("channel", 2.0)]);
    d.graph.connect(Edge { from: Socket { node: input, port: 0 }, to: Socket { node: output, port: 0 } }).unwrap();
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let seen = sent.clone();
    let port = MidiOut::with_sink("test out", move |bytes| {
        seen.lock().unwrap().push(bytes.to_vec());
        true
    })
    .unwrap();
    let (clock, mut side, _) = AudioClock::spawn(&d, ClockConfig::default()).unwrap();
    let (mut keys, queue) = midi_queue(64);
    clock.set_midi_input(Some(queue));
    clock.set_midi_output(port.queue());
    keys.send(MidiMsg::note_on(0, 62, 90));
    let arrived = play_until(&mut side, 5.0, |_| sent.lock().unwrap().iter().any(|b| b.as_slice() == [0x91, 62, 90]));
    assert!(arrived, "the note left on channel 2: {:?}", sent.lock().unwrap());
    assert!(port.stats().messages() > 0);
    drop(clock);
    drop(port);
    let all_off = sent.lock().unwrap().iter().filter(|b| b.len() == 3 && b[0] & 0xF0 == 0xB0 && b[1] == 123).count();
    assert_eq!(all_off, 16, "closing the port lets go on every channel");
}

#[test]
fn a_midi_port_that_does_not_exist_is_an_error_not_a_crash() {
    let ports = weavecraft_rt_io::midi_ports();
    assert!(!ports.has_input("no such MIDI port") && !ports.has_output("no such MIDI port"));
    assert!(MidiIn::open("no such MIDI port").is_err());
    assert!(MidiOut::open("no such MIDI port").is_err());
}

/// A real round trip through the operating system's MIDI system, when this machine has one:
/// a port of our own, opened again as an input. Skipped (and said so) without a sequencer.
#[cfg(all(target_os = "linux", not(feature = "no-midi")))]
#[test]
fn a_virtual_port_loops_back_through_the_sequencer_when_there_is_one() {
    let name = format!("WeaveCraft loop {}", std::process::id());
    let out = match MidiOut::open_virtual(&name) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skipped: no MIDI sequencer on this machine ({e})");
            return;
        }
    };
    let ports = weavecraft_rt_io::midi_ports();
    let Some(port) = ports.inputs.iter().find(|p| p.name.contains(&name)) else {
        eprintln!("skipped: the sequencer did not list the virtual port ({:?})", ports.inputs);
        return;
    };
    let mut input = match MidiIn::open(&port.name) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("skipped: the virtual port could not be opened as an input ({e})");
            return;
        }
    };
    let mut q = out.queue().unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    let mut got = Vec::new();
    while Instant::now() < until && got.is_empty() {
        q.send(MidiMsg::note_on(5, 61, 33));
        std::thread::sleep(Duration::from_millis(50));
        input.read(&mut got);
    }
    assert!(got.contains(&MidiMsg::note_on(5, 61, 33)), "looped back: {got:?}");
}

/// A build for a system with no MIDI library (FreeBSD, or the `no-midi` feature) lists no ports,
/// says why, and opens nothing; the parts that need no device still work.
#[cfg(feature = "no-midi")]
#[test]
fn without_a_midi_library_the_ports_say_so_and_nothing_opens() {
    let ports = weavecraft_rt_io::midi_ports();
    assert!(ports.inputs.is_empty() && ports.outputs.is_empty());
    assert!(ports.error.as_deref().is_some_and(|e| e.contains("no MIDI library")), "{:?}", ports.error);
    let e = MidiIn::open("any port").err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains("no MIDI library"), "{e}");
    assert!(MidiOut::open("any port").is_err());
    let (mut input, mut feed) = MidiIn::detached("test");
    feed.feed(&[0x90, 60, 100]);
    let mut got = Vec::new();
    assert_eq!(input.read(&mut got), 1);
}
