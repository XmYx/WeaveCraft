//! AI Select: promptable segmentation on the select cards (`weavecraft_ai::card::SELECT_FAST`,
//! `SELECT`). Clicks in 0..1 of the picture include (or exclude) what is under them; the result
//! is a soft mask at the picture's size (the model's probability per pixel).
//!
//! The image encoder, the slow part, runs once per picture: the model keeps the last picture's
//! embedding, so moving a click or adding one only reruns the small decoder.

pub mod net;

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::{SELECT, SELECT_FAST};
use weavecraft_ai::{AiError, Field, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::weights::fill;
use net::{Config, MASK_SIDE, SIDE, Sam};

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// The runner for one select card.
pub struct SelectRunner {
    pub card: &'static ModelCard,
    pub config: Config,
}

impl SelectRunner {
    pub fn fast() -> SelectRunner {
        SelectRunner { card: &SELECT_FAST, config: Config::SLIM }
    }

    pub fn base() -> SelectRunner {
        SelectRunner { card: &SELECT, config: Config::BASE }
    }
}

impl Runner for SelectRunner {
    fn card(&self) -> &'static ModelCard {
        self.card
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let label = self.card.label.to_string();
        let path = files.first().ok_or_else(|| AiError::Load { label: label.clone(), why: "no weights file".into() })?;
        let (device, place) = pick();
        let net =
            guarded(|| Sam::new(&self.config, &device)).ok_or_else(|| AiError::Load { label: label.clone(), why: "the graphics layer stopped".into() })?;
        let net = fill(net, path).map_err(|why| AiError::Load { label: label.clone(), why })?;
        let pe = guarded(|| net.image_pe(&device)).ok_or_else(|| AiError::Load { label, why: "the graphics layer stopped".into() })?;
        log::info!("{} loaded on the {place}", self.card.label);
        Ok(Box::new(Select { card: self.card, net, pe, device, place, cached: None }))
    }
}

/// The last picture's embedding.
struct Cached {
    key: u64,
    embedding: Tensor<4>,
    /// The picture's size inside the 1024 × 1024 input.
    inner: (usize, usize),
}

struct Select {
    card: &'static ModelCard,
    net: Sam,
    pe: Tensor<4>,
    device: Device,
    place: &'static str,
    cached: Option<Cached>,
}

/// The picture's size inside the encoder's input: its longer side becomes 1024.
pub fn inner_size(width: u32, height: u32) -> (usize, usize) {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let s = SIDE as f64 / w.max(h);
    (((w * s).round() as usize).clamp(1, SIDE), ((h * s).round() as usize).clamp(1, SIDE))
}

/// The picture resized into the top-left of a zero-padded, normalised 1024 × 1024 input.
fn planes(p: &Picture, w: usize, h: usize) -> Vec<f32> {
    let small = p.resized(w as u32, h as u32);
    let mut out = vec![0.0f32; 3 * SIDE * SIDE];
    for y in 0..h {
        for x in 0..w {
            let Some(px) = small.rgba.get(y * w + x) else { continue };
            for c in 0..3 {
                if let Some(slot) = out.get_mut(c * SIDE * SIDE + y * SIDE + x) {
                    *slot = (px[c].clamp(0.0, 1.0) - MEAN[c]) / STD[c];
                }
            }
        }
    }
    out
}

fn sigmoid(v: f32) -> f32 {
    1.0 / (1.0 + (-v).exp())
}

impl Select {
    fn run_picture(&mut self, p: &Picture, clicks: &[(f32, f32, bool)], cx: &RunCx) -> Result<Field, String> {
        let key = p.fingerprint();
        if self.cached.as_ref().is_none_or(|c| c.key != key) {
            let (w, h) = inner_size(p.width, p.height);
            let data = planes(p, w, h);
            let embedding = guarded(|| {
                let x = Tensor::<4>::from_data(TensorData::new(data, [1, 3, SIDE, SIDE]), &self.device);
                let e = self.net.embed(x);
                // Reading one value waits for the card, so a failure shows here.
                e.clone().narrow(1, 0, 1).narrow(2, 0, 1).narrow(3, 0, 1).into_data().try_to_vec::<f32>().ok().map(|_| e)
            })
            .flatten()
            .ok_or("the engine stopped while looking at the picture")?;
            self.cached = Some(Cached { key, embedding, inner: (w, h) });
        }
        cx.check().map_err(|e| e.to_string())?;
        let Some(cached) = self.cached.as_ref() else { return Err("no picture".into()) };
        let (w, h) = cached.inner;
        let sx = w as f32;
        let sy = h as f32;
        let points: Vec<(f32, f32)> = clicks.iter().map(|&(x, y, _)| (x.clamp(0.0, 1.0) * sx, y.clamp(0.0, 1.0) * sy)).collect();
        let labels: Vec<i64> = clicks.iter().map(|&(_, _, inc)| i64::from(inc)).collect();
        let (masks, scores) = guarded(|| {
            let (m, s) = self.net.decode(cached.embedding.clone(), self.pe.clone(), &points, &labels, &self.device);
            (m.into_data().try_to_vec::<f32>().ok(), s.into_data().try_to_vec::<f32>().ok())
        })
        .ok_or("the engine stopped while reading the clicks")?;
        let (Some(masks), Some(scores)) = (masks, scores) else { return Err("the engine returned nothing".into()) };
        let side = MASK_SIDE * MASK_SIDE;
        let best = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i);
        let logits = masks.get(best * side..(best + 1) * side).ok_or("the engine returned a mask of the wrong size")?;
        // The low-resolution mask covers the padded input; keep the picture's part, then scale.
        let (cw, ch) = ((w * MASK_SIDE).div_ceil(SIDE).max(1), (h * MASK_SIDE).div_ceil(SIDE).max(1));
        let mut crop = Vec::with_capacity(cw * ch);
        for y in 0..ch {
            for x in 0..cw {
                crop.push(sigmoid(logits.get(y * MASK_SIDE + x).copied().unwrap_or(-20.0)));
            }
        }
        let field = Field::new(cw as u32, ch as u32, crop).map_err(|e| e.to_string())?;
        Ok(field.resized(p.width, p.height))
    }
}

impl Loaded for Select {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let label = self.card.label;
        let picture = request.picture().ok_or_else(|| AiError::input(format!("{label} needs a picture")))?.clone();
        let clicks: Vec<(f32, f32, bool)> = request.prompts().iter().map(|p| (p.x, p.y, p.include)).collect();
        if clicks.is_empty() {
            return Err(AiError::input("click on what you want to select"));
        }
        cx.check()?;
        let field = self.run_picture(&picture, &clicks, cx).map_err(|why| AiError::Run { label: label.into(), why })?;
        Ok(Output::Field(Arc::new(field)))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests;
