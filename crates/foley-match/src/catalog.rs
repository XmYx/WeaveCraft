//! The sound library: every Foley model with each named choice, the voice racks' presets, and the
//! patches the user saved, each with tags; search and tag filters over it; and a map that places
//! similar-sounding entries close together.
//!
//! The map is classical multidimensional scaling of the [`distance`]s between the entries'
//! descriptions: each entry is rendered the same way (models struck by a fixed pattern of hits,
//! racks fed a fixed buzzing test voice), described, and the two strongest directions of the
//! double-centred squared-distance matrix, found by power iteration, are its axes.
//!
//! Saved patches are small JSON files (`*.patch.json`) in a folder of the user's; reading treats
//! them as hostile: size, count, names, kinds and numbers are all checked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use weavecraft_core::DataKind;
use weavecraft_graph::NodeSpec;

use crate::{Descriptor, Patch, describe, distance, library, render};

/// The most saved patches read from a folder.
pub const MAX_SAVED: usize = 2000;
/// The largest saved patch file read.
pub const MAX_FILE: u64 = 64 << 10;
/// The most tags one entry carries.
pub const MAX_TAGS: usize = 16;
/// The rate entries are rendered at for the map.
pub const MAP_RATE: f64 = 24_000.0;
/// Seconds each entry plays for the map.
const MAP_SECONDS: f64 = 1.5;
/// The hits that strike a triggered model for the map.
const MAP_HITS: [(f64, f64); 3] = [(0.05, 1.0), (0.55, 0.6), (1.0, 0.85)];

/// Where an entry comes from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Origin {
    /// A Foley model with its choices.
    Model,
    /// A voice rack preset: an effect, so it needs a sound wired into it.
    Rack,
    /// A patch the user saved, with its file.
    Saved(PathBuf),
}

/// One library entry.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Entry {
    pub patch: Patch,
    pub tags: Vec<String>,
    pub origin: Origin,
}

impl Entry {
    /// Whether the entry makes sound of its own (not an effect that needs an input).
    pub fn is_source(&self) -> bool {
        weavecraft_nodes::def(&self.patch.kind).is_some_and(|d| !d.inputs.iter().any(|(_, k)| *k == DataKind::Audio))
    }

    /// A node that plays this entry, at `pos`, named after it.
    pub fn spec(&self, pos: [f32; 2]) -> Option<NodeSpec> {
        let def = weavecraft_nodes::def(&self.patch.kind)?;
        let mut spec = def.spec(pos);
        spec.name = self.patch.name.chars().take(64).collect();
        for p in &def.params {
            if let Some(v) = self.patch.params.get(&p.key) {
                spec.params.insert(p.key.clone(), p.clamp(Some(*v)));
            }
        }
        Some(spec)
    }
}

/// A tag: lower case letters, digits and dashes, at most 24 characters; `None` when empty.
pub fn clean_tag(s: &str) -> Option<String> {
    let t: String = s
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() || c == '_' { '-' } else { c })
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .flat_map(char::to_lowercase)
        .take(24)
        .collect();
    let t = t.trim_matches('-').to_string();
    (!t.is_empty()).then_some(t)
}

/// Tags typed as one line, split at commas or spaces, cleaned, without repeats.
pub fn parse_tags(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in line.split([',', ' ', ';']).filter_map(clean_tag) {
        if !out.contains(&t) && out.len() < MAX_TAGS {
            out.push(t);
        }
    }
    out
}

/// The category words of a model kind.
fn kind_tags(kind: &str) -> &'static [&'static str] {
    match kind {
        "foley.impact" => &["impact", "hit", "trigger"],
        "foley.footstep" => &["footsteps", "movement", "trigger"],
        "foley.wind" => &["weather", "ambience", "air", "continuous"],
        "foley.rain" => &["weather", "ambience", "water", "continuous"],
        "foley.whoosh" => &["whoosh", "air", "movement", "trigger"],
        "foley.engine" => &["vehicle", "machine", "continuous"],
        "foley.debris" => &["debris", "particles", "destruction", "trigger"],
        "foley.fire" => &["fire", "ambience", "continuous"],
        "foley.water" => &["water", "ambience", "continuous"],
        "voice.creature" => &["voice", "creature", "rack"],
        "voice.machine" => &["voice", "machine", "rack"],
        _ => &[],
    }
}

/// The voice racks' presets: (rack, name, extra tags, settings).
type Preset = (&'static str, &'static str, &'static [&'static str], &'static [(&'static str, f64)]);

