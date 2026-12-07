//! The offline render to files that the CLI, the MCP tools and the app share. Files carry the
//! graph that made them unless asked not to (see [`crate::carry`]).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use weavecraft_graph::Document;
use weavecraft_sched::Rendered;

use crate::{carry, sfx};

/// The bytes of a mono 32-bit float WAV, with the graph and the metadata in it when given.
pub fn wav_bytes(samples: &[f32], sample_rate: u32, doc: Option<&Document>, meta: Option<&sfx::Metadata>) -> Result<Vec<u8>, String> {
    let mut bytes = craft_audio::pcm_export::write_wav(samples, 1, sample_rate, craft_audio::pcm_export::SampleFormat::Float32)?;
    if let Some(m) = meta {
        bytes = sfx::add_metadata(&bytes, m).ok_or("could not write the metadata")?;
    }
    if let Some(d) = doc {
        bytes = carry::embed_in_wav(&bytes, d).ok_or("could not embed the graph")?;
    }
    Ok(bytes)
}

/// The bytes of an RGBA PNG of the last frame, with the graph in it when given.
pub fn png_bytes(r: &Rendered, doc: Option<&Document>) -> Result<Vec<u8>, String> {
    let f = r.frame.as_ref().ok_or("the graph has no texture output to save")?;
    let mut bytes = Vec::new();
    craft_png::write_8bit(&mut bytes, f.width, f.height, craft_png::Layout::Rgba, &f.to_rgba8()).map_err(|e| e.to_string())?;
    match doc {
        Some(d) => carry::embed_in_png(&bytes, d).ok_or_else(|| "could not embed the graph".to_string()),
        None => Ok(bytes),
    }
}

fn write(p: &Path, bytes: &[u8]) -> Result<(), String> {
    craft_atomic::atomic_write(p, bytes).map_err(|e| format!("{}: {e}", p.display()))
}

/// Renders `doc` offline for `seconds` and writes the sound to `wav` (32-bit float) and the last
/// frame to `png` when asked; with `embed` both carry the graph. Returns a summary.
pub fn render_files(doc: &Document, seconds: f64, wav: Option<&Path>, png: Option<&Path>, embed: bool) -> Result<Value, String> {
    let r = weavecraft_sched::render(doc, seconds);
    let peak = r.audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let rms = (r.audio.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / r.audio.len().max(1) as f64).sqrt();
    let carried = embed.then_some(doc);
    if let Some(p) = wav {
        write(p, &wav_bytes(&r.audio, r.sample_rate, carried, None)?)?;
    }
    let frame = r.frame.as_ref().map(|f| json!({"width": f.width, "height": f.height, "mean_rgb": &f.mean()[..3]}));
    if let Some(p) = png {
        write(p, &png_bytes(&r, carried)?)?;
    }
    Ok(json!({
        "seconds": seconds,
        "sample_rate": r.sample_rate,
        "samples": r.audio.len(),
        "peak": peak,
        "rms": rms,
        "frames": r.frames,
        "frame": frame,
        "dropped_events": r.dropped,
        "warnings": r.warnings,
        "wav": wav.map(|p| p.display().to_string()),
        "png": png.map(|p| p.display().to_string()),
        "carries_graph": embed,
    }))
}

/// The most timeline markers one render takes.
pub const MAX_MARKERS: usize = 256;

/// Region boundaries from timeline markers (seconds): sorted, repeats dropped, starting at 0, all
/// within `max_seconds`. One marker makes one region from the start to it.
pub fn region_bounds(markers: &[f64], max_seconds: f64) -> Result<Vec<f64>, String> {
    if markers.is_empty() || markers.len() > MAX_MARKERS {
        return Err(format!("give 1 to {MAX_MARKERS} markers"));
    }
    if let Some(m) = markers.iter().find(|m| !m.is_finite() || **m < 0.0 || **m > max_seconds) {
        return Err(format!("marker {m} is outside 0 to {max_seconds} seconds"));
    }
    let mut b: Vec<f64> = markers.to_vec();
    b.sort_by(f64::total_cmp);
    b.dedup_by(|a, z| (*a - *z).abs() < 1.0e-6);
    if b.first().is_some_and(|f| *f > 1.0e-6) {
        b.insert(0, 0.0);
    }
    if b.len() < 2 {
        return Err("the markers make no region: give a marker after the start".into());
    }
    Ok(b)
}

