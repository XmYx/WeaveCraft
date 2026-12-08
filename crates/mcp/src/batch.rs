//! Headless batch tracking: run a document's tracking graph with no window, judge the result, write
//! the reports and the matte EXR, and say how it went with an exit code a script can branch on.
//!
//! Exit codes (also documented in `docs/batch-tracking.md`):
//!
//! | code | meaning |
//! |---|---|
//! | 0 | tracked; no more bad tracks than allowed |
//! | 1 | the file could not be read, an output could not be written, or the arguments were wrong |
//! | 3 | more bad tracks than `--max-bad` allows |
//! | 4 | nothing was tracked: no `track.errors` node, or it saw no tracks |
//! | 5 | the graph reported warnings and `--strict` was given |
//!
//! With several documents the exit code is the highest one any of them gave.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use craft_exr::decode::{Compression, SampleType, Window};
use craft_exr::write::{Channel, Part, RowSamples, write_scanlines};
use serde_json::{Value, json};
use weavecraft_graph::Document;
use weavecraft_nodes::{Image, matte};
use weavecraft_sched::Runner;

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILED: u8 = 1;
pub const EXIT_BAD_TRACKS: u8 = 3;
pub const EXIT_NOTHING_TRACKED: u8 = 4;
pub const EXIT_WARNINGS: u8 = 5;

/// The longest batch run per document, in seconds.
pub const MAX_BATCH_SECONDS: f64 = 3600.0;

/// What a batch run is asked to do.
#[derive(Clone, Debug)]
pub struct Options {
    pub seconds: f64,
    /// How many bad tracks are tolerated.
    pub max_bad: usize,
    /// Treat graph warnings as a failure.
    pub strict: bool,
    /// Where to write the matte layers, when the graph has a matte node.
    pub exr: Option<PathBuf>,
    /// Where to write the ST-map of the graph's first Lens Distortion node (plain R, G, B, A).
    pub stmap: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Options {
        Options { seconds: 4.0, max_bad: 0, strict: false, exr: None, stmap: None }
    }
}

/// How a run went.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub code: u8,
    pub summary: Value,
}

