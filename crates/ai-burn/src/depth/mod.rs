//! AI Depth: relative depth from one picture, on the depth card (`weavecraft_ai::card::DEPTH_SMALL`).
//!
//! The picture is resized so its shorter side is the request's `detail` (default 518, the size the
//! model was trained at) and both sides are multiples of the 14-pixel patch, normalised with the
//! ImageNet mean and deviation, run through [`net::DepthNet`], and the result resized back to the
//! picture's size. The output is relative inverse depth: larger is nearer, with no unit.

pub mod net;

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::DEPTH_SMALL;
use weavecraft_ai::{AiError, Field, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::weights::fill;
use net::{Config, DepthNet};

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
/// The shorter side the model was trained at.
pub const DETAIL: f64 = 518.0;
/// The longest side a run uses, whatever the detail: work grows with the square of it.
const MAX_SIDE: usize = 1400;

/// The engine's runner for the depth card.
pub struct DepthRunner;

impl Runner for DepthRunner {
    fn card(&self) -> &'static ModelCard {
        &DEPTH_SMALL
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let label = DEPTH_SMALL.label.to_string();
        let path = files.first().ok_or_else(|| AiError::Load { label: label.clone(), why: "no weights file".into() })?;
        let (device, place) = pick();
        let net = guarded(|| DepthNet::new(&Config::SMALL, &device))
            .ok_or_else(|| AiError::Load { label: label.clone(), why: "the graphics layer stopped".into() })?;
        let net = fill(net, path).map_err(|why| AiError::Load { label, why })?;
        log::info!("AI Depth loaded on the {place}");
        Ok(Box::new(Depth { net, device, place }))
    }
}

struct Depth {
    net: DepthNet,
    device: Device,
    place: &'static str,
}

/// The model's input size for a picture: shorter side near `detail`, both sides multiples of
/// the patch, the longer side at most [`MAX_SIDE`].
pub fn input_size(width: u32, height: u32, detail: f64) -> (usize, usize) {
    let patch = Config::SMALL.patch as f64;
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let detail = if detail.is_finite() { detail.clamp(140.0, 1036.0) } else { DETAIL };
    let mut scale = detail / w.min(h);
    if w.max(h) * scale > MAX_SIDE as f64 {
        scale = MAX_SIDE as f64 / w.max(h);
    }
    let side = |v: f64| (((v * scale) / patch).round().max(1.0) * patch) as usize;
    (side(w), side(h))
}

/// The picture as normalised `[1, 3, h, w]` planes.
fn planes(p: &Picture, w: usize, h: usize) -> Vec<f32> {
    let small = p.resized(w as u32, h as u32);
    let mut out = vec![0.0f32; 3 * w * h];
    for (i, px) in small.rgba.iter().enumerate() {
        for c in 0..3 {
            if let Some(slot) = out.get_mut(c * w * h + i) {
                *slot = (px[c].clamp(0.0, 1.0) - MEAN[c]) / STD[c];
            }
        }
    }
    out
}

impl Depth {
    fn infer(&self, p: &Picture, detail: f64) -> Result<Field, String> {
        let (w, h) = input_size(p.width, p.height, detail);
        let data = planes(p, w, h);
        let values = guarded(|| {
            let x = Tensor::<4>::from_data(TensorData::new(data, [1, 3, h, w]), &self.device);
            self.net.forward(x, &Config::SMALL).into_data().try_to_vec::<f32>().ok()
        })
        .flatten()
        .ok_or("the engine stopped while running")?;
        let field = Field::new(w as u32, h as u32, values).map_err(|e| e.to_string())?;
        Ok(field.resized(p.width, p.height))
    }
}

impl Loaded for Depth {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let picture = request.picture().ok_or_else(|| AiError::input("AI Depth needs a picture"))?;
        cx.check()?;
        let detail = request.get("detail", DETAIL, 140.0, 1036.0);
        let field = self.infer(picture, detail).map_err(|why| AiError::Run { label: DEPTH_SMALL.label.into(), why })?;
        Ok(Output::Field(Arc::new(field)))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests;