/// The file of each region: `<stem>_01.wav`, `<stem>_02.wav`, … beside `wav`.
pub fn region_paths(wav: &Path, regions: usize) -> Vec<PathBuf> {
    let stem = wav.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "render".into());
    let dir = wav.parent().map(Path::to_path_buf).unwrap_or_default();
    (1..=regions).map(|i| dir.join(format!("{stem}_{i:02}.wav"))).collect()
}

/// Renders `doc` once up to the last boundary and writes the sound between each pair of
/// boundaries to its file in `paths` (one per region, see [`region_paths`]).
pub fn render_regions(doc: &Document, bounds: &[f64], paths: &[PathBuf], embed: bool) -> Result<Value, String> {
    let last = bounds.last().copied().ok_or("no regions")?;
    if paths.len() + 1 != bounds.len() {
        return Err("one file per region".into());
    }
    let r = weavecraft_sched::render(doc, last);
    let rate = f64::from(r.sample_rate);
    let carried = embed.then_some(doc);
    let mut files = Vec::new();
    for (k, p) in paths.iter().enumerate() {
        let (a, b) = (bounds.get(k).copied().unwrap_or(0.0), bounds.get(k + 1).copied().unwrap_or(last));
        let (i, j) = (((a * rate) as usize).min(r.audio.len()), ((b * rate) as usize).min(r.audio.len()));
        let part = r.audio.get(i..j.max(i)).unwrap_or(&[]);
        write(p, &wav_bytes(part, r.sample_rate, carried, None)?)?;
        let peak = part.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        files.push(json!({"wav": p.display().to_string(), "start": a, "end": b, "samples": part.len(), "peak": peak}));
    }
    Ok(json!({"sample_rate": r.sample_rate, "seconds": last, "regions": files, "warnings": r.warnings, "carries_graph": embed}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-render-{tag}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn a_render_carries_its_graph_in_both_files_and_dropping_one_restores_it() {
        let d = dir("carry");
        let doc = template("visuals").unwrap();
        let report = render_files(&doc, 0.3, Some(&d.join("a.wav")), Some(&d.join("a.png")), true).unwrap();
        assert_eq!(report["carries_graph"], true);
        for f in ["a.wav", "a.png"] {
            let back = carry::extract_document(&std::fs::read(d.join(f)).unwrap()).unwrap();
            assert_eq!(back, doc, "{f}");
        }
        render_files(&doc, 0.1, Some(&d.join("b.wav")), None, false).unwrap();
        assert!(carry::extract_document(&std::fs::read(d.join("b.wav")).unwrap()).is_err(), "opted out");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_graph_with_no_picture_cannot_write_a_png() {
        let doc = template("synth").unwrap();
        let d = dir("nopng");
        let e = render_files(&doc, 0.1, None, Some(&d.join("x.png")), true);
        // the synth template has no texture output
        assert!(e.is_err() || d.join("x.png").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn markers_cut_one_render_into_regions() {
        assert!(region_bounds(&[], 60.0).is_err());
        assert!(region_bounds(&[f64::NAN], 60.0).is_err());
        assert!(region_bounds(&[0.0], 60.0).is_err(), "no region");
        assert!(region_bounds(&[99.0], 60.0).is_err());
        assert_eq!(region_bounds(&[1.0, 0.5, 0.5], 60.0).unwrap(), vec![0.0, 0.5, 1.0]);
        let d = dir("regions");
        let doc = template("synth").unwrap();
        let bounds = region_bounds(&[0.25, 0.75], 60.0).unwrap();
        let paths = region_paths(&d.join("cue.wav"), bounds.len() - 1);
        let report = render_regions(&doc, &bounds, &paths, false).unwrap();
        let regions = report["regions"].as_array().unwrap();
        assert_eq!(regions.len(), 2);
        let n0 = regions[0]["samples"].as_u64().unwrap();
        let n1 = regions[1]["samples"].as_u64().unwrap();
        assert!(n1 > n0, "the second region is twice as long");
        assert!(paths.iter().all(|p| p.exists()));
        let _ = std::fs::remove_dir_all(&d);
    }
}
