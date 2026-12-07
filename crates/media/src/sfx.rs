//! Sound-effect names and metadata. A rendered effect is named the way sound libraries expect,
//! `CatID_FXName_Creator_Source.wav` (the shape of the Universal Category System's file names),
//! and the WAV carries the same facts inside: a `LIST`/`INFO` block (title, genre as
//! `Category-Subcategory`, comment, artist, software, keywords, date, source) and a Broadcast
//! Wave `bext` chunk (description, originator, origination date and time).
//!
//! The category table is WeaveCraft's own and covers the Foley node families; a patch with no
//! Foley node falls to `Design`. Every field can be overridden.

use std::collections::BTreeMap;

use weavecraft_graph::Document;

use crate::carry::{append_riff_chunk, riff_chunk};

/// A sound-effect category and subcategory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub category: String,
    pub subcategory: String,
}

impl Category {
    pub fn new(category: &str, subcategory: &str) -> Category {
        Category { category: field(category, "Design"), subcategory: field(subcategory, "General") }
    }

    /// The category id used in file names: category and subcategory run together.
    pub fn id(&self) -> String {
        format!("{}{}", self.category, self.subcategory)
    }
}

/// What gets written into an exported effect.
#[derive(Clone, Debug, PartialEq)]
pub struct Metadata {
    pub title: String,
    pub category: Category,
    pub description: String,
    pub creator: String,
    pub source: String,
    pub keywords: Vec<String>,
    /// `YYYY-MM-DD`
    pub date: String,
    /// `HH:MM:SS`
    pub time: String,
}

impl Metadata {
    /// Metadata with the date and time of now.
    pub fn now(title: &str, category: Category) -> Metadata {
        let now = chrono::Local::now();
        Metadata {
            title: title.chars().filter(|c| !c.is_control()).take(120).collect(),
            category,
            description: String::new(),
            creator: "WeaveCraft".into(),
            source: "Patch".into(),
            keywords: Vec::new(),
            date: now.format("%Y-%m-%d").to_string(),
            time: now.format("%H:%M:%S").to_string(),
        }
    }
}

/// `s` as one word: letters and digits only, each part capitalised, at most 40 characters;
/// `fallback` when nothing is left. File-name fields never hold `_` or spaces.
pub fn field(s: &str, fallback: &str) -> String {
    let mut out = String::new();
    for word in s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    let out: String = out.chars().take(40).collect();
    if out.is_empty() { fallback.to_string() } else { out }
}

/// The category a Foley node type gives a sound, from its kind and the value of its material or
/// surface choice.
fn category_of(kind: &str, choice: Option<&str>) -> Option<Category> {
    let sub = choice.unwrap_or("General");
    Some(match kind {
        "foley.impact" => Category::new("Impact", sub),
        "foley.footstep" => Category::new("Footsteps", sub),
        "foley.wind" => Category::new("Weather", "Wind"),
        "foley.rain" => Category::new("Weather", "Rain"),
        "foley.whoosh" => Category::new("Whoosh", "General"),
        "foley.engine" => Category::new("Vehicles", "Engine"),
        "foley.debris" => Category::new("Debris", sub),
        "foley.fire" => Category::new("Fire", "General"),
        "foley.water" => Category::new("Water", "Flow"),
        _ => return None,
    })
}

/// The category of a document: from its first Foley node (lowest id), else `Design/General`.
pub fn infer_category(doc: &Document) -> Category {
    for n in doc.graph.all_nodes() {
        let choice = weavecraft_nodes::def(&n.kind).and_then(|d| {
            let p = d.params.iter().find(|p| p.key == "material" || p.key == "surface")?;
            let at = p.clamp(n.params.get(&p.key).copied()) as usize;
            p.choices.get(at).map(|c| (*c).to_string())
        });
        if let Some(c) = category_of(&n.kind, choice.as_deref()) {
            return c;
        }
    }
    Category::new("Design", "General")
}

/// The keywords for a document: the names of its Foley nodes and their choices.
pub fn infer_keywords(doc: &Document) -> Vec<String> {
    let mut v: Vec<String> = doc.graph.all_nodes().into_iter().filter(|n| n.kind.starts_with("foley.")).map(|n| n.name.clone()).collect();
    v.sort();
    v.dedup();
    v
}

/// The file name of one effect: `CatID_FXName01_Creator_Source.wav`; `index` counts from 1.
pub fn file_name(category: &Category, fx_name: &str, index: usize, creator: &str, source: &str) -> String {
    format!("{}_{}{:02}_{}_{}.wav", category.id(), field(fx_name, "Sound"), index, field(creator, "WeaveCraft"), field(source, "Patch"))
}

fn ascii(s: &str, max: usize) -> Vec<u8> {
    s.chars().filter(|c| c.is_ascii() && !c.is_control()).take(max).map(|c| c as u8).collect()
}

fn fixed(s: &str, n: usize) -> Vec<u8> {
    let mut v = ascii(s, n);
    v.resize(n, 0);
    v
}

fn info_chunk(m: &Metadata) -> Vec<u8> {
    let mut body = b"INFO".to_vec();
    let mut add = |id: &[u8; 4], text: &str| {
        let mut t = ascii(text, 1000);
        if t.is_empty() {
            return;
        }
        t.push(0);
        body.extend_from_slice(id);
        body.extend_from_slice(&(t.len() as u32).to_le_bytes());
        body.extend_from_slice(&t);
        if t.len() % 2 == 1 {
            body.push(0);
        }
    };
    add(b"INAM", &m.title);
    add(b"IGNR", &format!("{}-{}", m.category.category, m.category.subcategory));
    add(b"ICMT", &m.description);
    add(b"IART", &m.creator);
    add(b"ISFT", "WeaveCraft");
    add(b"IKEY", &m.keywords.join("; "));
    add(b"ICRD", &m.date);
    add(b"ISRC", &m.source);
    body
}

