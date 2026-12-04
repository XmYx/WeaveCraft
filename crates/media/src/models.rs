//! The missing-model check: which models a document's nodes need, which are installed, and a
//! one-step download that happens only with the user's consent (docs/SPEC.md §8).
//!
//! The model runtime is another owner's work (the AI nodes and craft-ai-core's consent flow). This
//! module is the interface it plugs into: [`needs`] reads a document, a [`ModelStore`] says what is
//! installed and fetches the rest, and a fetch without a [`Consent`] is refused. [`FolderStore`]
//! is the store until the runtime lands: it knows what is installed (a folder per model) and
//! says plainly that it cannot download.

use std::path::PathBuf;

use serde_json::{Value, json};
use weavecraft_graph::{Document, NodeId};

/// A model a node type needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelNeed {
    pub id: &'static str,
    pub label: &'static str,
    /// About how much a download is.
    pub bytes: u64,
}

/// The node types that run on a local model, and which. Types that have not landed yet are
/// listed too: a document from a newer build names them and the check can still say what to
/// fetch.
pub const CATALOGUE: &[(&str, ModelNeed)] = &[
    ("ai.diffusion", ModelNeed { id: "diffusion", label: "AI image generation", bytes: 2_000_000_000 }),
    ("ai.segment", ModelNeed { id: "segment", label: "AI segmentation", bytes: 400_000_000 }),
    ("ai.depth", ModelNeed { id: "depth", label: "AI depth", bytes: 100_000_000 }),
    ("spectral.separate", ModelNeed { id: "separate", label: "AI stem separation", bytes: 300_000_000 }),
    ("spectral.dialogue", ModelNeed { id: "dialogue", label: "AI dialogue isolation", bytes: 150_000_000 }),
];

/// A model one or more nodes of a document need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needed {
    pub model: ModelNeed,
    pub nodes: Vec<NodeId>,
}

/// Every model the document's nodes need, each with the nodes that need it.
pub fn needs(doc: &Document) -> Vec<Needed> {
    let mut out: Vec<Needed> = Vec::new();
    for n in doc.graph.nodes() {
        let Some((_, model)) = CATALOGUE.iter().find(|(k, _)| *k == n.kind) else { continue };
        match out.iter_mut().find(|o| o.model.id == model.id) {
            Some(o) => o.nodes.push(n.id),
            None => out.push(Needed { model: *model, nodes: vec![n.id] }),
        }
    }
    out
}

/// Where models live.
pub trait ModelStore {
    fn installed(&self, id: &str) -> bool;
    /// Downloads one model. Called only with consent.
    fn fetch(&mut self, id: &str) -> Result<(), String>;
}

/// The user's yes to downloading models, made in the UI or on the command line. There is no
/// default and no way to build one by accident.
#[derive(Clone, Copy, Debug)]
pub struct Consent(());

impl Consent {
    /// Call this only where the user has just said yes to this download.
    pub fn granted_by_user() -> Consent {
        Consent(())
    }
}

/// The needs that the store does not have.
pub fn missing(doc: &Document, store: &dyn ModelStore) -> Vec<Needed> {
    needs(doc).into_iter().filter(|n| !store.installed(n.model.id)).collect()
}

/// Fetches every missing model, one at a time; returns the ids fetched. Without consent nothing
/// is fetched and the error says so.
pub fn fetch_missing(doc: &Document, store: &mut dyn ModelStore, consent: Option<Consent>) -> Result<Vec<&'static str>, String> {
    let list = missing(doc, store);
    if list.is_empty() {
        return Ok(Vec::new());
    }
    if consent.is_none() {
        return Err("downloading models needs your consent".into());
    }
    let mut got = Vec::new();
    for n in list {
        store.fetch(n.model.id).map_err(|e| format!("{}: {e}", n.model.label))?;
        got.push(n.model.id);
    }
    Ok(got)
}

/// Models as folders under one root: a model is installed when its folder exists and is not empty.
#[derive(Clone, Debug)]
pub struct FolderStore {
    pub root: PathBuf,
}

impl ModelStore for FolderStore {
    fn installed(&self, id: &str) -> bool {
        id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && std::fs::read_dir(self.root.join(id)).is_ok_and(|mut d| d.next().is_some())
    }