const PRESETS: [Preset; 10] = [
    (
        "voice.creature",
        "Giant",
        &["large", "monster"],
        &[("pitch", -12.0), ("growl", 0.3), ("growl_rate", 20.0), ("rasp", 0.2), ("body", 0.7), ("size", 160.0)],
    ),
    ("voice.creature", "Orc", &["monster"], &[("pitch", -6.0), ("growl", 0.7), ("growl_rate", 40.0), ("rasp", 0.6), ("body", 0.5), ("size", 380.0)]),
    (
        "voice.creature",
        "Dragon",
        &["large", "monster"],
        &[("pitch", -18.0), ("growl", 0.8), ("growl_rate", 28.0), ("rasp", 0.8), ("body", 0.6), ("size", 120.0)],
    ),
    ("voice.creature", "Imp", &["small"], &[("pitch", 7.0), ("growl", 0.2), ("growl_rate", 70.0), ("rasp", 0.3), ("body", 0.3), ("size", 1800.0)]),
    (
        "voice.creature",
        "Ghost",
        &["eerie"],
        &[("pitch", -3.0), ("growl", 0.1), ("growl_rate", 6.0), ("rasp", 0.0), ("body", 0.9), ("size", 700.0), ("mix", 0.8)],
    ),
    ("voice.machine", "Robot", &["sci-fi"], &[("ring", 70.0), ("ring_mix", 0.8), ("metal", 140.0), ("metal_mix", 0.5), ("bits", 12.0), ("narrow", 0.0)]),
    (
        "voice.machine",
        "Radio",
        &["speaker", "lo-fi"],
        &[("ring_mix", 0.0), ("metal_mix", 0.0), ("bits", 10.0), ("rate", 11_025.0), ("band", 1800.0), ("narrow", 1.0)],
    ),
    ("voice.machine", "Announcer", &["speaker"], &[("ring_mix", 0.0), ("metal", 400.0), ("metal_mix", 0.6), ("band", 1200.0), ("narrow", 0.7)]),
    ("voice.machine", "Android", &["sci-fi"], &[("ring", 900.0), ("ring_mix", 0.4), ("metal", 300.0), ("metal_mix", 0.3), ("bits", 8.0), ("rate", 16_000.0)]),
    (
        "voice.machine",
        "Broken Toy",
        &["lo-fi", "small"],
        &[("ring", 30.0), ("ring_mix", 0.6), ("bits", 4.0), ("rate", 6000.0), ("band", 2500.0), ("narrow", 0.6)],
    ),
];

/// The voice racks' presets, as patches over each rack's defaults.
pub fn rack_presets() -> Vec<Entry> {
    PRESETS
        .iter()
        .filter_map(|(kind, name, extra, settings)| {
            let def = weavecraft_nodes::def(kind)?;
            let mut params: BTreeMap<String, f64> = def.params.iter().map(|p| (p.key.clone(), p.default)).collect();
            for (k, v) in *settings {
                params.insert((*k).to_string(), *v);
            }
            let mut tags: Vec<String> = kind_tags(kind).iter().map(|t| (*t).to_string()).collect();
            tags.extend(extra.iter().map(|t| (*t).to_string()));
            Some(Entry { patch: Patch { kind: (*kind).into(), name: format!("{} · {name}", def.label), params }, tags, origin: Origin::Rack })
        })
        .collect()
}

/// The built-in library: the Foley models with their choices, then the rack presets.
pub fn builtin() -> Vec<Entry> {
    let mut out: Vec<Entry> = library()
        .into_iter()
        .map(|patch| {
            let mut tags: Vec<String> = kind_tags(&patch.kind).iter().map(|t| (*t).to_string()).collect();
            // the named choices are tags too: "metal", "snow"
            for part in patch.name.split(" · ").skip(1) {
                if let Some(t) = clean_tag(part)
                    && !tags.contains(&t)
                {
                    tags.push(t);
                }
            }
            Entry { patch, tags, origin: Origin::Model }
        })
        .collect();
    out.extend(rack_presets());
    out
}

/// Whether `e` matches every word of `query` (in its name, kind or tags) and carries every tag of
/// `tags`.
pub fn matches(e: &Entry, query: &str, tags: &[String]) -> bool {
    let name = e.patch.name.to_lowercase();
    let kind = e.patch.kind.to_lowercase();
    tags.iter().all(|t| e.tags.contains(t))
        && query.split_whitespace().map(str::to_lowercase).all(|w| name.contains(&w) || kind.contains(&w) || e.tags.iter().any(|t| t.starts_with(&w)))
}

