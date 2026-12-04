//! `weavecraft-cli spectral …`: the Spectral workspace's clip tools without a window, for
//! scripts and agents. Audio files in (anything craft-audio decodes), WAV and JSON out.

use std::path::{Path, PathBuf};

use serde_json::json;
use weavecraft_nodes::spectral_models::Models;
use weavecraft_spectral::notes::{Notes, Op};
use weavecraft_spectral::separate::Preset;
use weavecraft_spectral::{align, assist, matching, midi, render, scales};

pub const USAGE: &str = "  weavecraft-cli spectral notes <in> [--ops edits.jsonl] [--json notes.json] [--midi out.mid] [--wav out.wav]
                                                 detect note objects; apply corrections and edits; write notes, MIDI and the render
  weavecraft-cli spectral separate <in> --preset song|drums|dialogue|harmonic_percussive --out <dir>
                                                 split into stems that sum back to the source (by the
                                                 AI model when installed, else signal processing)
  weavecraft-cli spectral isolate <in> --out <dialogue.wav> [--background b.wav] [--strength 0..1]
  weavecraft-cli spectral transcript <in> [--srt out.srt]
                                                 words with their times (needs the AI speech model)
  weavecraft-cli spectral diagnose <in>          the repair assistant's findings and proposed chain as JSON
  weavecraft-cli spectral declip <in> --out <out.wav>
  weavecraft-cli spectral inpaint <in> --from S --to S --out <out.wav>
  weavecraft-cli spectral align <guide> <dub> --out <out.wav> [--tightness 0..1]
  weavecraft-cli spectral double <in> --out <out.wav> [--amount 0..2]
  weavecraft-cli spectral eq-match <reference> <in> --out <out.wav> [--amount 0..1]
  weavecraft-cli spectral loudness <in> --target LUFS [--ceiling dBTP] --out <out.wav>
";

/// The most edit lines one ops file holds.
const MAX_OPS: usize = 100_000;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn num(args: &[String], name: &str, default: f64) -> Result<f64, String> {
    match flag(args, name) {
        Some(v) => v.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("{name} takes a number")),
        None => Ok(default),
    }
}

/// Reads an audio file as mono.
fn read(path: &Path) -> Result<(Vec<f32>, u32, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    let opts = craft_audio::DecodeOptions::default().with_max_samples(384_000 * 600 * 10);
    let (_, buf) = craft_audio::decode_with(&bytes, ext.as_deref(), &opts).map_err(|e| format!("{}: {e}", path.display()))?;
    let ch = buf.channels.len().max(1);
    let frames = buf.channels.iter().map(Vec::len).max().unwrap_or(0);
    let mono = (0..frames).map(|i| buf.channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / ch as f32).collect::<Vec<_>>();
    let sr = weavecraft_spectral::rate(buf.sample_rate);
    Ok((weavecraft_spectral::clip(&mono, sr), sr, ch))
}

