//! WeaveCraft's model runtime (between the format and the node families in the layer order): what
//! a model is, whether the user may and did agree to fetch it, where its files live, and how a job
//! runs on the AI clock and lands as a timestamped frame.
//!
//! - [`card`]: the allowlisted [`ModelCard`]s. Every card names its licence (an SPDX expression
//!   checked against the house allowlist), its terms, the published paper and the files it needs,
//!   pinned by URL and SHA-256. A card whose licence or terms fail is never offered.
//! - [`consent`] and [`store`]: nothing is bundled or committed. A model's files download on demand
//!   into the [`ModelStore`] only after the user agreed, and the agreement is kept in
//!   craft-ai-core's consent ledger, one per model.
//! - [`runtime`]: engines register [`Runner`]s (the Burn engine is `weavecraft-ai-burn`); a node
//!   asks for a [`Lane`] and submits [`Request`]s to it. Jobs for one model run one at a time on its
//!   own worker thread, never on a clock thread; a newer request replaces one still waiting
//!   (latest wins), and each result is a [`Frame`] stamped with the transport time of its input,
//!   held until the next one arrives (docs/SPEC.md §2.2).
//! - [`document`]: which models a document needs and which of them are missing, so the app can
//!   offer one consented download for all of them.
//! - [`remote`]: models behind a web API: a local image server, and optional cloud models that
//!   share one endpoint and one key held in memory only.
//!
//! A missing model, a refused licence or a failed run is an error state on the lane (and so on
//! the node), never a quiet fallback (docs/SPEC.md §8).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod card;
pub mod consent;
pub mod document;
pub mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod licence;
pub mod media;
pub mod remote;
pub mod runtime;
pub mod store;

pub use card::{Family, ModelCard, ModelFile, Terms, catalog, licence_allowed};
pub use error::AiError;
pub use licence::LicenceBook;
pub use media::{Field, Input, Output, Picture, Prompt, Request, Sound};
pub use runtime::{Frame, Lane, LaneState, Loaded, ModelStatus, RunCx, Runner, Runtime, runtime};
pub use store::{Download, ModelStore};

#[cfg(test)]
mod tests;