/// Every tag in `entries`, most used first, then by name.
pub fn all_tags(entries: &[Entry]) -> Vec<String> {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for t in entries.iter().flat_map(|e| e.tags.iter()) {
        *count.entry(t.as_str()).or_default() += 1;
    }
    let mut v: Vec<(&str, usize)> = count.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.into_iter().map(|(t, _)| t.to_string()).collect()
}

/// The fixed test voice racks are heard through: a buzz at a speaking pitch with a slow vibrato,
/// in three syllables.
pub fn test_voice(rate: f64, seconds: f64) -> Vec<f32> {
    let n = (seconds.clamp(0.0, crate::MAX_SECONDS) * rate) as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|k| {
            let t = k as f64 / rate;
            let f = 130.0 * (1.0 + 0.03 * (std::f64::consts::TAU * 5.0 * t).sin());
            phase = (phase + f / rate).fract();
            let syllable = (t * 2.0).fract();
            let env = (syllable * 10.0).min(1.0) * (1.0 - syllable).max(0.0).sqrt();
            ((2.0 * phase - 1.0) * env * 0.4) as f32
        })
        .collect()
}

/// How an entry sounds, rendered the way the map hears every entry. `None` for an unknown kind.
pub fn sound_of(e: &Entry, rate: f64) -> Option<Vec<f32>> {
    if e.is_source() { render(&e.patch, rate, MAP_SECONDS, &MAP_HITS) } else { crate::drive::render_through(&e.patch, rate, &test_voice(rate, MAP_SECONDS)) }
}

/// The description of every entry, `None` where it could not be rendered. Calls `step` after each
/// one, for a progress bar.
pub fn describe_all(entries: &[Entry], mut step: impl FnMut()) -> Vec<Option<Descriptor>> {
    entries
        .iter()
        .map(|e| {
            let d = sound_of(e, MAP_RATE).filter(|s| s.iter().any(|v| v.abs() > 1e-6)).map(|s| describe(&s, MAP_RATE));
            step();
            d
        })
        .collect()
}

/// Places each entry on a unit square so similar ones are close: classical scaling of the
/// distances between descriptions. Entries without one go to the middle.
pub fn layout(descs: &[Option<Descriptor>]) -> Vec<[f32; 2]> {
    let known: Vec<(usize, &Descriptor)> = descs.iter().enumerate().filter_map(|(i, d)| d.as_ref().map(|d| (i, d))).collect();
    let mut out = vec![[0.5, 0.5]; descs.len()];
    let n = known.len();
    if n < 2 {
        return out;
    }
    // squared distances, then double centring: B = -1/2 · J D² J
    let mut b = vec![0.0f64; n * n];
    for (r, (_, a)) in known.iter().enumerate() {
        for (c, (_, z)) in known.iter().enumerate() {
            let d = distance(a, z);
            b[r * n + c] = if d.is_finite() { d * d } else { 0.0 };
        }
    }
    let row: Vec<f64> = (0..n).map(|r| b[r * n..(r + 1) * n].iter().sum::<f64>() / n as f64).collect();
    let all = row.iter().sum::<f64>() / n as f64;
    for r in 0..n {
        for c in 0..n {
            b[r * n + c] = -0.5 * (b[r * n + c] - row[r] - row[c] + all);
        }
    }
    let first = power(&b, n, None);
    let second = power(&b, n, Some(&first));
    let axis = |v: &[f64]| {
        let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| (l.min(*x), h.max(*x)));
        let span = (hi - lo).max(1e-12);
        v.iter().map(|x| (0.05 + 0.9 * (x - lo) / span) as f32).collect::<Vec<f32>>()
    };
    let (x, y) = (axis(&first), axis(&second));
    for (k, (i, _)) in known.iter().enumerate() {
        if let (Some(slot), Some(x), Some(y)) = (out.get_mut(*i), x.get(k), y.get(k)) {
            *slot = [*x, *y];
        }
    }
    out
}