fn write(path: &Path, x: &[f32], sr: u32) -> Result<(), String> {
    let bytes = craft_audio::pcm_export::write_wav(x, 1, sr, craft_audio::pcm_export::SampleFormat::Float32)?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn out(args: &[String]) -> Result<PathBuf, String> {
    flag(args, "--out").map(PathBuf::from).ok_or_else(|| "--out is needed".to_string())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let input = |i: usize| args.get(i).map(PathBuf::from).ok_or_else(|| USAGE.to_string());
    let never = || false;
    match args.first().map(String::as_str) {
        Some("notes") => {
            let (x, sr, _) = read(&input(1)?)?;
            let mut n = Notes::detect(&x, sr);
            if let Some(p) = flag(args, "--ops") {
                let text = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#')).take(MAX_OPS) {
                    let op: Op = serde_json::from_str(line).map_err(|e| format!("line {}: not a note op: {e}", i + 1))?;
                    n.apply(&op).map_err(|e| format!("line {}: {e}", i + 1))?;
                }
            }
            if let Some(p) = flag(args, "--json") {
                let s = serde_json::to_vec(&n).map_err(|e| e.to_string())?;
                craft_atomic::atomic_write(Path::new(&p), &s).map_err(|e| format!("{p}: {e}"))?;
            }
            if let Some(p) = flag(args, "--midi") {
                let bytes = midi::write_smf(&[("Notes", midi::from_notes(&n))], 120.0);
                craft_atomic::atomic_write(Path::new(&p), &bytes).map_err(|e| format!("{p}: {e}"))?;
            }
            if let Some(p) = flag(args, "--wav") {
                write(Path::new(&p), &render::render_notes(&x, &n), sr)?;
            }
            let key = scales::detect_key(&n).map(|k| json!({"root": k.root, "minor": k.minor}));
            let list: Vec<_> = n
                .notes
                .iter()
                .map(|m| json!({"id": m.id, "start": m.start as f64 / n.fps(), "end": m.end as f64 / n.fps(), "pitch": m.pitch, "vibrato_hz": m.vibrato_rate, "vibrato_depth": m.vibrato_depth, "drift": m.drift, "level_db": m.level, "sibilants": m.sibilants.len(), "active": m.active}))
                .collect();
            println!("{}", json!({"notes": list, "key": key}));
            Ok(())
        }
        Some("separate") => {
            let (x, sr, _) = read(&input(1)?)?;
            let id = flag(args, "--preset").unwrap_or_else(|| "song".into());
            let preset = Preset::from_id(&id).ok_or_else(|| format!("no preset {id}"))?;
            let dir = out(args)?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let stems = Models::installed().separate(&x, sr, preset, &never)?;
            for s in &stems.stems {
                write(&dir.join(format!("{}.wav", s.id)), &s.samples, sr)?;
            }
            println!("{}", json!({"stems": stems.stems.iter().map(|s| &s.id).collect::<Vec<_>>(), "method": stems.method, "residual": stems.residual(&x)}));
            Ok(())
        }
        Some("isolate") => {
            let (x, sr, _) = read(&input(1)?)?;
            let i = Models::installed().isolate(&x, sr, num(args, "--strength", 1.0)? as f32, &never)?;
            write(&out(args)?, &i.dialogue, sr)?;
            if let Some(p) = flag(args, "--background") {
                write(Path::new(&p), &i.background, sr)?;
            }
            println!("{}", json!({"method": i.model.unwrap_or("dsp")}));
            Ok(())
        }
        Some("transcript") => {
            let (x, sr, _) = read(&input(1)?)?;
            let t = Models::installed().transcribe(&x, sr, &never)?;
            if let Some(p) = flag(args, "--srt") {
                craft_atomic::atomic_write(Path::new(&p), t.to_srt(8).as_bytes()).map_err(|e| format!("{p}: {e}"))?;
            }
            println!("{}", json!({"words": t.words}));
            Ok(())
        }
        Some("diagnose") => {
            let (x, sr, _) = read(&input(1)?)?;
            let f = assist::diagnose(&x, sr);
            println!("{}", json!({"findings": f, "chain": assist::chain(&f)}));
            Ok(())
        }
        Some("declip") => {
            let (x, sr, _) = read(&input(1)?)?;
            write(&out(args)?, &assist::declip(&x), sr)
        }
        Some("inpaint") => {
            let (x, sr, _) = read(&input(1)?)?;
            let at = |s: f64| (s.max(0.0) * f64::from(sr)) as usize;
            let y = Models::installed().inpaint(&x, sr, (at(num(args, "--from", 0.0)?), at(num(args, "--to", 0.0)?)), &never)?;
            write(&out(args)?, &y, sr)
        }
        Some("align") => {
            let (g, sr, _) = read(&input(1)?)?;
            let (d, _, _) = read(&input(2)?)?;
            let opts = align::Options { tightness: num(args, "--tightness", 1.0)?, ..align::Options::default() };
            write(&out(args)?, &align::align(&g, &d, sr, &opts), sr)
        }
        Some("double") => {
            let (x, sr, _) = read(&input(1)?)?;
            write(&out(args)?, &align::double(&x, sr, num(args, "--amount", 1.0)?, 1), sr)
        }
        Some("eq-match") => {
            let (r, sr, _) = read(&input(1)?)?;
            let (t, _, _) = read(&input(2)?)?;
            write(&out(args)?, &matching::eq_match(&r, &t, sr, num(args, "--amount", 1.0)?), sr)
        }
        Some("loudness") => {
            let (x, sr, _) = read(&input(1)?)?;
            let mut ch = vec![x];
            let r = matching::optimise(&mut ch, sr, matching::Layout::Mono, num(args, "--target", -23.0)?, num(args, "--ceiling", -1.0)?)?;
            write(&out(args)?, ch.first().map(Vec::as_slice).unwrap_or_default(), sr)?;
            println!("{}", json!(r));
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_round_trip_a_wav_and_refuse_bad_input() {
        let dir = std::env::temp_dir().join(format!("weave-spectral-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.wav");
        let x: Vec<f32> = (0..48_000).map(|k| 0.4 * (std::f32::consts::TAU * 220.0 * k as f32 / 48_000.0).sin()).collect();
        write(&src, &x, 48_000).unwrap();
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let a = src.display().to_string();
        let o = dir.join("o.wav").display().to_string();
        let d = dir.join("stems").display().to_string();
        run(&s(&["notes", &a, "--wav", &o])).unwrap();
        run(&s(&["separate", &a, "--preset", "harmonic_percussive", "--out", &d])).unwrap();
        assert!(dir.join("stems/harmonic.wav").exists());
        run(&s(&["isolate", &a, "--out", &o])).unwrap();
        run(&s(&["diagnose", &a])).unwrap();
        run(&s(&["loudness", &a, "--target", "-16", "--out", &o])).unwrap();
        assert!(run(&s(&["separate", &a, "--preset", "nope", "--out", &d])).is_err());
        assert!(run(&s(&["notes", "/nonexistent.wav"])).is_err());
        assert!(run(&s(&["inpaint", &a, "--from", "nan", "--out", &o])).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
