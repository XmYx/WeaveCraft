//! Live audio from the command line: list devices, run a document on them, and measure what every
//! audio node costs on live input.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use weavecraft_core::{Clock, DataKind};
use weavecraft_engine::Session;
use weavecraft_graph::{Document, Edge, Socket};
use weavecraft_rt_io::{AudioClock, ClockConfig};
use weavecraft_sched::Runner;

use crate::flag;

/// The longest live run, in seconds.
const MAX_LIVE_SECONDS: f64 = 24.0 * 3600.0;

/// `devices`: every audio device as JSON; `devices --midi`: the MIDI input and output ports.
pub fn devices(args: &[String]) -> serde_json::Value {
    if args.iter().any(|a| a == "--midi") {
        let p = weavecraft_rt_io::midi_ports();
        let list = |ports: &[weavecraft_rt_io::MidiPort]| ports.iter().map(|p| json!({"id": p.id, "name": p.name})).collect::<Vec<_>>();
        return json!({"inputs": list(&p.inputs), "outputs": list(&p.outputs), "error": p.error});
    }
    let list: Vec<_> = weavecraft_rt_io::devices()
        .into_iter()
        .map(|d| json!({"id": d.id, "name": d.name, "inputs": d.inputs, "outputs": d.outputs, "default_input": d.default_input, "default_output": d.default_output, "rates": d.rates}))
        .collect();
    json!(list)
}

/// `cameras [--modes]`: every camera as JSON, with the modes each offers when asked (which
/// opens each camera briefly).
pub fn cameras(args: &[String]) -> serde_json::Value {
    let modes = args.iter().any(|a| a == "--modes");
    let list: Vec<_> = weavecraft_rt_io::cameras()
        .into_iter()
        .map(|c| {
            let m = if modes {
                match weavecraft_rt_io::camera_modes(&c.id) {
                    Ok(ms) => {
                        json!(ms.iter().map(|m| json!({"width": m.width, "height": m.height, "fps": m.fps, "format": m.format.label()})).collect::<Vec<_>>())
                    }
                    Err(e) => json!({"error": e.to_string()}),
                }
            } else {
                serde_json::Value::Null
            };
            json!({"id": c.id, "name": c.name, "modes": m})
        })
        .collect();
    json!(list)
}

fn num(args: &[String], name: &str) -> Result<Option<f64>, String> {
    flag(args, name).map(|v| v.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).ok_or_else(|| format!("{name} takes a number"))).transpose()
}

/// `live <file> [--seconds S] [--output DEV] [--input DEV] [--inputs N] [--outputs N] [--buffer N] [--latency-blocks N]
/// [--midi-in PORT] [--midi-out PORT]`: plays the document on the audio devices, feeding its live
/// input nodes and, with MIDI ports named, its MIDI In and MIDI Out nodes, and prints one JSON
/// status line a second. Returns the exit code: 0, or 4 when the device ran dry (xruns).
pub fn run(file: &Path, args: &[String]) -> Result<u8, String> {
    let session = Session::open(file).map_err(|e| e.to_string())?;
    let doc = session.document();
    let seconds = num(args, "--seconds")?.unwrap_or(10.0).min(MAX_LIVE_SECONDS);
    let inputs = num(args, "--inputs")?.map_or(if has_live_input(doc) { 2 } else { 0 }, |v| v as usize);
    let buffer = num(args, "--buffer")?.map(|v| v as u32);
    let outputs = num(args, "--outputs")?.map_or(2, |v| (v as usize).clamp(1, 64));
    let config = ClockConfig {
        input_channels: inputs,
        channels: outputs,
        latency_blocks: num(args, "--latency-blocks")?.map_or(2, |v| v as usize),
        ..ClockConfig::default()
    };
    let (clock, out_side, in_side) = AudioClock::spawn(doc, config).map_err(|e| e.to_string())?;
    let rate = clock.sample_rate();
    let channels = clock.config().channels as u16;
    let output = weavecraft_rt_io::open_output(flag(args, "--output").as_deref(), rate, channels, buffer, out_side).map_err(|e| e.to_string())?;
    let input = match in_side {
        Some(side) => Some(
            weavecraft_rt_io::open_input(flag(args, "--input").as_deref(), rate, clock.config().input_channels as u16, buffer, side)
                .map_err(|e| e.to_string())?,
        ),
        None => None,
    };
    let midi_in = flag(args, "--midi-in").map(|p| weavecraft_rt_io::MidiIn::open(&p)).transpose().map_err(|e| e.to_string())?;
    let midi_out = flag(args, "--midi-out").map(|p| weavecraft_rt_io::MidiOut::open(&p)).transpose().map_err(|e| e.to_string())?;
    if midi_in.is_some() {
        clock.set_midi_input(midi_in.as_ref().and_then(weavecraft_rt_io::MidiIn::engine_queue));
    }
    if midi_out.is_some() {
        clock.set_midi_output(midi_out.as_ref().and_then(weavecraft_rt_io::MidiOut::queue));
    }
    let device_frames = output.info().buffer_frames.unwrap_or(0) + input.as_ref().and_then(|i| i.info().buffer_frames).unwrap_or(0);
    let latency_ms = (clock.latency_frames() as f64 + f64::from(device_frames)) * 1000.0 / f64::from(rate.max(1));
    println!(
        "{}",
        json!({"output": output.info().device, "input": input.as_ref().map(|i| i.info().device.clone()), "sample_rate": rate, "latency_ms": latency_ms,
            "midi_in": midi_in.as_ref().map(|m| m.name().to_string()), "midi_out": midi_out.as_ref().map(|m| m.name().to_string())})
    );
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < seconds {
        let left = (seconds - started.elapsed().as_secs_f64()).max(0.0);
        std::thread::sleep(Duration::from_secs_f64(left.min(1.0)));
        let s = clock.stats().snapshot();
        // the clock queues more once the device shows its buffer is larger than the latency
        let latency_ms = (clock.latency_frames() as f64 + f64::from(device_frames)) * 1000.0 / f64::from(rate.max(1));
        println!(
            "{}",
            json!({"t": started.elapsed().as_secs_f64(), "latency_ms": latency_ms, "xruns": s.xruns, "overruns": s.overruns, "late_blocks": s.late_blocks, "load": s.load, "peak_in": s.peak_in, "peak_out": s.peak_out, "lost": s.lost,
                "midi_in": midi_in.as_ref().map(|m| m.stats().messages()), "midi_out": midi_out.as_ref().map(|m| m.stats().messages())})
        );
        if s.lost {
            return Err("the audio device went away".into());
        }
    }
    Ok(if clock.stats().snapshot().xruns > 0 { 4 } else { 0 })
}

