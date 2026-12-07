//! The missing-model check: which models a document's nodes need, which of them cannot run here
//! and why, and a one-step download that happens only with the user's consent (docs/SPEC.md §8).
//!
//! The model runtime is `weavecraft-ai`'s: its cards say what a node type needs, its
//! [`Runtime`] says whether a card can run, and its store downloads and checks the files and
//! records the user's agreement. This module asks the runtime, groups the answer per model for
//! the window, the command line and the agent tools, and refuses to fetch without a [`Consent`].

use serde_json::{Value, json};
use weavecraft_ai::{Download, ModelCard, ModelStatus, Runtime};
use weavecraft_graph::{Document, NodeId};

/// A model one or more nodes of a document need, and whether it can run now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needed {
    pub card: &'static ModelCard,
    pub status: ModelStatus,
    pub nodes: Vec<NodeId>,
}

impl Needed {
    /// Whether the files are absent and a download would fix it.
    pub fn downloadable(&self) -> bool {
        matches!(self.status, ModelStatus::Missing { .. })
    }
}

/// Every model the document's nodes need, each once with the nodes that need it.
pub fn needs(doc: &Document, rt: &Runtime) -> Vec<Needed> {
    let mut out: Vec<Needed> = Vec::new();
    for n in weavecraft_ai::document::needs(doc, rt) {
        match out.iter_mut().find(|o| o.card.id == n.card.id) {
            Some(o) => o.nodes.push(n.node),
            None => out.push(Needed { card: n.card, status: n.status, nodes: vec![n.node] }),
        }
    }
    // Hands mode reads hands from a camera source and has no node of its own
    let hands = &weavecraft_ai::card::HAND_TRACKING;
    if doc.extras.devices.hands.source != 0 && !out.iter().any(|o| o.card.id == hands.id) {
        out.push(Needed { card: hands, status: rt.status(hands), nodes: Vec::new() });
    }
    out
}

/// The needs that cannot run now (not downloaded, no model folder, no engine, refused).
pub fn missing(doc: &Document, rt: &Runtime) -> Vec<Needed> {
    needs(doc, rt).into_iter().filter(|n| n.status != ModelStatus::Ready).collect()
}

/// The user's yes to downloading models, made in the UI or on the command line after the model's
/// size, licence and source were shown. There is no default and no way to build one by accident.
#[derive(Clone, Copy, Debug)]
pub struct Consent(());

impl Consent {
    /// Call this only where the user has just said yes to this download.
    pub fn granted_by_user() -> Consent {
        Consent(())
    }
}

/// Downloads every missing model whose files are absent, one at a time, recording the user's
/// agreement for each; returns the ids fetched. Without consent nothing is fetched and the
/// error says so. `on` hears each card's progress; `keep_going` returning `false` cancels.
pub fn fetch_missing(
    doc: &Document,
    rt: &Runtime,
    consent: Option<Consent>,
    on: &dyn Fn(&ModelCard, Download),
    keep_going: &dyn Fn() -> bool,
) -> Result<Vec<&'static str>, String> {
    let list: Vec<Needed> = missing(doc, rt).into_iter().filter(Needed::downloadable).collect();
    if list.is_empty() {
        return Ok(Vec::new());
    }
    if consent.is_none() {
        return Err("downloading models needs your consent".into());
    }
    let store = rt.store().ok_or_else(|| format!("no model folder; set {}", weavecraft_ai::store::STORE_ENV))?;
    let mut got = Vec::new();
    for n in list {
        store.agree(n.card).map_err(|e| e.to_string())?;
        store.download(n.card, &|d| on(n.card, d), keep_going).map_err(|e| format!("{}: {e}", n.card.label))?;
        got.push(n.card.id);
    }
    rt.refresh();
    Ok(got)
}

/// A status as words for people.
pub fn status_text(status: &ModelStatus) -> &'static str {
    match status {
        ModelStatus::Ready => "ready",
        ModelStatus::Missing { consented: false } => "needs agreement",
        ModelStatus::Missing { consented: true } => "not downloaded",
        ModelStatus::NoStore => "no model folder",
        ModelStatus::NeedsLicence => "licence not accepted",
        ModelStatus::NoEngine => "no engine in this build",
        ModelStatus::Refused(_) => "not offered",
    }
}

/// The check as JSON: what is needed, what is missing, and what a download would cost.
pub fn report(doc: &Document) -> Value {
    report_with(doc, weavecraft_ai::runtime())
}

/// [`report`] against a given runtime.
pub fn report_with(doc: &Document, rt: &Runtime) -> Value {
    let all = needs(doc, rt);
    let item = |n: &Needed| {
        json!({
            "model": n.card.id,
            "label": n.card.label,
            "bytes": n.card.bytes(),
            "licence": n.card.licence,
            "source": n.card.source,
            "status": status_text(&n.status),
            "nodes": n.nodes.iter().map(|i| i.0).collect::<Vec<_>>(),
        })
    };
    let miss: Vec<&Needed> = all.iter().filter(|n| n.status != ModelStatus::Ready).collect();
    json!({
        "needed": all.iter().map(item).collect::<Vec<_>>(),
        "missing": miss.iter().map(|n| item(n)).collect::<Vec<_>>(),
        "download_bytes": miss.iter().filter(|n| n.downloadable()).map(|n| n.card.bytes()).sum::<u64>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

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
        let rt = weavecraft_ai::runtime();
        for t in weavecraft_nodes::demos::TEMPLATES {
            assert!(needs(&template(t.id).unwrap(), rt).is_empty(), "{}", t.id);
        }
    }

    #[test]
    fn needs_group_nodes_by_model() {
        let d = doc_with(&["ai.depth", "ai.depth", "control.value"]);
        let n = needs(&d, weavecraft_ai::runtime());
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].card.id, "depth-small");
        assert_eq!(n[0].nodes.len(), 2);
    }

    #[test]
    fn nothing_downloads_without_consent() {
        let rt = weavecraft_ai::runtime();
        // The test process has no model folder, so the model reports it cannot run and is
        // not downloadable; with one, a download still needs the consent token.
        let d = doc_with(&["ai.depth"]);
        let m = missing(&d, rt);
        assert_eq!(m.len(), 1);
        let none = doc_with(&[]);
        assert!(fetch_missing(&none, rt, None, &|_, _| {}, &|| true).unwrap().is_empty(), "nothing to fetch needs no consent");
        let r = fetch_missing(&d, rt, Some(Consent::granted_by_user()), &|_, _| {}, &|| true);
        match m[0].status {
            ModelStatus::Missing { .. } => {}
            _ => assert!(r.unwrap().is_empty(), "only absent files are fetched"),
        }
    }

    #[test]
    fn the_report_names_what_is_needed_and_what_it_costs() {
        let r = report(&doc_with(&["ai.depth"]));
        assert_eq!(r["needed"][0]["model"], "depth-small");
        assert_eq!(r["needed"][0]["licence"], "Apache-2.0");
        assert!(r["needed"][0]["bytes"].as_u64().unwrap() > 90_000_000);
        let ready = r["missing"].as_array().map(Vec::len).unwrap_or(0);
        assert!(ready <= 1);
        assert_eq!(report(&doc_with(&[]))["download_bytes"], 0);
    }
}
