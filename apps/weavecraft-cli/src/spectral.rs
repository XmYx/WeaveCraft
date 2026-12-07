//! `weavecraft-cli spectral …`: the Spectral workspace's clip tools without a window, for
//! scripts and agents. Audio files in (anything craft-audio decodes), WAV and JSON out.

use std::path::{Path, PathBuf};

use serde_json::json;
use weavecraft_nodes::analysis::module;
use weavecraft_nodes::analysis::select::Selection;
use weavecraft_nodes::chain;
use weavecraft_nodes::spectral_models::Models;
use weavecraft_spectral::assist::Step;
use weavecraft_spectral::notes::{Notes, Op};
use weavecraft_spectral::separate::Preset;
use weavecraft_spectral::{align, assist, matching, midi, render, scales, tempo};

pub const USAGE: &str = "  weavecraft-cli spectral notes <in> [--ops edits.jsonl] [--json notes.json] [--midi out.mid] [--wav out.wav]
                                                 detect note objects; apply corrections and edits; write notes, MIDI and the render
  weavecraft-cli spectral separate <in> --preset song|drums|dialogue|harmonic_percussive --out <dir> [--mix mix.wav [--mute id,id]]
                                                 split into stems that sum back to the source (by the
                                                 AI model when installed, else signal processing); --mix
                                                 also writes their mix without the muted stems
  weavecraft-cli spectral module <in> --module <id> [--set key=value]... [--from S --to S] [--low HZ --high HZ] [--reference REF.wav]
                                 [--fade-in S] [--fade-out S] --out <out.wav> [--result r.wav] [--removed d.wav]
                                                 the Modules pane headless: run a module on a time selection
                                                 (the whole file by default), write the file with the edit
                                                 applied, the selection's result and what the module removed
  weavecraft-cli spectral isolate <in> --out <dialogue.wav> [--background b.wav] [--strength 0..1]
  weavecraft-cli spectral transcript <in> [--srt out.srt]
                                                 words with their times (needs the AI speech model)
  weavecraft-cli spectral words <transcript.srt|labels.txt> <phrase> [--audio <in> --out <cut.wav>] [--pad S]
                                                 find a phrase in a subtitle or word-timing file; cut the
                                                 audio it covers out of the recording
  weavecraft-cli spectral diagnose <in>         the repair assistant's findings and proposed chain as JSON
  weavecraft-cli spectral declip <in> --out <out.wav>
  weavecraft-cli spectral inpaint <in> --from S --to S --out <out.wav>
  weavecraft-cli spectral align <guide> <dub> --out <out.wav> [--tightness 0..1]
  weavecraft-cli spectral double <in> --out <out.wav> [--amount 0..2]
  weavecraft-cli spectral eq-match <reference> <in> --out <out.wav> [--amount 0..1]
  weavecraft-cli spectral loudness <in> --target LUFS [--ceiling dBTP] --out <out.wav>
  weavecraft-cli spectral batch <in or folder>... --out <dir> (--chain chain.json | --auto)
                                                 run one repair chain (or each file's own proposed chain)
                                                 over many files; a JSON line per file; exit 1 if any failed
  weavecraft-cli spectral tempo <in> [--ops edits.jsonl] [--json map.json]
                                                 the tempo and beats of a free-time recording, with corrections
";

/// The most files one batch takes.
const MAX_BATCH: usize = 10_000;
/// The extensions a batch picks from a folder.
const AUDIO_EXT: [&str; 7] = ["wav", "flac", "mp3", "ogg", "aif", "aiff", "m4a"];

/// The files a batch names: files as given, folders by their audio files (not recursive).
fn batch_inputs(args: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut k = 1;
    while let Some(a) = args.get(k) {
        if a.starts_with("--") {
            k += 2; // every batch option takes a value except --auto
            if a == "--auto" {
                k -= 1;
            }
            continue;
        }
        let p = PathBuf::from(a);
        if p.is_dir() {
            let mut found: Vec<PathBuf> = std::fs::read_dir(&p)
                .map_err(|e| format!("{}: {e}", p.display()))?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|f| f.is_file() && f.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXT.contains(&e.to_lowercase().as_str())))
                .take(MAX_BATCH)
                .collect();
            found.sort();
            files.extend(found);
        } else {
            files.push(p);
        }
        if files.len() > MAX_BATCH {
            return Err(format!("a batch takes at most {MAX_BATCH} files"));
        }
        k += 1;
    }
    if files.is_empty() {
        return Err("name the files or folders to process".into());
    }
    Ok(files)
}