fn has_live_input(doc: &Document) -> bool {
    doc.graph.nodes().any(|n| n.kind == weavecraft_nodes::live::AUDIO_INPUT)
}

/// `live-bench [--block N] [--seconds S]`: runs every audio-clock node that takes audio on live
/// input (noise) into the output and reports its cost per block against the block's time, as
/// JSON. A node is within budget when its slowest block stays under the block's time.
pub fn bench(args: &[String]) -> Result<u8, String> {
    let block = num(args, "--block")?.map_or(weavecraft_sched::DEFAULT_BLOCK, |v| v as usize).clamp(16, 4096);
    let seconds = num(args, "--seconds")?.unwrap_or(2.0).clamp(0.1, 60.0);
    let mut rows = Vec::new();
    let mut over = 0;
    for def in weavecraft_nodes::registry() {
        if def.clock != Clock::Audio || def.kind == weavecraft_nodes::live::AUDIO_INPUT || def.inputs.first().map(|i| i.1) != Some(DataKind::Audio) {
            continue;
        }
        let Some(doc) = bench_doc(def) else { continue };
        let mut r = Runner::new(&doc, block);
        r.set_capture(false);
        let budget_us = block as f64 / f64::from(r.sample_rate().max(1)) * 1e6;
        let blocks = (seconds * f64::from(r.sample_rate()) / block as f64).ceil() as usize;
        let mut noise = 0x2545_f491_4f6c_dd1du64;
        let mut input = vec![0.0f32; block * 2];
        let (mut total, mut peak) = (0.0f64, 0.0f64);
        for _ in 0..blocks {
            for s in input.iter_mut() {
                noise ^= noise << 13;
                noise ^= noise >> 7;
                noise ^= noise << 17;
                *s = (noise >> 40) as f32 / (1u64 << 24) as f32 * 0.5 - 0.25;
            }
            r.set_live_input(&input, 2);
            let t = Instant::now();
            r.step();
            let us = t.elapsed().as_secs_f64() * 1e6;
            total += us;
            peak = peak.max(us);
        }
        let avg = total / blocks.max(1) as f64;
        if peak > budget_us {
            over += 1;
        }
        rows.push(json!({"kind": def.kind, "avg_us": avg, "peak_us": peak, "budget_us": budget_us, "avg_load": avg / budget_us, "within": peak <= budget_us}));
    }
    println!("{}", json!({"block": block, "nodes": rows.len(), "over_budget": over, "rows": rows}));
    Ok(0)
}

/// Live input → `def` → audio out (when `def` gives audio).
fn bench_doc(def: &weavecraft_nodes::NodeDef) -> Option<Document> {
    let mut doc = Document::new("bench");
    let live = doc.graph.add_node(weavecraft_nodes::spec(weavecraft_nodes::live::AUDIO_INPUT, [0.0, 0.0])?).ok()?;
    let node = doc.graph.add_node(def.spec([200.0, 0.0])).ok()?;
    doc.graph.connect(Edge { from: Socket { node: live, port: 0 }, to: Socket { node, port: 0 } }).ok()?;
    if def.outputs.first().map(|o| o.1) == Some(DataKind::Audio) {
        let out = doc.graph.add_node(weavecraft_nodes::spec("audio.out", [400.0, 0.0])?).ok()?;
        doc.graph.connect(Edge { from: Socket { node, port: 0 }, to: Socket { node: out, port: 0 } }).ok()?;
    }
    Some(doc)
}
