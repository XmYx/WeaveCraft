//! AI Image: pictures from a denoising diffusion model (Ho et al. 2020), sampled with DDIM (Song,
//! Meng and Ermon, *Denoising Diffusion Implicit Models*, ICLR 2021) in a few steps.
//!
//! - From noise, it makes a new picture in the model's subject.
//! - From a picture (`strength` below 1), it noises the picture part of the way and denoises it
//!   back (SDEdit, Meng et al. 2022), so the result keeps the picture's layout and colours.
//!
//! Every run is repeatable: the noise comes from the request's seed.

pub mod unet;

use std::path::PathBuf;
use std::sync::Arc;

use burn::tensor::{Device, Tensor, TensorData};
use weavecraft_ai::card::IMAGE_CATS;
use weavecraft_ai::{AiError, Loaded, ModelCard, Output, Picture, Request, RunCx, Runner};

use crate::device::{guarded, pick};
use crate::weights::fill;
use unet::{Config, UNet};

/// The training schedule: 1000 steps, betas linear from 1e-4 to 0.02.
const TRAIN_STEPS: usize = 1000;
/// The side the model was trained at.
pub const SIDE: usize = 256;

/// The runner for the cat-picture card.
pub struct ImageRunner;

impl Runner for ImageRunner {
    fn card(&self) -> &'static ModelCard {
        &IMAGE_CATS
    }

    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        let label = IMAGE_CATS.label.to_string();
        let path = files.first().ok_or_else(|| AiError::Load { label: label.clone(), why: "no weights file".into() })?;
        let (device, place) = pick();
        let net = guarded(|| UNet::new(&Config::DDPM_256, &device))
            .ok_or_else(|| AiError::Load { label: label.clone(), why: "the graphics layer stopped".into() })?;
        let net = fill(net, path).map_err(|why| AiError::Load { label, why })?;
        log::info!("AI Image loaded on the {place}");
        Ok(Box::new(Diffusion { net, device, place, schedule: schedule() }))
    }
}

/// ᾱ_t for every training step.
pub fn schedule() -> Vec<f64> {
    let mut out = Vec::with_capacity(TRAIN_STEPS);
    let mut acc = 1.0f64;
    for i in 0..TRAIN_STEPS {
        let beta = 1e-4 + (0.02 - 1e-4) * i as f64 / (TRAIN_STEPS - 1) as f64;
        acc *= 1.0 - beta;
        out.push(acc);
    }
    out
}

/// The DDIM timesteps for `steps` steps, noisiest first, starting `strength` of the way in.
pub fn timesteps(steps: usize, strength: f64) -> Vec<usize> {
    let steps = steps.clamp(1, TRAIN_STEPS);
    let ratio = TRAIN_STEPS / steps;
    let all: Vec<usize> = (0..steps).map(|i| i * ratio).rev().collect();
    let strength = if strength.is_finite() { strength.clamp(0.0, 1.0) } else { 1.0 };
    let keep = ((steps as f64 * strength).round() as usize).clamp(1, steps);
    all.into_iter().skip(steps - keep).collect()
}

/// Repeatable standard-normal noise (xorshift64* and Box–Muller).
pub fn noise(seed: u64, n: usize) -> Vec<f32> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = || {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        ((s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    let mut out = Vec::with_capacity(n + 1);
    while out.len() < n {
        let (u1, u2) = (next(), next());
        let r = (-2.0 * u1.ln()).sqrt();
        let a = std::f64::consts::TAU * u2;
        out.push((r * a.cos()) as f32);
        out.push((r * a.sin()) as f32);
    }
    out.truncate(n);
    out
}

struct Diffusion {
    net: UNet,
    device: Device,
    place: &'static str,
    schedule: Vec<f64>,
}

impl Diffusion {
    fn sample(&self, init: Option<&Picture>, strength: f64, steps: usize, seed: u64, cx: &RunCx) -> Result<Picture, AiError> {
        let label = IMAGE_CATS.label;
        let fail = |why: &str| AiError::Run { label: label.into(), why: why.into() };
        let n = 3 * SIDE * SIDE;
        let eps0 = noise(seed, n);
        let strength = if init.is_some() { strength } else { 1.0 };
        let ts = timesteps(steps, strength);
        let ratio = TRAIN_STEPS / steps.clamp(1, TRAIN_STEPS);
        let first = ts.first().copied().unwrap_or(0);
        let a0 = self.schedule.get(first).copied().unwrap_or(1.0);
        // The start: pure noise, or the picture noised to the first step.
        let x: Vec<f32> = match init {
            Some(p) => {
                let small = p.resized(SIDE as u32, SIDE as u32);
                let mut v = vec![0.0f32; n];
                for (i, px) in small.rgba.iter().enumerate() {
                    for (c, channel) in px.iter().take(3).enumerate() {
                        let at = c * SIDE * SIDE + i;
                        if let (Some(slot), Some(e)) = (v.get_mut(at), eps0.get(at)) {
                            let x0 = f64::from(channel.clamp(0.0, 1.0)) * 2.0 - 1.0;
                            *slot = (a0.sqrt() * x0 + (1.0 - a0).sqrt() * f64::from(*e)) as f32;
                        }
                    }
                }
                v
            }
            None => eps0,
        };
        let mut x = Tensor::<4>::from_data(TensorData::new(x, [1, 3, SIDE, SIDE]), &self.device);
        let total = ts.len().max(1);
        for (k, &t) in ts.iter().enumerate() {
            cx.check()?;
            let a_t = self.schedule.get(t).copied().unwrap_or(1.0);
            let a_prev = if t >= ratio { self.schedule.get(t - ratio).copied().unwrap_or(1.0) } else { 1.0 };
            let eps = guarded(|| self.net.forward(x.clone(), t as f32)).ok_or_else(|| fail("the engine stopped while denoising"))?;
            let x0 = (x.clone() - eps.clone().mul_scalar((1.0 - a_t).sqrt())).div_scalar(a_t.sqrt()).clamp(-1.0, 1.0);
            x = x0.mul_scalar(a_prev.sqrt()) + eps.mul_scalar((1.0 - a_prev).sqrt());
            cx.progress(((k + 1) * 100 / total) as u8);
        }
        let v = guarded(|| x.into_data().try_to_vec::<f32>().ok()).flatten().ok_or_else(|| fail("the engine returned nothing"))?;
        let mut rgba = Vec::with_capacity(SIDE * SIDE);
        for i in 0..SIDE * SIDE {
            let ch = |c: usize| ((v.get(c * SIDE * SIDE + i).copied().unwrap_or(0.0) + 1.0) * 0.5).clamp(0.0, 1.0);
            rgba.push([ch(0), ch(1), ch(2), 1.0]);
        }
        Picture::new(SIDE as u32, SIDE as u32, rgba)
    }
}

impl Loaded for Diffusion {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let steps = request.get("steps", 20.0, 1.0, 200.0) as usize;
        let strength = request.get("strength", 0.6, 0.0, 1.0);
        let p = self.sample(request.picture().map(|p| &**p), strength, steps, request.seed, cx)?;
        Ok(Output::Picture(Arc::new(p)))
    }

    fn device(&self) -> &str {
        self.place
    }
}

#[cfg(test)]
mod tests;