/// Writes `layers` (name, RGBA image) as one multi-layer EXR; the first image fixes the size and
/// layers of another size are left out. Returns how many layers were written.
pub fn write_layers_exr(path: &Path, layers: &[(&str, &Image)]) -> Result<usize, String> {
    let Some((_, first)) = layers.first() else { return Err("no matte layers to write".into()) };
    let (w, h) = (first.width, first.height);
    let kept: Vec<(&str, &Image)> = layers.iter().filter(|(_, i)| i.width == w && i.height == h).copied().collect();
    // channels in name order: every layer's A, B, G, R
    let mut names: Vec<String> = Vec::new();
    for (layer, _) in &kept {
        for c in ["A", "B", "G", "R"] {
            names.push(if layer.is_empty() { c.to_string() } else { format!("{layer}.{c}") });
        }
    }
    let channels: Vec<Channel<'_>> = names.iter().map(|n| Channel { name: n, sample: SampleType::F32 }).collect();
    let window = Window { x: 0, y: 0, width: w, height: h };
    let part = Part { name: None, data_window: window, channels: &channels, compression: Compression::Zip16 };
    let mut out = Cursor::new(Vec::new());
    write_scanlines(&mut out, window, &[part], |_, row, channel, mut samples| {
        let (layer, comp) = (channel / 4, channel % 4);
        // A, B, G, R -> pixel component 3, 2, 1, 0
        let c = 3 - comp;
        if let (Some((_, img)), RowSamples::F32(dst)) = (kept.get(layer), &mut samples) {
            let base = row * w as usize;
            for (x, d) in dst.iter_mut().enumerate() {
                *d = img.px.get(base + x).map_or(0.0, |p| if p[c].is_finite() { p[c] } else { 0.0 });
            }
        }
        Ok(samples.len())
    })
    .map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(path, &out.into_inner()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(kept.len())
}

/// Runs `doc` for `opts.seconds`, then reads the error browsers and matte layers it produced.
pub fn run(doc: &Document, label: &str, opts: &Options) -> Result<Outcome, String> {
    if !opts.seconds.is_finite() || opts.seconds <= 0.0 || opts.seconds > MAX_BATCH_SECONDS {
        return Err(format!("seconds must be above 0 and at most {MAX_BATCH_SECONDS}"));
    }
    let mut runner = Runner::new(doc, 512);
    runner.run_for(opts.seconds);
    let (mut seen, mut bad, mut browsers) = (0usize, 0usize, 0usize);
    let mut worst: Vec<Value> = Vec::new();
    for node in doc.graph.all_nodes().into_iter().filter(|n| n.kind == "track.errors") {
        browsers += 1;
        let Some(text) = runner.output(node.id, 1).and_then(|v| v.text()) else { continue };
        let Ok(report) = serde_json::from_str::<Value>(text) else { continue };
        for t in report["tracks"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            seen += 1;
            if t["bad"].as_bool().unwrap_or(false) {
                bad += 1;
                worst.push(json!({"node": node.id.0, "id": t["id"], "max": t["max"], "mean": t["mean"]}));
            }
        }
    }
    let mut exr = None;
    if let (Some(path), Some(node)) = (&opts.exr, doc.graph.all_nodes().into_iter().find(|n| n.kind == matte::KIND)) {
        let images: Vec<(&str, std::sync::Arc<Image>)> = (0..matte::LAYERS)
            .filter_map(|k| runner.output(node.id, k).and_then(|v| v.texture()).map(|t| (matte::NAMES.get(k).copied().unwrap_or("matte"), t.clone())))
            .collect();
        if images.is_empty() {
            return Err("the matte node has no connected layers to write".into());
        }
        let layers: Vec<(&str, &Image)> = images.iter().map(|(n, i)| (*n, i.as_ref())).collect();
        let n = write_layers_exr(path, &layers)?;
        exr = Some(json!({"path": path.display().to_string(), "layers": n}));
    } else if opts.exr.is_some() {
        return Err("--exr needs a Matte Layers node in the graph".into());
    }
    let mut stmap = None;
    if let Some(path) = &opts.stmap {
        let map = doc.graph.all_nodes().into_iter().find(|n| n.kind == "track.lens").and_then(|n| runner.output(n.id, 1)).and_then(|v| v.texture()).cloned();
        let Some(map) = map else { return Err("--stmap needs a Lens Distortion node with a frame wired in".into()) };
        write_layers_exr(path, &[("", map.as_ref())])?;
        stmap = Some(path.display().to_string());
    }
    let warnings = runner.warnings().to_vec();
    // what stopped a node (a model not downloaded, no engine for it) explains an empty run
    let problems: Vec<Value> = runner
        .problems()
        .iter()
        .map(|(id, p)| {
            let name = doc.graph.all_nodes().into_iter().find(|n| n.id == *id).map(|n| n.name.clone()).unwrap_or_default();
            json!({"node": id.0, "name": name, "error": p.error, "text": p.text})
        })
        .collect();
    let code = if browsers == 0 || seen == 0 {
        EXIT_NOTHING_TRACKED
    } else if bad > opts.max_bad {
        EXIT_BAD_TRACKS
    } else if opts.strict && !warnings.is_empty() {
        EXIT_WARNINGS
    } else {
        EXIT_OK
    };
    let summary = json!({
        "file": label,
        "seconds": opts.seconds,
        "frames": runner.frames(),
        "tracks": seen,
        "bad": bad,
        "worst": worst,
        "warnings": warnings,
        "problems": problems,
        "exr": exr,
        "stmap": stmap,
        "exit": code,
    });
    Ok(Outcome { code, summary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_graph::{Edge, Socket};

    fn add(doc: &mut Document, kind: &str, params: &[(&str, f64)]) -> weavecraft_graph::NodeId {
        let mut spec = weavecraft_nodes::spec(kind, [0.0, 0.0]).unwrap();
        for (k, v) in params {
            spec.params.insert((*k).into(), *v);
        }
        doc.graph.add_node(spec).unwrap()
    }

    fn wire(doc: &mut Document, a: weavecraft_graph::NodeId, ap: u16, b: weavecraft_graph::NodeId, bp: u16) {
        doc.graph.connect(Edge { from: Socket { node: a, port: ap }, to: Socket { node: b, port: bp } }).unwrap();
    }

    /// The tracker demo with an error browser on the follower's track.
    fn tracking_doc() -> Document {
        let mut d = weavecraft_nodes::demos::template("track").unwrap();
        let follow = d.graph.nodes().find(|n| n.kind == "track.follow").map(|n| n.id).unwrap();
        let err = add(&mut d, "track.errors", &[("limit", 400.0)]);
        wire(&mut d, follow, 0, err, 0);
        d
    }

    #[test]
    fn a_document_without_an_error_browser_tracks_nothing() {
        let r = run(&Document::new("empty"), "empty", &Options { seconds: 0.2, ..Options::default() }).unwrap();
        assert_eq!(r.code, EXIT_NOTHING_TRACKED);
    }

    #[test]
    fn a_tracked_document_exits_clean_and_reports() {
        let r = run(&tracking_doc(), "t.weave", &Options { seconds: 0.5, max_bad: 100, ..Options::default() }).unwrap();
        assert_eq!(r.code, EXIT_OK, "{}", r.summary);
        assert!(r.summary["tracks"].as_u64().unwrap_or(0) > 0, "{}", r.summary);
    }

    /// A stand-in for the face model: one face in the middle of whatever picture it is given;
    /// it keeps the red of the first pixel it saw (as bits), to check what it was handed.
    struct MiddleFace;

    static SEEN_RED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    impl weavecraft_ai::Runner for MiddleFace {
        fn card(&self) -> &'static weavecraft_ai::ModelCard {
            &weavecraft_ai::card::FACE_TRACKING
        }
        fn load(&self, _: &[PathBuf]) -> Result<Box<dyn weavecraft_ai::Loaded>, weavecraft_ai::AiError> {
            Ok(Box::new(MiddleFace))
        }
        fn needs_files(&self) -> bool {
            false
        }
    }

    impl weavecraft_ai::Loaded for MiddleFace {
        fn run(&mut self, request: &weavecraft_ai::Request, _: &weavecraft_ai::RunCx) -> Result<weavecraft_ai::Output, weavecraft_ai::AiError> {
            let p = request.picture().ok_or_else(|| weavecraft_ai::AiError::input("no picture"))?;
            SEEN_RED.store(p.rgba.first().map_or(0.0, |c| c[0]).to_bits(), std::sync::atomic::Ordering::Relaxed);
            let (cx, cy, r) = (p.width as f32 / 2.0, p.height as f32 / 2.0, p.width.min(p.height) as f32 / 4.0);
            let mut v = vec![1.0, 0.9];
            for i in 0..478 {
                let t = i as f32 / 478.0 * std::f32::consts::TAU;
                v.extend([cx + r * t.cos(), cy + 1.3 * r * t.sin(), 0.0]);
            }
            Ok(weavecraft_ai::Output::Vector(std::sync::Arc::from(v)))
        }
    }

    #[test]
    fn faces_found_by_the_model_are_tracks_in_a_batch_run() {
        // the face card runs on the stand-in; a batch run waits for each result, as the CLI's does
        weavecraft_ai::runtime().register(std::sync::Arc::new(MiddleFace)).unwrap();
        weavecraft_ai::runtime().set_offline(true);
        let mut d = Document::new("faces");
        let picture = add(&mut d, "texture.solid", &[("r", 0.2), ("g", 0.2), ("b", 0.2)]);
        let faces = add(&mut d, "track.ai_faces", &[]);
        let err = add(&mut d, "track.errors", &[("limit", 400.0)]);
        wire(&mut d, picture, 0, faces, 0);
        wire(&mut d, faces, 1, err, 0);
        let r = run(&d, "faces.weave", &Options { seconds: 0.3, max_bad: 100, ..Options::default() }).unwrap();
        assert_eq!(r.summary["problems"].as_array().map(Vec::len), Some(0), "{}", r.summary);
        assert!(r.summary["tracks"].as_u64().unwrap_or(0) >= 6, "the six head landmarks: {}", r.summary);
        // the model is handed the picture as a camera stores it, not in linear light
        let red = f32::from_bits(SEEN_RED.load(std::sync::atomic::Ordering::Relaxed));
        assert!(red > 0.4, "{red}");
    }

    #[test]
    fn hostile_seconds_are_refused() {
        for s in [0.0, -1.0, f64::NAN, 1e9] {
            assert!(run(&Document::new("x"), "x", &Options { seconds: s, ..Options::default() }).is_err());
        }
    }

    #[test]
    fn matte_layers_are_written_as_one_multilayer_exr() {
        let dir = std::env::temp_dir().join(format!("weave-exr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("matte.exr");
        let mut a = Image::filled(8, 4, [1.0, 1.0, 1.0, 1.0]);
        a.px[0] = [0.0, 0.0, 0.0, 1.0];
        let l1 = weavecraft_nodes::matte::layer_image(&a, 0);
        let l2 = weavecraft_nodes::matte::layer_image(&a, 1);
        let n = write_layers_exr(&path, &[("matte1", &l1), ("matte2", &l2)]).unwrap();
        assert_eq!(n, 2);
        let bytes = std::fs::read(&path).unwrap();
        // the OpenEXR magic number, and both layers named in the header
        assert_eq!(&bytes[..4], &[0x76, 0x2f, 0x31, 0x01]);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("matte1.R") && text.contains("matte2.A"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_to_write_is_an_error_not_a_crash() {
        assert!(write_layers_exr(Path::new("/nonexistent/x.exr"), &[]).is_err());
    }
}
