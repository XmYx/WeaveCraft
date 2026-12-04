//! The user's agreement to download a model, kept in craft-ai-core's consent ledger.
//!
//! A download tells the model's host which file this computer fetches, so it is treated like any
//! request to a remote connection: one [`Disclosure`] per model (its own connection id, so
//! withdrawing one model's agreement leaves the others), the capability `model.download`, the
//! host(s) as the destination, and the model's name as the one thing sent. Nothing is downloaded
//! while the ledger says the user must be asked.

use craft_ai_core::{AppId, CapabilityId, ConnectionId, ConsentLedger, Disclosure, Locality};

use crate::card::ModelCard;

/// The app id agreements are recorded under.
pub const APP: &str = "weavecraft";
/// The capability a download is.
pub const CAPABILITY: &str = "model.download";

/// The connection id for one model's downloads.
pub fn connection(card: &ModelCard) -> Option<ConnectionId> {
    ConnectionId::new(format!("weavecraft-models:{}", card.id)).ok()
}

/// `scheme://host` of a URL, or the URL itself when it has no host part.
fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split('/').next().unwrap_or_default()),
        None => url.to_string(),
    }
}

/// What downloading `card` discloses, or `None` for a card whose id cannot be recorded.
pub fn disclosure(card: &ModelCard) -> Option<Disclosure> {
    let mut hosts: Vec<String> = card.files.iter().map(|f| origin(f.url)).collect();
    hosts.sort();
    hosts.dedup();
    Some(Disclosure {
        app: AppId::new(APP).ok()?,
        connection: connection(card)?,
        capability: CapabilityId::parse(CAPABILITY).ok()?,
        locality: Locality::Remote,
        destination: hosts.join(" "),
        items: Vec::new(),
        param_names: vec!["model".into()],
    })
}

/// Unix seconds now, for the ledger's expiry checks.
pub fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

/// Whether the user must be asked before `card` downloads.
pub fn needs_consent(ledger: &ConsentLedger, card: &ModelCard) -> bool {
    disclosure(card).is_none_or(|d| ledger.needs_consent(&d, now()))
}

/// Records the user's agreement to download `card`. `false` when the card cannot be recorded.
pub fn grant(ledger: &mut ConsentLedger, card: &ModelCard) -> bool {
    match disclosure(card) {
        Some(d) => {
            ledger.grant(&d);
            true
        }
        None => false,
    }
}

/// Withdraws the agreement for `card`.
pub fn withdraw(ledger: &mut ConsentLedger, card: &ModelCard) {
    if let (Ok(app), Some(c)) = (AppId::new(APP), connection(card)) {
        ledger.revoke(&app, &c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::DEPTH_SMALL;

    #[test]
    fn a_model_downloads_only_after_agreement() {
        let mut ledger = ConsentLedger::default();
        assert!(needs_consent(&ledger, &DEPTH_SMALL));
        assert!(grant(&mut ledger, &DEPTH_SMALL));
        assert!(!needs_consent(&ledger, &DEPTH_SMALL));
        withdraw(&mut ledger, &DEPTH_SMALL);
        assert!(needs_consent(&ledger, &DEPTH_SMALL));
    }

    #[test]
    fn agreement_is_per_model() {
        let mut ledger = ConsentLedger::default();
        grant(&mut ledger, &DEPTH_SMALL);
        let other = ModelCard { id: "other-model", ..DEPTH_SMALL };
        assert!(needs_consent(&ledger, &other));
    }

    #[test]
    fn the_destination_is_the_host() {
        let d = disclosure(&DEPTH_SMALL).unwrap();
        assert_eq!(d.destination, "https://huggingface.co");
        assert_eq!(d.locality, Locality::Remote);
    }
}
