//! File tools: wide audio files with markers (`audio`) and the run queue of offline renders
//! (`queue`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::json;
use weavecraft_media::queue::{Job, Queue, Watched};
use weavecraft_media::wide_wav;

use crate::flag;

const AUDIO_USAGE: &str = "usage:
  weavecraft-cli audio info <file>
  weavecraft-cli audio mark <in> <out.wav> --at SECONDS[:NAME] [--at ...] [--bits 16|24|32|float]";

/// Every value given for a repeated flag.
fn flags(args: &[String], name: &str) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == name).map(|w| w[1].clone()).collect()
}

fn read_audio(path: &Path) -> Result<wide_wav::Wide, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    wide_wav::read(&bytes, ext.as_deref()).map_err(|e| format!("{}: {e}", path.display()))
}

fn markers_json(w: &wide_wav::Wide) -> serde_json::Value {
    json!(w.markers.iter().map(|m| json!({"seconds": m.frame as f64 / f64::from(w.sample_rate.max(1)), "frame": m.frame, "name": m.name})).collect::<Vec<_>>())
}

/// `weavecraft-cli audio …`
pub fn audio(args: &[String]) -> Result<u8, String> {
    let path = |i: usize| args.get(i).map(PathBuf::from).ok_or_else(|| AUDIO_USAGE.to_string());
    match args.get(1).map(String::as_str) {
        Some("info") => {
            let w = read_audio(&path(2)?)?;
            println!(
                "{}",
                json!({
                    "channels": w.channels,
                    "sample_rate": w.sample_rate,
                    "frames": w.frames(),
                    "seconds": w.frames() as f64 / f64::from(w.sample_rate.max(1)),
                    "markers": markers_json(&w),
                    "info": w.info,
                })
            );
            Ok(0)
        }
        Some("mark") => {
            let (src, out) = (path(2)?, path(3)?);
            let w = read_audio(&src)?;
            let mut markers = w.markers.clone();
            for at in flags(args, "--at") {
                markers.push(wide_wav::parse_marker(&at, w.sample_rate).ok_or_else(|| format!("`{at}` is not SECONDS or SECONDS:NAME"))?);
            }
            let bits = flag(args, "--bits").unwrap_or_else(|| "24".into());
            let format = wide_wav::format_named(&bits).ok_or("--bits takes 16, 24, 32 or float")?;
            let bytes = wide_wav::write(&w.samples, w.channels, w.sample_rate, format, &markers, None)?;
            craft_atomic::atomic_write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
            let back = read_audio(&out)?;
            println!(
                "{}",
                json!({"out": out.display().to_string(), "channels": back.channels, "sample_rate": back.sample_rate, "markers": markers_json(&back)})
            );
            Ok(0)
        }
        _ => Err(AUDIO_USAGE.into()),
    }
}

/// Sets `cancel` once `stop` exists; ends when `done` is set.
fn watch_stop_file(stop: PathBuf, cancel: Arc<AtomicBool>, done: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            if stop.exists() {
                cancel.store(true, Ordering::Relaxed);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// `weavecraft-cli queue <file.weave>... --dir D [--count N] [--seconds S] [--free-models]
/// [--watch] [--stop-file F]`
pub fn queue(args: &[String]) -> Result<u8, String> {
    let dir = flag(args, "--dir").map(PathBuf::from).ok_or("queue needs --dir <folder>")?;
    let num = |name: &str, default: f64| -> Result<f64, String> {
        flag(args, name).map_or(Ok(default), |v| v.parse::<f64>().map_err(|_| format!("{name} takes a number")))
    };
    let (count, seconds) = (num("--count", 1.0)?, num("--seconds", 4.0)?);
    let count = if count.is_finite() && count >= 0.0 { count as usize } else { 0 };
    let watch = args.iter().any(|a| a == "--watch");
    let stop = flag(args, "--stop-file").map(PathBuf::from);
    if watch && stop.is_none() {
        return Err("--watch needs --stop-file <file> to end".into());
    }
    let mut files = Vec::new();
    let mut rest = args.iter().skip(1);
    while let Some(a) = rest.next() {
        if a.starts_with("--") {
            if !matches!(a.as_str(), "--watch" | "--free-models") {
                rest.next();
            }
        } else {
            files.push(PathBuf::from(a));
        }
    }
    if files.is_empty() {
        return Err("queue needs at least one document".into());
    }
    let mut q = Queue::new();
    q.free_models = args.iter().any(|a| a == "--free-models");
    weavecraft_ai::runtime().set_offline(true);
    let done_flag = Arc::new(AtomicBool::new(false));
    if let Some(s) = &stop {
        watch_stop_file(s.clone(), q.cancel_flag(), Arc::clone(&done_flag));
    }
    let mut watched: Vec<Watched> = files.iter().map(|f| Watched::new(f)).collect();
    let mut cancelled = false;
    loop {
        for (w, f) in watched.iter_mut().zip(&files) {
            if let Some(doc) = w.changed() {
                let name = f.file_stem().map_or_else(|| "render".into(), |s| s.to_string_lossy().into_owned());
                q.push(Job { doc, name, seconds, count, dir: dir.clone() })?;
            } else if !watch && !f.exists() {
                return Err(format!("{}: cannot read the document", f.display()));
            }
        }
        if !watch && q.len() != files.len() {
            return Err("a document could not be read".into());
        }
        let done = q.run(|d| println!("{}", d.json()))?;
        cancelled |= done.iter().any(|d| d.cancelled);
        if !watch || cancelled || stop.as_ref().is_some_and(|s| s.exists()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    done_flag.store(true, Ordering::Relaxed);
    Ok(if cancelled { 3 } else { 0 })
}