fn bext_chunk(m: &Metadata) -> Vec<u8> {
    let mut b = Vec::with_capacity(602);
    let description = if m.description.is_empty() { m.title.clone() } else { m.description.clone() };
    b.extend(fixed(&description, 256));
    b.extend(fixed(&m.creator, 32));
    b.extend(fixed(&m.category.id(), 32));
    b.extend(fixed(&m.date, 10));
    b.extend(fixed(&m.time, 8));
    b.extend([0u8; 8]); // time reference
    b.extend(1u16.to_le_bytes()); // version
    b.extend([0u8; 64]); // UMID
    b.extend([0u8; 190]);
    b
}

/// `wav` with the metadata written into it. `None` when `wav` is not a WAV file.
pub fn add_metadata(wav: &[u8], m: &Metadata) -> Option<Vec<u8>> {
    let with_bext = append_riff_chunk(wav, b"bext", &bext_chunk(m))?;
    append_riff_chunk(&with_bext, b"LIST", &info_chunk(m))
}

/// The `LIST`/`INFO` entries of a WAV file by their four-letter ids.
pub fn read_info(wav: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(list) = riff_chunk(wav, b"LIST") else { return out };
    let Some(mut rest) = list.strip_prefix(b"INFO") else { return out };
    while rest.len() >= 8 {
        let id = String::from_utf8_lossy(rest.get(..4).unwrap_or_default()).into_owned();
        let len = rest.get(4..8).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])) as usize;
        let Some(text) = rest.get(8..8 + len) else { break };
        out.insert(id, String::from_utf8_lossy(text).trim_end_matches('\0').to_string());
        rest = rest.get(8 + len + (len & 1)..).unwrap_or_default();
    }
    out
}

/// The description and originator of a WAV file's `bext` chunk.
pub fn read_bext(wav: &[u8]) -> Option<(String, String)> {
    let b = riff_chunk(wav, b"bext")?;
    let text = |r: std::ops::Range<usize>| b.get(r).map(|s| String::from_utf8_lossy(s).trim_end_matches('\0').to_string());
    Some((text(0..256)?, text(256..288)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn wav() -> Vec<u8> {
        craft_audio::pcm_export::write_wav(&[0.0, 0.5, -0.5, 0.25], 1, 48_000, craft_audio::pcm_export::SampleFormat::Float32).unwrap()
    }

    #[test]
    fn fields_are_one_clean_word() {
        assert_eq!(field("big clang_01", "x"), "BigClang01");
        assert_eq!(field("  ", "Sound"), "Sound");
        assert_eq!(field(&"a".repeat(100), "x").len(), 40);
        assert_eq!(field("Ünï côde", "x"), "ÜnïCôde");
    }

    #[test]
    fn a_name_has_the_ucs_shape() {
        let c = Category::new("Impact", "Metal");
        assert_eq!(file_name(&c, "big clang", 3, "Me", "Patch"), "ImpactMetal_BigClang03_Me_Patch.wav");
        assert_eq!(file_name(&c, "", 12, "", ""), "ImpactMetal_Sound12_WeaveCraft_Patch.wav");
    }

    #[test]
    fn a_documents_category_comes_from_its_foley_node() {
        let d = template("foley").unwrap();
        let c = infer_category(&d);
        assert_eq!(c.category, "Impact", "{c:?}");
        assert_eq!(infer_category(&template("visuals").unwrap()), Category::new("Design", "General"));
    }

    #[test]
    fn metadata_is_written_and_read_back() {
        let mut m = Metadata::now("Big Clang", Category::new("Impact", "Metal"));
        m.description = "A struck steel plate".into();
        m.keywords = vec!["steel".into(), "plate".into()];
        let out = add_metadata(&wav(), &m).unwrap();
        let info = read_info(&out);
        assert_eq!(info.get("INAM").map(String::as_str), Some("Big Clang"));
        assert_eq!(info.get("IGNR").map(String::as_str), Some("Impact-Metal"));
        assert_eq!(info.get("ICMT").map(String::as_str), Some("A struck steel plate"));
        assert_eq!(info.get("IKEY").map(String::as_str), Some("steel; plate"));
        assert_eq!(info.get("ISFT").map(String::as_str), Some("WeaveCraft"));
        assert_eq!(info.get("ICRD"), Some(&m.date));
        let (desc, originator) = read_bext(&out).unwrap();
        assert_eq!(desc, "A struck steel plate");
        assert_eq!(originator, "WeaveCraft");
        assert_eq!(riff_chunk(&out, b"data"), riff_chunk(&wav(), b"data"), "the sound is untouched");
        assert_eq!(u32::from_le_bytes([out[4], out[5], out[6], out[7]]) as usize, out.len() - 8);
        assert!(add_metadata(b"nope", &m).is_none());
    }

    #[test]
    fn hostile_text_is_cut_to_ascii() {
        let mut m = Metadata::now("t\u{0}itle é", Category::new("a", "b"));
        m.description = "x".repeat(5000);
        let out = add_metadata(&wav(), &m).unwrap();
        let info = read_info(&out);
        assert_eq!(info.get("ICMT").map(String::len), Some(1000));
        assert_eq!(info.get("INAM").map(String::as_str), Some("title "));
    }
}
