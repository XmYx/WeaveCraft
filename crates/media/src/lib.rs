//! Files out and in (layer 4, beside the scheduler's users): everything WeaveCraft writes or reads
//! that is not a `.weave` document by itself.
//!
//! - [`carry`]: a rendered PNG or WAV carries the graph that made it; dropping the file back
//!   restores the graph.
//! - [`sfx`]: sound-effect category names, UCS-shaped file names and the metadata written into
//!   exported WAV files.
//! - [`variations`]: batch-render a patch into numbered, named variations.
//! - [`package`]: a project and its media in one zip for another machine.
//! - [`models`]: which models a document needs and whether they are installed.
//! - [`headless`]: run a document with no window, from the command line or as a service.
//! - [`render`]: the offline render to files the CLI, the MCP tools and the app share.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod carry;
pub mod headless;
pub mod models;
pub mod package;
pub mod render;
pub mod sfx;
pub mod variations;
