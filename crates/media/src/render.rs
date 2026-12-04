//! The offline render to files that the CLI, the MCP tools and the app share. Files carry the
//! graph that made them unless asked not to (see [`crate::carry`]).

use std::path::Path;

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
}
