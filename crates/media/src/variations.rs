//! Batch variations: render one patch many times, each a little different, into named files.
//!
//! Variation `i` runs the patch with its own random seed (so noise, footsteps and rain differ)
//! and, with `spread` above zero, nudges the Foley node parameters: a stepped choice never
//! changes, a logarithmic parameter (a size in Hz, a ring time) is scaled by up to `2^spread`
//! either way, and any other moves by up to `spread` of a fifth of its range. Everything is
//! repeatable: the same plan gives the same files.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use weavecraft_graph::Document;

use crate::{render, sfx};

/// The most variations one batch makes.
pub const MAX_VARIATIONS: usize = 256;
/// The longest variation, in seconds.
pub const MAX_SECONDS: f64 = 60.0;

/// How to render a batch.
#[derive(Clone, Debug)]
pub struct Plan {
    pub count: usize,
    pub seconds: f64,
    pub seed: u64,
    /// 0 (only the seed differs) to 1.
    pub spread: f64,
    /// The base name of the files and the effect.
    pub name: String,
    /// Name the files `CatID_FXName01_Creator_Source.wav` instead of `name_01.wav`, and write the
    /// sound-effect metadata into them.
    pub ucs: bool,
    pub category: Option<sfx::Category>,
    pub creator: String,
    pub source: String,
    /// Scale each take to peak at this level (0 to 1) when it is louder; 0 leaves levels alone.
    pub peak_limit: f32,
    /// Put the patch inside each WAV.
    pub embed_graph: bool,
    /// Write a manifest beside the takes for game audio tools (see [`manifest_csv`]).
    pub manifest: bool,
}

impl Default for Plan {
    fn default() -> Self {
        Plan {
            count: 4,
            seconds: 2.0,
            seed: 1,
            spread: 0.25,
            name: "Variation".into(),
            ucs: true,
            category: None,
            creator: "WeaveCraft".into(),
            source: "Patch".into(),
            peak_limit: 0.0,
            embed_graph: true,
            manifest: false,
        }
    }
}

