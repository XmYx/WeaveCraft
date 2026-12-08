//! AI Motion: optical flow between two frames, on the motion card (`weavecraft_ai::card::MOTION`).
//!
//! The request carries two pictures, the previous frame and the current one. Both are resized to
//! the model's input size (sides multiples of 16, the longer at most [`MAX_SIDE`], never enlarged
//! beyond the picture except to reach [`MIN_SIDE`]), handed to [`net::FlowNet`] as BGR in 0..1 as
//! the published weights expect, and the flow comes back as two fields, the motion across (x) and
//! down (y), in the first picture's own pixels, on a grid covering that picture (the grid is the
//! model's input size, not the picture's).

pub mod net;

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::MOTION;
use weavecraft_ai::{AiError, Field, Input, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::weights::fill_skipping;
use net::{FlowNet, ITERS_S8, ITERS_S16, REMAP, SKIP, STRIDE};

/// The longest side a run uses: the correlation volume at 1/8 grows with the fourth power of it.
pub const MAX_SIDE: usize = 768;
/// The shortest side a run uses.
pub const MIN_SIDE: usize = 64;
/// The largest motion a run may report, in picture pixels; anything wilder is model noise.
const MAX_MOTION: f32 = 4096.0;

/// The engine's runner for the motion card.
pub struct FlowRunner;

impl Runner for FlowRunner {
    fn card(&self) -> &'static ModelCard {
        &MOTION
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let label = MOTION.label.to_string();
        let path = files.first().ok_or_else(|| AiError::Load { label: label.clone(), why: "no weights file".into() })?;
        let (device, place) = pick();
        let net = guarded(|| FlowNet::new(&device)).ok_or_else(|| AiError::Load { label: label.clone(), why: "the graphics layer stopped".into() })?;
        let net = fill_skipping(net, path, &REMAP, &SKIP).map_err(|why| AiError::Load { label, why })?;
        log::info!("AI Motion loaded on the {place}");
        Ok(Box::new(Motion { net, device, place }))
    }
}

pub(crate) struct Motion {
    pub(crate) net: FlowNet,
    pub(crate) device: Device,
    pub(crate) place: &'static str,
}

/// The model's input size for a picture: sides multiples of 16, the longer at most [`MAX_SIDE`].
pub fn input_size(width: u32, height: u32) -> (usize, usize) {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (MAX_SIDE as f64 / w.max(h)).min(1.0);
    let side = |v: f64| ((((v * scale) / STRIDE as f64).round() as usize) * STRIDE).clamp(MIN_SIDE, MAX_SIDE);
    (side(w), side(h))
}

/// The picture as `[1, 3, h, w]` planes in blue, green, red order.
fn planes(p: &Picture, w: usize, h: usize) -> Vec<f32> {
    let small = p.resized(w as u32, h as u32);
    let mut out = vec![0.0f32; 3 * w * h];
    for (i, px) in small.rgba.iter().enumerate() {
        for (c, src) in [2usize, 1, 0].into_iter().enumerate() {
            if let Some(slot) = out.get_mut(c * w * h + i) {
                *slot = px[src].clamp(0.0, 1.0);
            }
        }
    }
    out
}

/// The motion fields across and down, `w × h` each, in the input's pixels, from the network's
/// `[1, 2, h, w]` output in its own pixels. Non-finite or wild values become no motion.
pub fn fields(values: &[f32], w: usize, h: usize, sx: f32, sy: f32) -> Result<(Field, Field), String> {
    let n = w * h;
    if values.len() != 2 * n {
        return Err("the model returned a flow of the wrong size".into());
    }
    let clean = |v: f32, s: f32| {
        let m = v * s;
        if m.is_finite() && m.abs() <= MAX_MOTION { m } else { 0.0 }
    };
    let u = values.iter().take(n).map(|v| clean(*v, sx)).collect();
    let v = values.iter().skip(n).map(|v| clean(*v, sy)).collect();
    let field = |vals| Field::new(w as u32, h as u32, vals).map_err(|e| e.to_string());
    Ok((field(u)?, field(v)?))
}

impl Motion {
    /// The flow from `a` to `b` (two fields, across and down, in `a`'s pixels).
    pub(crate) fn infer(&self, a: &Picture, b: &Picture, cx: &RunCx) -> Result<(Field, Field), AiError> {
        let label = || MOTION.label.to_string();
        let (w, h) = input_size(a.width, a.height);
        let (pa, pb) = (planes(a, w, h), planes(b, w, h));
        let total = (ITERS_S16 + ITERS_S8) as f64;
        let values = guarded(|| {
            let x0 = Tensor::<4>::from_data(TensorData::new(pa, [1, 3, h, w]), &self.device);
            let x1 = Tensor::<4>::from_data(TensorData::new(pb, [1, 3, h, w]), &self.device);
            let mut step = |i: usize| {
                cx.progress(((i as f64 / total) * 100.0) as u8);
                !cx.cancelled()
            };
            self.net.forward(x0, x1, &mut step).map(|f| f.into_data().try_to_vec::<f32>().ok())
        });
        cx.check()?;
        let values = values.flatten().flatten().ok_or_else(|| AiError::Run { label: label(), why: "the engine stopped while running".into() })?;
        let (sx, sy) = (a.width as f32 / w as f32, a.height as f32 / h as f32);
        fields(&values, w, h, sx, sy).map_err(|why| AiError::Run { label: label(), why })
    }
}

/// The two pictures of a request: previous and current frame, the same size.
fn pair(request: &Request) -> Result<(&Arc<Picture>, &Arc<Picture>), AiError> {
    let mut pictures = request.inputs.iter().filter_map(|i| match i {
        Input::Picture(p) => Some(p),
        _ => None,
    });
    match (pictures.next(), pictures.next()) {
        (Some(a), Some(b)) if (a.width, a.height) == (b.width, b.height) => Ok((a, b)),
        (Some(_), Some(_)) => Err(AiError::input("AI Motion needs two frames of the same size")),
        _ => Err(AiError::input("AI Motion needs two frames")),
    }
}

impl Loaded for Motion {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let (a, b) = pair(request)?;
        cx.check()?;
        let (u, v) = self.infer(a, b, cx)?;
        Ok(Output::Many(vec![Output::Field(Arc::new(u)), Output::Field(Arc::new(v))]))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests;
