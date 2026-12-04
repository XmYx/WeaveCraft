//! A stand-in engine for tests in this crate and the ones above it: no files, no weights, the
//! same lanes and frames as a real model.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::card::{Family, ModelCard, ModelFile, Terms};
use crate::error::AiError;
use crate::media::{Field, Output, Request};
use crate::runtime::{Loaded, RunCx, Runner};

/// A card for tests (not in the catalog).
pub const FAKE: ModelCard = ModelCard {
    id: "fake-echo",
    label: "AI Echo",
    capability: "test.echo",
    family: Family::Text,
    licence: "MIT",
    licence_url: "https://opensource.org/license/mit",
    terms: Terms::Open,
    restrictions: "",
    source: "https://example.com/fake",
    paper: "none",
    credit: "none",
    files: &[ModelFile {
        name: "none.bin",
        url: "https://example.com/none.bin",
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        bytes: 1,
    }],
    engine: "test",
    nodes: &[],
    memory_mb: 0,
};

/// What the stand-in does on a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behaviour {
    /// Answers: a picture's brightness as a field, a sound's level as a one-number vector, the
    /// text's length otherwise.
    Echo,
    Fail,
    Panic,
}

/// A runner for any card that needs no files.
pub struct Echo {
    pub card: &'static ModelCard,
    pub delay: Duration,
    pub behaviour: Behaviour,
}

impl Echo {
    pub fn new(card: &'static ModelCard) -> Arc<Echo> {
        Arc::new(Echo { card, delay: Duration::ZERO, behaviour: Behaviour::Echo })
    }

    pub fn with(card: &'static ModelCard, delay: Duration, behaviour: Behaviour) -> Arc<Echo> {
        Arc::new(Echo { card, delay, behaviour })
    }
}

impl Runner for Echo {
    fn card(&self) -> &'static ModelCard {
        self.card
    }

    fn load(&self, _files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
        Ok(Box::new(EchoModel { delay: self.delay, behaviour: self.behaviour }))
    }

    fn needs_files(&self) -> bool {
        false
    }
}

struct EchoModel {
    delay: Duration,
    behaviour: Behaviour,
}

impl Loaded for EchoModel {
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
        let steps = 10u32;
        for i in 0..steps {
            cx.check()?;
            std::thread::sleep(self.delay / steps);
            cx.progress((i * 10) as u8);
        }
        match self.behaviour {
            Behaviour::Fail => return Err(AiError::Run { label: "AI Echo".into(), why: "asked to fail".into() }),
            #[allow(clippy::panic)]
            Behaviour::Panic => panic!("the stand-in engine was asked to panic"),
            Behaviour::Echo => {}
        }
        if let Some(p) = request.picture() {
            let values = p.rgba.iter().map(|c| (c[0] + c[1] + c[2]) / 3.0).collect();
            return Ok(Output::Field(Arc::new(Field::new(p.width, p.height, values)?)));
        }
        if let Some(s) = request.sound() {
            let rms = (s.samples.iter().map(|v| v * v).sum::<f32>() / s.samples.len().max(1) as f32).sqrt();
            return Ok(Output::Vector(Arc::from(vec![rms])));
        }
        Ok(Output::Vector(Arc::from(vec![request.text().map_or(0.0, |t| t.len() as f32)])))
    }
}