/// One finished file.
#[derive(Clone, Debug, PartialEq)]
pub struct Take {
    pub index: usize,
    pub seed: u64,
    pub path: PathBuf,
    pub samples: usize,
    pub peak: f32,
    pub rms: f32,
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A repeatable number in -1..1 for a seed, node and parameter.
fn signed(seed: u64, node: u64, key: &str) -> f64 {
    let mut h = mix(seed ^ node.wrapping_mul(0x2545_F491_4F6C_DD1D));
    for b in key.bytes() {
        h = mix(h ^ u64::from(b));
    }
    (h >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// The seed of variation `index` (from 1) of a batch.
pub fn take_seed(seed: u64, index: usize) -> u64 {
    mix(seed ^ (index as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93))
}

/// `doc` with its Foley parameters nudged for variation `seed`.
pub fn vary(doc: &Document, seed: u64, spread: f64) -> Document {
    let mut out = doc.clone();
    let spread = if spread.is_finite() { spread.clamp(0.0, 1.0) } else { 0.0 };
    if spread == 0.0 {
        return out;
    }
    let ids: Vec<_> = doc.graph.all_nodes().into_iter().filter(|n| n.kind.starts_with("foley.")).map(|n| (n.id, n.kind.clone(), n.params.clone())).collect();
    for (id, kind, params) in ids {
        let Some(def) = weavecraft_nodes::def(&kind) else { continue };
        for p in def.params.iter().filter(|p| p.choices.is_empty()) {
            let v = p.clamp(params.get(&p.key).copied());
            let r = signed(seed, id.0, &p.key);
            let nudged = if p.log && p.min > 0.0 { v * 2f64.powf(spread * r) } else { v + spread * 0.2 * (p.max - p.min) * r };
            let _ = out.graph.set_param(id, &p.key, Some(p.clamp(Some(nudged))));
        }
    }
    out
}

/// The file name of take `index` (from 1).
pub fn take_name(plan: &Plan, category: &sfx::Category, index: usize) -> String {
    if plan.ucs {
        sfx::file_name(category, &plan.name, index, &plan.creator, &plan.source)
    } else {
        format!("{}_{:02}.wav", sfx::field(&plan.name, "Variation"), index)
    }
}

/// Checks a plan; the error names what is out of range.
pub fn check(plan: &Plan) -> Result<(), String> {
    if plan.count == 0 || plan.count > MAX_VARIATIONS {
        return Err(format!("count must be 1 to {MAX_VARIATIONS}"));
    }
    if !(plan.seconds.is_finite() && plan.seconds > 0.0 && plan.seconds <= MAX_SECONDS) {
        return Err(format!("seconds must be above 0 and at most {MAX_SECONDS}"));
    }
    if !plan.spread.is_finite() || !(0.0..=1.0).contains(&plan.spread) {
        return Err("spread must be 0 to 1".into());
    }
    if !plan.peak_limit.is_finite() || !(0.0..=1.0).contains(&plan.peak_limit) {
        return Err("peak limit must be 0 to 1".into());
    }
    Ok(())
}

/// Renders the batch into `dir` (created if needed). Stops at the first failure.
pub fn render_batch(doc: &Document, plan: &Plan, dir: &Path) -> Result<Vec<Take>, String> {
    render_batch_counting(doc, plan, dir, &std::sync::atomic::AtomicUsize::new(0))
}

/// [`render_batch`], counting finished takes into `done` for a progress bar on another thread.
pub fn render_batch_counting(doc: &Document, plan: &Plan, dir: &Path, done: &std::sync::atomic::AtomicUsize) -> Result<Vec<Take>, String> {
    check(plan)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let category = plan.category.clone().unwrap_or_else(|| sfx::infer_category(doc));
    let keywords = sfx::infer_keywords(doc);
    let mut takes = Vec::new();
    for index in 1..=plan.count {
        let seed = take_seed(plan.seed, index);
        let varied = vary(doc, seed, plan.spread);
        let r = weavecraft_sched::render_seeded(&varied, plan.seconds, seed);
        let mut audio = r.audio;
        let peak = audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        if plan.peak_limit > 0.0 && peak > plan.peak_limit {
            let g = plan.peak_limit / peak;
            audio.iter_mut().for_each(|s| *s *= g);
        }
        let peak = audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let rms = (audio.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / audio.len().max(1) as f64).sqrt() as f32;
        let name = take_name(plan, &category, index);
        let meta = plan.ucs.then(|| {
            let mut m = sfx::Metadata::now(&format!("{} {index:02}", plan.name), category.clone());
            m.creator = plan.creator.clone();
            m.source = plan.source.clone();
            m.keywords = keywords.clone();
            m.description = format!("{} variation {index} of {}, seed {seed}", plan.name, plan.count);
            m
        });
        let bytes = render::wav_bytes(&audio, r.sample_rate, plan.embed_graph.then_some(&varied), meta.as_ref())?;
        let path = dir.join(&name);
        craft_atomic::atomic_write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        takes.push(Take { index, seed, path, samples: audio.len(), peak, rms });
        done.store(index, std::sync::atomic::Ordering::Relaxed);
    }
    if plan.manifest {
        let rate = weavecraft_sched::Runner::new(doc, weavecraft_sched::DEFAULT_BLOCK).sample_rate();
        let base = sfx::field(&plan.name, "Variation");
        for (name, bytes) in [
            (format!("{base}_manifest.csv"), manifest_csv(plan, &category, &takes, rate).into_bytes()),
            (format!("{base}_manifest.json"), manifest_json(plan, &category, &takes, rate).to_string().into_bytes()),
        ] {
            let path = dir.join(name);
            craft_atomic::atomic_write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(takes)
}

/// The columns of the manifest, in order.
pub const MANIFEST_COLUMNS: [&str; 10] = ["File", "Event", "Container", "Category", "Subcategory", "Variation", "Seed", "Seconds", "Peak dBFS", "RMS dBFS"];

fn db(x: f32) -> f64 {
    if x > 0.0 { (20.0 * f64::from(x).log10()).max(-200.0) } else { -200.0 }
}

/// One CSV field, quoted when it needs to be (RFC 4180).
fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

/// A manifest of a batch in comma-separated values (RFC 4180, a header row then one row per
/// take): the file, the event it belongs to, the random container that groups the takes (all
/// takes of a batch play as alternatives of one event), the category, the take's number and
/// seed, its length and its peak and RMS level. Game audio tools import such a sheet beside the
/// files to build one randomised event from them.
pub fn manifest_csv(plan: &Plan, category: &sfx::Category, takes: &[Take], sample_rate: u32) -> String {
    let event = sfx::field(&plan.name, "Variation");
    let mut out = MANIFEST_COLUMNS.join(",");
    out.push_str("\r\n");
    for t in takes {
        let file = t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let row = [
            csv_field(&file),
            csv_field(&event),
            csv_field(&format!("{event}_Random")),
            csv_field(&category.category),
            csv_field(&category.subcategory),
            t.index.to_string(),
            t.seed.to_string(),
            format!("{:.3}", t.samples as f64 / f64::from(sample_rate.max(1))),
            format!("{:.2}", db(t.peak)),
            format!("{:.2}", db(t.rms)),
        ];
        out.push_str(&row.join(","));
        out.push_str("\r\n");
    }
    out
}

/// The same manifest as JSON: the event with its container and takes.
pub fn manifest_json(plan: &Plan, category: &sfx::Category, takes: &[Take], sample_rate: u32) -> Value {
    let event = sfx::field(&plan.name, "Variation");
    json!({
        "format": "weavecraft-variations/1",
        "event": event,
        "container": {"name": format!("{event}_Random"), "play": "random, no immediate repeat"},
        "category": category.category,
        "subcategory": category.subcategory,
        "sample_rate": sample_rate,
        "takes": takes.iter().map(|t| json!({
            "file": t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            "variation": t.index,
            "seed": t.seed,
            "seconds": t.samples as f64 / f64::from(sample_rate.max(1)),
            "peak_dbfs": db(t.peak),
            "rms_dbfs": db(t.rms),
        })).collect::<Vec<_>>(),
    })
}

/// A batch's takes as JSON.
pub fn takes_json(takes: &[Take]) -> Value {
    json!(
        takes
            .iter()
            .map(|t| json!({"index": t.index, "seed": t.seed, "file": t.path.display().to_string(), "samples": t.samples, "peak": t.peak, "rms": t.rms}))
            .collect::<Vec<_>>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-var-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_same_plan_makes_the_same_files_and_takes_differ() {
        let doc = template("foley").unwrap();
        let plan = Plan { count: 3, seconds: 0.6, ..Plan::default() };
        let a = dir("a");
        let b = dir("b");
        let ta = render_batch(&doc, &plan, &a).unwrap();
        let tb = render_batch(&doc, &plan, &b).unwrap();
        assert_eq!(ta.len(), 3);
        for (x, y) in ta.iter().zip(&tb) {
            assert_eq!(x.seed, y.seed);
            assert_eq!(x.path.file_name(), y.path.file_name());
            let (fx, fy) = (std::fs::read(&x.path).unwrap(), std::fs::read(&y.path).unwrap());
            let audio = |f: &[u8]| crate::carry::riff_chunk(f, b"data");
            assert_eq!(audio(&fx), audio(&fy), "repeatable");
        }
        let data = |t: &Take| crate::carry::riff_chunk(&std::fs::read(&t.path).unwrap(), b"data");
        assert_ne!(data(&ta[0]), data(&ta[1]), "takes differ");
        assert!(ta.iter().all(|t| t.peak > 0.0 && t.peak <= 1.0), "{ta:?}");
        let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
    }

    #[test]
    fn files_are_named_and_tagged() {
        let doc = template("foley").unwrap();
        let d = dir("names");
        let plan = Plan { count: 2, seconds: 0.3, name: "steel hit".into(), ..Plan::default() };
        let takes = render_batch(&doc, &plan, &d).unwrap();
        let names: Vec<String> = takes.iter().map(|t| t.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert!(names[0].ends_with("_SteelHit01_WeaveCraft_Patch.wav"), "{names:?}");
        assert!(names[1].contains("SteelHit02"));
        let bytes = std::fs::read(&takes[0].path).unwrap();
        let info = sfx::read_info(&bytes);
        assert_eq!(info.get("INAM").map(String::as_str), Some("steel hit 01"));
        assert!(info.contains_key("IGNR") && info.contains_key("IKEY"));
        assert_eq!(crate::carry::extract_document(&bytes).unwrap().graph.node_count(), doc.graph.node_count());
        let plain = Plan { ucs: false, count: 1, seconds: 0.2, name: "hit".into(), embed_graph: false, ..Plan::default() };
        let t = render_batch(&doc, &plain, &d).unwrap();
        assert_eq!(t[0].path.file_name().unwrap().to_string_lossy(), "Hit_01.wav");
        assert!(crate::carry::extract_document(&std::fs::read(&t[0].path).unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn spread_moves_foley_parameters_within_their_ranges_and_zero_changes_nothing() {
        let doc = template("foley").unwrap();
        assert_eq!(vary(&doc, 5, 0.0), doc);
        let v = vary(&doc, 5, 1.0);
        assert_ne!(v, doc);
        for n in v.graph.nodes() {
            let Some(def) = weavecraft_nodes::def(&n.kind) else { continue };
            for p in &def.params {
                if let Some(x) = n.params.get(&p.key) {
                    assert!(*x >= p.min && *x <= p.max, "{} {}", n.kind, p.key);
                }
            }
            if !n.kind.starts_with("foley.") {
                assert_eq!(Some(n), doc.graph.node(n.id));
            }
        }
    }

    #[test]
    fn a_manifest_lists_every_take_for_game_audio_tools() {
        let doc = template("foley").unwrap();
        let d = dir("manifest");
        let plan = Plan { count: 3, seconds: 0.3, name: "door, slam".into(), manifest: true, embed_graph: false, ..Plan::default() };
        let takes = render_batch(&doc, &plan, &d).unwrap();
        let csv = std::fs::read_to_string(d.join("DoorSlam_manifest.csv")).unwrap();
        let rows: Vec<&str> = csv.lines().collect();
        assert_eq!(rows.len(), 1 + takes.len(), "a header and one row per take");
        assert!(rows[0].starts_with("File,Event,Container"));
        for (row, t) in rows[1..].iter().zip(&takes) {
            let file = t.path.file_name().unwrap().to_string_lossy();
            assert!(row.starts_with(&*file), "{row}");
            assert!(row.contains("DoorSlam_Random"));
            assert_eq!(row.split(',').count(), MANIFEST_COLUMNS.len());
        }
        let json: Value = serde_json::from_slice(&std::fs::read(d.join("DoorSlam_manifest.json")).unwrap()).unwrap();
        assert_eq!(json["takes"].as_array().map(Vec::len), Some(3));
        assert!(json["takes"][0]["seconds"].as_f64().unwrap() > 0.25);
        assert!(json["takes"][0]["peak_dbfs"].as_f64().unwrap() <= 0.0);
        assert_eq!(csv_field("a,\"b\""), "\"a,\"\"b\"\"\"");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_peak_limit_scales_loud_takes() {
        let doc = template("foley").unwrap();
        let d = dir("peak");
        let plan = Plan { count: 1, seconds: 0.5, peak_limit: 0.1, spread: 0.0, ..Plan::default() };
        let t = render_batch(&doc, &plan, &d).unwrap();
        assert!(t[0].peak <= 0.1001, "{}", t[0].peak);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_plans_are_refused() {
        let doc = template("foley").unwrap();
        let d = dir("bad");
        for plan in [
            Plan { count: 0, ..Plan::default() },
            Plan { count: 100_000, ..Plan::default() },
            Plan { seconds: f64::NAN, ..Plan::default() },
            Plan { seconds: 1.0e9, ..Plan::default() },
            Plan { spread: 2.0, ..Plan::default() },
        ] {
            assert!(render_batch(&doc, &plan, &d).is_err());
        }
        assert!(!d.exists(), "nothing is made for a refused plan");
    }
}
