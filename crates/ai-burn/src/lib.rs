//! WeaveCraft's Burn engine: model architectures written from their papers, run on any graphics
//! card through wgpu (Vulkan, Metal, DirectX 12) or on the processor when none answers.
//!
//! Weights are the publishers' own files, read as they are at load time (`.safetensors`, and for
//! the models published only so, a TFLite bundle: [`tflite`]); nothing is converted or hosted
//! by us, and nothing is committed (docs/SPEC.md §8). Each architecture
//! names its parameters exactly as the publisher's checkpoint does, so a load is complete or
//! refused, never half-filled.
//!
//! An app calls [`install`] once at start-up; the runtime in `weavecraft-ai` then runs the models
//! on their own worker threads.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod depth;
pub mod device;
pub mod faces;
pub mod flow;
pub mod hands;
pub mod image;
pub mod nn;
pub mod segment;
pub mod stems;
mod tflite;
mod weights;

#[cfg(test)]
mod testutil;

use std::sync::Arc;

use weavecraft_ai::{AiError, Runtime};

/// Registers every Burn model with `rt`.
pub fn install(rt: &Runtime) -> Result<(), AiError> {
    rt.register(Arc::new(depth::DepthRunner))?;
    rt.register(Arc::new(segment::SelectRunner::fast()))?;
    rt.register(Arc::new(segment::SelectRunner::base()))?;
    rt.register(Arc::new(image::ImageRunner))?;
    rt.register(Arc::new(stems::StemsRunner))?;
    rt.register(Arc::new(hands::HandsRunner))?;
    rt.register(Arc::new(flow::FlowRunner))?;
    rt.register(Arc::new(faces::FacesRunner))?;
    Ok(())
}
