//! Which models a document needs, and which of them cannot run yet.
//!
//! Every AI node names its model through its type and its `model` choice ([`card::for_node_choice`]).
//! [`needs`] lists them per node; [`missing`] lists each model once with what stands in its way,
//! so the app can show one prompt that downloads them all after one agreement.

use weavecraft_graph::{Document, NodeId};

use crate::card::{self, ModelCard};
use crate::runtime::{ModelStatus, Runtime};

/// One AI node's model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub node: NodeId,
    pub card: &'static ModelCard,
    pub status: ModelStatus,
}

/// Every AI node in `doc` and the state of its model.
pub fn needs(doc: &Document, rt: &Runtime) -> Vec<Need> {
    doc.graph
        .nodes()
        .filter_map(|n| {
            if !card::model_wanted(&n.kind, &n.params) {
                return None;
            }
            let card = card::for_node_choice(&n.kind, n.params.get("model").copied())?;
            Some(Need { node: n.id, card, status: rt.status(card) })
        })
        .collect()
}

/// Each model the document needs that cannot run now, once, with its status.
pub fn missing(doc: &Document, rt: &Runtime) -> Vec<(&'static ModelCard, ModelStatus)> {
    let mut out: Vec<(&'static ModelCard, ModelStatus)> = Vec::new();
    for n in needs(doc, rt) {
        if n.status != ModelStatus::Ready && !out.iter().any(|(c, _)| c.id == n.card.id) {
            out.push((n.card, n.status));
        }
    }
    // Hands mode reads hands from a camera source with no node of its own
    if doc.extras.devices.hands.source != 0 && !out.iter().any(|(c, _)| c.id == card::HAND_TRACKING.id) {
        let status = rt.status(&card::HAND_TRACKING);
        if status != ModelStatus::Ready {
            out.push((&card::HAND_TRACKING, status));
        }
    }
    out
}

/// The total download, in bytes, of the missing models whose files are absent.
pub fn download_bytes(missing: &[(&'static ModelCard, ModelStatus)]) -> u64 {
    missing.iter().filter(|(_, s)| matches!(s, ModelStatus::Missing { .. } | ModelStatus::NeedsLicence)).map(|(c, _)| c.bytes()).sum()
}