/// The strongest eigenvector of the symmetric `n`×`n` matrix `m`, orthogonal to `not` when given,
/// scaled by the square root of its eigenvalue (coordinates, not a unit vector).
fn power(m: &[f64], n: usize, not: Option<&[f64]>) -> Vec<f64> {
    // a fixed, uneven start so the result repeats
    let mut v: Vec<f64> = (0..n).map(|i| 1.0 + (i as f64 * 0.618).fract()).collect();
    let norm = |u: &[f64]| u.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-300);
    let mut lambda = 0.0;
    for _ in 0..200 {
        if let Some(w) = not {
            let wn = norm(w);
            let along = v.iter().zip(w).map(|(a, b)| a * b).sum::<f64>() / (wn * wn);
            v.iter_mut().zip(w).for_each(|(a, b)| *a -= along * b);
        }
        let mut next: Vec<f64> = (0..n).map(|r| m.get(r * n..(r + 1) * n).unwrap_or(&[]).iter().zip(&v).map(|(a, b)| a * b).sum()).collect();
        let len = norm(&next);
        lambda = len / norm(&v);
        next.iter_mut().for_each(|x| *x /= len);
        v = next;
    }
    let s = lambda.max(0.0).sqrt();
    v.iter().map(|x| x * s).collect()
}

// --- saved patches ---

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedFile {
    name: String,
    kind: String,
    #[serde(default)]
    params: BTreeMap<String, f64>,
    #[serde(default)]
    tags: Vec<String>,
}

/// A file name from a patch name: letters, digits and dashes.
fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(60).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "patch".into() } else { s }
}

/// Saves `patch` with `tags` into `dir` as `<name>.patch.json`, numbering it when the name is
/// taken. The folder is made when missing; the write is atomic.
pub fn save(dir: &Path, patch: &Patch, tags: &[String]) -> Result<PathBuf, String> {
    let def = weavecraft_nodes::def(&patch.kind).ok_or_else(|| format!("`{}` is not a node type", patch.kind))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let params: BTreeMap<String, f64> = def.params.iter().map(|p| (p.key.clone(), p.clamp(patch.params.get(&p.key).copied()))).collect();
    let file = SavedFile {
        name: patch.name.chars().filter(|c| !c.is_control()).take(80).collect(),
        kind: patch.kind.clone(),
        params,
        tags: tags.iter().filter_map(|t| clean_tag(t)).take(MAX_TAGS).collect(),
    };
    let stem = file_stem(&file.name);
    let mut path = dir.join(format!("{stem}.patch.json"));
    let mut k = 2;
    while path.exists() && k < 10_000 {
        path = dir.join(format!("{stem}-{k}.patch.json"));
        k += 1;
    }
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Reads one saved patch, checking everything in it.
pub fn read(path: &Path) -> Result<Entry, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_FILE {
        return Err("the file is too large for a patch".into());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let f: SavedFile = serde_json::from_str(&text).map_err(|e| format!("not a patch file ({e})"))?;
    let def = weavecraft_nodes::def(&f.kind).ok_or_else(|| format!("`{}` is not a node type this version has", f.kind.chars().take(40).collect::<String>()))?;
    if !def.outputs.iter().any(|(_, k)| *k == DataKind::Audio) {
        return Err("the patch makes no sound".into());
    }
    let params = def.params.iter().map(|p| (p.key.clone(), p.clamp(f.params.get(&p.key).copied().filter(|v| v.is_finite())))).collect();
    let name: String = f.name.chars().filter(|c| !c.is_control()).take(80).collect();
    let name = if name.trim().is_empty() { def.label.clone() } else { name };
    let mut tags: Vec<String> = f.tags.iter().filter_map(|t| clean_tag(t)).take(MAX_TAGS).collect();
    if !tags.iter().any(|t| t == "saved") {
        tags.push("saved".into());
    }
    Ok(Entry { patch: Patch { kind: f.kind, name, params }, tags, origin: Origin::Saved(path.to_path_buf()) })
}

/// Every saved patch in `dir`, by file name, at most [`MAX_SAVED`]; files that do not read are
/// left out and counted.
pub fn read_dir(dir: &Path) -> (Vec<Entry>, usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return (Vec::new(), 0) };
    let mut files: Vec<PathBuf> =
        rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file() && p.to_string_lossy().ends_with(".patch.json")).take(MAX_SAVED * 2).collect();
    files.sort();
    let mut bad = 0;
    let mut out = Vec::new();
    for f in files.into_iter().take(MAX_SAVED) {
        match read(&f) {
            Ok(e) => out.push(e),
            Err(_) => bad += 1,
        }
    }
    (out, bad)
}