    fn fetch(&mut self, _id: &str) -> Result<(), String> {
        Err("the model runtime that downloads models is not in this build yet".into())
    }
}

/// Where this machine keeps models: `WEAVECRAFT_MODELS` when set, else the user's data folder
/// (`XDG_DATA_HOME` or `~/.local/share`, `~/Library/Application Support`, `%APPDATA%`) under
/// `WeaveCraft/models`.
pub fn default_root() -> PathBuf {
    if let Some(p) = std::env::var_os("WEAVECRAFT_MODELS").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData"))
    } else if cfg!(target_os = "macos") {
        home().join("Library").join("Application Support")
    } else {
        std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".local").join("share"))
    };
    data.join("WeaveCraft").join("models")
}

/// The check as JSON: what is needed, what is missing and what it would cost.
pub fn report(doc: &Document, store: &dyn ModelStore) -> Value {
    let all = needs(doc);
    let miss: Vec<&Needed> = all.iter().filter(|n| !store.installed(n.model.id)).collect();
    let item =
        |n: &Needed| json!({"model": n.model.id, "label": n.model.label, "bytes": n.model.bytes, "nodes": n.nodes.iter().map(|i| i.0).collect::<Vec<_>>()});
    json!({
        "needed": all.iter().map(item).collect::<Vec<_>>(),
        "missing": miss.iter().map(|n| item(n)).collect::<Vec<_>>(),
        "download_bytes": miss.iter().map(|n| n.model.bytes).sum::<u64>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    struct Fake {
        have: Vec<&'static str>,
        fetched: Vec<String>,
    }

    impl ModelStore for Fake {
        fn installed(&self, id: &str) -> bool {
            self.have.contains(&id)
        }

        fn fetch(&mut self, id: &str) -> Result<(), String> {
            self.fetched.push(id.into());
            Ok(())
        }
    }

    fn doc_with(kinds: &[&str]) -> Document {
        let mut d = Document::new("t");
        for k in kinds {
            let mut spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).unwrap();
            spec.kind = (*k).into();
            d.graph.add_node(spec).unwrap();
        }
        d
    }

    #[test]
    fn a_document_without_model_nodes_needs_nothing() {
        for t in weavecraft_nodes::demos::TEMPLATES {
            assert!(needs(&template(t.id).unwrap()).is_empty(), "{}", t.id);
        }
    }

    #[test]
    fn needs_group_nodes_by_model() {
        let d = doc_with(&["ai.depth", "ai.segment", "ai.depth"]);
        let n = needs(&d);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].model.id, "depth");
        assert_eq!(n[0].nodes.len(), 2);
    }

    #[test]
    fn nothing_downloads_without_consent() {
        let d = doc_with(&["ai.depth", "ai.segment"]);
        let mut s = Fake { have: vec!["depth"], fetched: vec![] };
        assert_eq!(missing(&d, &s).len(), 1);
        assert!(fetch_missing(&d, &mut s, None).is_err());
        assert!(s.fetched.is_empty());
        assert_eq!(fetch_missing(&d, &mut s, Some(Consent::granted_by_user())).unwrap(), vec!["segment"]);
        assert_eq!(s.fetched, vec!["segment".to_string()]);
        let none = doc_with(&[]);
        assert!(fetch_missing(&none, &mut s, None).unwrap().is_empty(), "nothing to fetch needs no consent");
    }

    #[test]
    fn the_folder_store_reads_what_is_installed_and_cannot_fetch_yet() {
        let root = std::env::temp_dir().join(format!("weavecraft-models-{}", std::process::id()));
        std::fs::create_dir_all(root.join("depth")).unwrap();
        std::fs::write(root.join("depth").join("model.bin"), b"x").unwrap();
        std::fs::create_dir_all(root.join("segment")).unwrap();
        let mut s = FolderStore { root: root.clone() };
        assert!(s.installed("depth"));
        assert!(!s.installed("segment"), "an empty folder is not a model");
        assert!(!s.installed("../depth"));
        assert!(s.fetch("segment").is_err());
        let r = report(&doc_with(&["ai.depth", "ai.segment"]), &s);
        assert_eq!(r["missing"].as_array().map(Vec::len), Some(1));
        assert_eq!(r["download_bytes"], 400_000_000u64);
        let _ = std::fs::remove_dir_all(&root);
    }
}
