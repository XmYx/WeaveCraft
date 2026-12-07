//! The `.weave` file (layer 2): a JSON envelope `{"format": "weavecraft", "version": 1,
//! "document": {…}}` around a [`Document`]. Reading is bounded ([`limits::MAX_FILE_BYTES`]) and
//! every document read goes through [`Document::sanitized`]; saving is atomic through
//! craft-atomic, so a failed save leaves the previous file whole. docs/SPEC.md §3 has the format
//! and its upgrade rules.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use weavecraft_core::limits;
use weavecraft_graph::Document;

pub mod merge;

/// The format tag every file carries.
pub const FORMAT: &str = "weavecraft";
/// The newest version this build writes. It reads this version and every earlier one.
pub const VERSION: u32 = 2;
/// The version of a document without subgraphs. Version 2 added subgraphs; a document that has
/// none is still written as version 1, so builds before subgraphs keep opening it, while one that
/// has them is refused there instead of losing what is inside its subgraphs.
const VERSION_FLAT: u32 = 1;
/// The file extension.
pub const EXTENSION: &str = "weave";

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("not a WeaveCraft file: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not a WeaveCraft file (format {0:?})")]
    WrongFormat(String),
    #[error("made by a newer WeaveCraft (file version {0}, this one reads up to {VERSION})")]
    TooNew(u32),
    #[error("the file is larger than {} MiB", limits::MAX_FILE_BYTES >> 20)]
    TooLarge,
    #[error("the document is damaged: {0}")]
    Damaged(#[from] weavecraft_graph::GraphError),
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: String,
    version: u32,
    document: Document,
}

/// The file's bytes for a document.
pub fn to_bytes(doc: &Document) -> Result<Vec<u8>, FormatError> {
    #[derive(Serialize)]
    struct Out<'a> {
        format: &'a str,
        version: u32,
        document: &'a Document,
    }
    let version = if doc.graph.depth() > 0 { VERSION } else { VERSION_FLAT };
    // wires in one order, so the same document always saves the same lines
    let doc = &Document { graph: doc.graph.canonical(), ..doc.clone() };
    let mut bytes = serde_json::to_vec_pretty(&Out { format: FORMAT, version, document: doc })?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// The document in a file's bytes, checked.
pub fn from_bytes(bytes: &[u8]) -> Result<Document, FormatError> {
    if bytes.len() > limits::MAX_FILE_BYTES {
        return Err(FormatError::TooLarge);
    }
    let env: Envelope = serde_json::from_slice(bytes)?;
    if env.format != FORMAT {
        return Err(FormatError::WrongFormat(env.format.chars().take(64).collect()));
    }
    if env.version > VERSION {
        return Err(FormatError::TooNew(env.version));
    }
    Ok(env.document.sanitized()?)
}

/// Saves atomically: the old file stays whole until the new one is complete on disk.
pub fn save(doc: &Document, path: &Path) -> Result<(), FormatError> {
    let bytes = to_bytes(doc)?;
    craft_atomic::atomic_write(path, &bytes)?;
    Ok(())
}

/// Reads a file, at most [`limits::MAX_FILE_BYTES`] of it.
pub fn load(path: &Path) -> Result<Document, FormatError> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limits::MAX_FILE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    from_bytes(&bytes)
}

#[cfg(test)]
mod tests {

    #[test]
    fn wires_save_in_one_order_whatever_order_they_were_made_in() {
        let mut a = Document::new("t");
        let add = |d: &mut Document| {
            d.graph
                .add_node(weavecraft_graph::NodeSpec {
                    kind: "control.value".into(),
                    name: "v".into(),
                    clock: weavecraft_core::Clock::Control,
                    inputs: vec![
                        weavecraft_graph::Port::new("in", weavecraft_core::DataKind::Control),
                        weavecraft_graph::Port::new("in2", weavecraft_core::DataKind::Control),
                    ],
                    outputs: vec![weavecraft_graph::Port::new("out", weavecraft_core::DataKind::Control)],
                    params: Default::default(),
                    pos: [0.0, 0.0],
                })
                .unwrap()
        };
        let (x, y, z) = (add(&mut a), add(&mut a), add(&mut a));
        let mut b = a.clone();
        let e = |f, t, p| weavecraft_graph::Edge { from: weavecraft_graph::Socket { node: f, port: 0 }, to: weavecraft_graph::Socket { node: t, port: p } };
        a.graph.connect(e(x, z, 0)).unwrap();
        a.graph.connect(e(y, z, 1)).unwrap();
        b.graph.connect(e(y, z, 1)).unwrap();
        b.graph.connect(e(x, z, 0)).unwrap();
        assert_ne!(a.graph.edges(), b.graph.edges());
        assert_eq!(to_bytes(&a).unwrap(), to_bytes(&b).unwrap());
    }
    use super::*;
    use proptest::prelude::*;
    use weavecraft_core::{Clock, DataKind};
    use weavecraft_graph::{Edge, NodeSpec, Port, Socket};

    fn sample() -> Document {
        let mut d = Document::new("Set");
        let spec = |kind: &str, i: Vec<Port>, o: Vec<Port>| NodeSpec {
            kind: kind.into(),
            name: kind.into(),
            clock: Clock::Audio,
            inputs: i,
            outputs: o,
            params: Default::default(),
            pos: [1.0, 2.0],
        };
        let a = d.graph.add_node(spec("live.osc", vec![], vec![Port::new("out", DataKind::Audio)])).unwrap();
        let b = d.graph.add_node(spec("live.out", vec![Port::new("in", DataKind::Audio)], vec![])).unwrap();
        d.graph.set_param(a, "freq", Some(440.0)).unwrap();
        d.graph.connect(Edge { from: Socket { node: a, port: 0 }, to: Socket { node: b, port: 0 } }).unwrap();
        d
    }

    #[test]
    fn round_trips() {
        let d = sample();
        assert_eq!(from_bytes(&to_bytes(&d).unwrap()).unwrap(), d);
        let empty = Document::new("Empty");
        assert_eq!(from_bytes(&to_bytes(&empty).unwrap()).unwrap(), empty);
    }

    #[test]
    fn saves_and_loads_a_file() {
        let dir = std::env::temp_dir().join(format!("weavecraft-format-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("set.weave");
        save(&sample(), &p).unwrap();
        assert_eq!(load(&p).unwrap(), sample());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_other_and_newer_files() {
        assert!(matches!(from_bytes(br#"{"format":"x","version":1,"document":{"title":""}}"#), Err(FormatError::WrongFormat(_))));
        assert!(matches!(from_bytes(br#"{"format":"weavecraft","version":99,"document":{"title":""}}"#), Err(FormatError::TooNew(99))));
        assert!(from_bytes(b"\xff\x00").is_err());
    }

    proptest! {
        #[test]
        fn hostile_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = from_bytes(&bytes);
        }

        #[test]
        fn mutated_files_never_panic(at in 0usize..2000, b in any::<u8>()) {
            let mut bytes = to_bytes(&sample()).unwrap();
            let i = at % bytes.len();
            bytes[i] = b;
            let _ = from_bytes(&bytes);
        }
    }
}