/// One file of a batch through `fixed`, or through its own proposed chain.
fn batch_one(f: &Path, fixed: Option<&[Step]>, dir: &Path) -> Result<(PathBuf, Vec<Step>), String> {
    let (x, sr, _) = read(f)?;
    let steps = match fixed {
        Some(s) => s.to_vec(),
        None => assist::chain(&assist::diagnose(&x, sr)),
    };
    let y = chain::run(&x, sr, &steps)?;
    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    let dest = dir.join(format!("{stem}.wav"));
    write(&dest, &y, sr)?;
    Ok((dest, steps))
}

/// `spectral batch`: every file through the chain; `Err` names how many failed.
fn batch(args: &[String]) -> Result<(), String> {
    let files = batch_inputs(args)?;
    let dir = out(args)?;
    let auto = args.iter().any(|a| a == "--auto");
    let fixed: Option<Vec<Step>> = match flag(args, "--chain") {
        Some(p) => {
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
            let steps: Vec<Step> = serde_json::from_str(&text).map_err(|e| format!("{p}: not a chain (a JSON list of {{node, params}}): {e}"))?;
            chain::check(&steps)?;
            Some(steps)
        }
        None if auto => None,
        None => return Err("give --chain chain.json or --auto".into()),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut failed = 0;
    for f in &files {
        match batch_one(f, fixed.as_deref(), &dir) {
            Ok((dest, steps)) => println!("{}", json!({"file": f, "out": dest, "steps": steps.iter().map(|s| &s.node).collect::<Vec<_>>()})),
            Err(e) => {
                failed += 1;
                println!("{}", json!({"file": f, "error": e}));
            }
        }
    }
    if failed > 0 { Err(format!("{failed} of {} files failed", files.len())) } else { Ok(()) }
}

/// The most `--set` values one module run takes.
const MAX_SETS: usize = 64;

/// `spectral module`: one edit module on a time selection of a file, as the Modules pane does it.
fn module_edit(args: &[String], input: &Path) -> Result<(), String> {
    let (x, sr, _) = read(input)?;
    let id = flag(args, "--module").unwrap_or_else(|| "gain".into());
    let def =
        module::module(&id).ok_or_else(|| format!("no module {id}; one of {}", module::all().iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", ")))?;
    let mut values = module::defaults(def);
    for pair in args.windows(2).filter(|w| w[0] == "--set").map(|w| &w[1]).take(MAX_SETS) {
        let (key, value) = pair.split_once('=').ok_or_else(|| format!("--set takes key=value, not {pair}"))?;
        let p =
            def.params.iter().find(|p| p.key == key.trim()).ok_or_else(|| {
                format!("{} has no setting {key}; it has {}", def.id, def.params.iter().map(|p| p.key.as_str()).collect::<Vec<_>>().join(", "))
            })?;
        let v = value.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("{key} takes a number"))?;
        values.insert(p.key.to_string(), v.clamp(p.min, p.max));
    }
    let rate = f64::from(sr);
    let duration = x.len() as f64 / rate;
    let band = flag(args, "--low").is_some() || flag(args, "--high").is_some();
    let mut sel = Selection::new(num(args, "--from", 0.0)?, num(args, "--to", duration)?, num(args, "--low", 0.0)?, num(args, "--high", rate / 2.0)?);
    sel.fade_in = num(args, "--fade-in", 0.0)?;
    sel.fade_out = num(args, "--fade-out", 0.0)?;
    let sel = sel.sanitised(duration, rate / 2.0);
    let reference = match flag(args, "--reference") {
        Some(p) => Some(read(Path::new(&p))?.0),
        None => None,
    };
    let e = module::edit_with(&def.id, &values, &x, rate, &sel, reference.as_deref(), band)?;
    if let Some(p) = flag(args, "--result") {
        write(Path::new(&p), &e.replacement, sr)?;
    }
    if let Some(p) = flag(args, "--removed") {
        write(Path::new(&p), &e.removed, sr)?;
    }
    let dest = out(args)?;
    let mut y = x;
    module::splice(&mut y, &e);
    write(&dest, &y, sr)?;
    println!(
        "{}",
        json!({"module": def.id, "from": sel.start, "to": sel.end, "regions": e.regions, "gain_db": e.gain_db, "seconds_before": duration, "seconds_after": y.len() as f64 / rate})
    );
    Ok(())
}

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
            if let Some(p) = flag(args, "--mix") {
                let muted = flag(args, "--mute").unwrap_or_default();
                let mute: Vec<bool> = stems.stems.iter().map(|s| muted.split(',').any(|m| m.trim() == s.id)).collect();
                write(Path::new(&p), &stems.mix(&mute, &[]), sr)?;
            }
            println!("{}", json!({"stems": stems.stems.iter().map(|s| &s.id).collect::<Vec<_>>(), "method": stems.method, "residual": stems.residual(&x)}));
            Ok(())
        }
        Some("module") => module_edit(args, &input(1)?),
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
        Some("words") => {
            // a transcript from a subtitle or word-timing file: find a phrase, cut what it covers
            let p = input(1)?;
            let text = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            if text.len() > 64 << 20 {
                return Err(format!("{}: too large for a transcript", p.display()));
            }
            let t =
                weavecraft_spectral::transcript::Transcript::from_timed_text(&String::from_utf8_lossy(&text)).map_err(|e| format!("{}: {e}", p.display()))?;
            let query = args.get(2).filter(|q| !q.starts_with("--")).ok_or("words needs a phrase to find")?;
            let found = t.search(query);
            let said = |a: usize, b: usize| t.words.get(a..=b).map(|w| w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let texts: Vec<String> = found.iter().map(|(a, b)| said(*a, *b)).collect();
            let hits: Vec<(f64, f64)> = found.iter().filter_map(|(a, b)| t.span(*a, *b)).collect();
            if let (Some(audio), Some(out)) = (flag(args, "--audio"), flag(args, "--out")) {
                let (x, sr, _) = read(Path::new(&audio))?;
                let pad = num(args, "--pad", 0.05)?.clamp(0.0, 5.0);
                let at = |s: f64| ((s.max(0.0) * f64::from(sr)) as usize).min(x.len());
                let mut cut = Vec::new();
                for (a, b) in &hits {
                    cut.extend_from_slice(x.get(at(a - pad)..at(b + pad)).unwrap_or_default());
                }
                write(Path::new(&out), &cut, sr)?;
            }
            println!(
                "{}",
                json!({"words": t.words.len(), "hits": hits.iter().zip(&texts).map(|((a, b), text)| json!({"start": a, "end": b, "text": text})).collect::<Vec<_>>()})
            );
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
        Some("batch") => batch(args),
        Some("tempo") => {
            let (x, sr, _) = read(&input(1)?)?;
            let mut map = tempo::detect(&x, sr);
            if let Some(p) = flag(args, "--ops") {
                let text = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#')).take(MAX_OPS) {
                    let op: tempo::TempoOp = serde_json::from_str(line).map_err(|e| format!("line {}: not a tempo edit: {e}", i + 1))?;
                    map.apply(&op).map_err(|e| format!("line {}: {e}", i + 1))?;
                }
            }
            if let Some(p) = flag(args, "--json") {
                let s = serde_json::to_vec(&map).map_err(|e| e.to_string())?;
                craft_atomic::atomic_write(Path::new(&p), &s).map_err(|e| format!("{p}: {e}"))?;
            }
            println!("{}", json!({"bpm": map.bpm, "beats": map.beats.len(), "first": map.beats.first(), "last": map.beats.last()}));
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
        run(&s(&["tempo", &a])).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_module_edits_a_selection_headless_and_writes_the_result_and_what_it_removed() {
        let dir = std::env::temp_dir().join(format!("weave-spectral-module-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.wav");
        let x: Vec<f32> = (0..48_000).map(|k| 0.4 * (std::f32::consts::TAU * 220.0 * k as f32 / 48_000.0).sin()).collect();
        write(&src, &x, 48_000).unwrap();
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let p = |n: &str| dir.join(n).display().to_string();
        let a = src.display().to_string();
        let args = s(&[
            "module",
            &a,
            "--module",
            "gain",
            "--set",
            "gain=-12",
            "--from",
            "0.25",
            "--to",
            "0.75",
            "--out",
            &p("o.wav"),
            "--result",
            &p("r.wav"),
            "--removed",
            &p("d.wav"),
        ]);
        run(&args).unwrap();
        let (y, sr, _) = read(&dir.join("o.wav")).unwrap();
        assert_eq!((sr, y.len()), (48_000, x.len()), "same rate and length");
        assert!((y[100] - x[100]).abs() < 1e-6 && y[24_000].abs() < x[24_000].abs() * 0.5 + 1e-6, "only the selection changed");
        let (r, _, _) = read(&dir.join("r.wav")).unwrap();
        let (d, _, _) = read(&dir.join("d.wav")).unwrap();
        assert_eq!(r.len(), 24_000);
        assert!(r.iter().zip(&d).zip(&x[12_000..36_000]).all(|((r, d), x)| (r + d - x).abs() < 1e-5), "result + removed = the selection");
        assert!(run(&s(&["module", &a, "--module", "nope", "--out", &p("o.wav")])).is_err());
        assert!(run(&s(&["module", &a, "--set", "volume=1", "--out", &p("o.wav")])).is_err());
        assert!(run(&s(&["module", &a, "--set", "gain=nan", "--out", &p("o.wav")])).is_err());
        let stems = p("stems");
        run(&s(&["separate", &a, "--preset", "harmonic_percussive", "--out", &stems, "--mix", &p("mix.wav"), "--mute", "percussive"])).unwrap();
        let (h, _, _) = read(&dir.join("stems/harmonic.wav")).unwrap();
        let (m, _, _) = read(&dir.join("mix.wav")).unwrap();
        assert!(m.iter().zip(&h).all(|(m, h)| (m - h).abs() < 1e-6), "the muted stem is left out of the mix");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_batch_runs_one_chain_over_a_folder_and_names_its_failures() {
        let dir = std::env::temp_dir().join(format!("weave-spectral-batch-{}", std::process::id()));
        let input = dir.join("in");
        std::fs::create_dir_all(&input).unwrap();
        let x: Vec<f32> = (0..4800).map(|k| 0.4 * (std::f32::consts::TAU * 220.0 * k as f32 / 48_000.0).sin()).collect();
        write(&input.join("a.wav"), &x, 48_000).unwrap();
        write(&input.join("b.wav"), &x, 48_000).unwrap();
        std::fs::write(input.join("notes.txt"), "not audio").unwrap();
        let chain_file = dir.join("chain.json");
        std::fs::write(&chain_file, r#"[{"node":"audio.gain","params":[["gain",0.5]]}]"#).unwrap();
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let (i, o, c) = (input.display().to_string(), dir.join("out").display().to_string(), chain_file.display().to_string());
        run(&s(&["batch", &i, "--chain", &c, "--out", &o])).unwrap();
        let (y, _, _) = read(&dir.join("out/a.wav")).unwrap();
        assert!((y[1200] - x[1200] * 0.5).abs() < 1e-4, "the chain ran");
        assert!(dir.join("out/b.wav").exists() && !dir.join("out/notes.wav").exists());
        run(&s(&["batch", &i, "--auto", "--out", &o])).unwrap();
        // a broken file fails alone and is named; a bad chain is refused before any file
        std::fs::write(input.join("c.wav"), "junk").unwrap();
        assert!(run(&s(&["batch", &i, "--chain", &c, "--out", &o])).unwrap_err().contains("1 of 3"));
        std::fs::write(&chain_file, r#"[{"node":"audio.gain","params":[["volume",1]]}]"#).unwrap();
        assert!(run(&s(&["batch", &i, "--chain", &c, "--out", &o])).is_err());
        assert!(run(&s(&["batch", "--out", &o, "--auto"])).is_err(), "no inputs");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
