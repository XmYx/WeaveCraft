//! The Spectral workspace's Batch section (in the Modules pane): runs a repair chain over many
//! files in the background, every channel alike, with an optional loudness target, through
//! `weavecraft_media::batch` (what `weavecraft-cli spectral batch` runs).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::Ui;
use weavecraft_media::batch::{self, Outcome, Plan};
use weavecraft_nodes::analysis::module;
use weavecraft_spectral::assist::Step;

use crate::app::WeaveApp;

/// What each file goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chain {
    /// The repair assistant's proposed fixes for each file.
    Proposed,
    /// The module chosen in the Modules pane, with its settings.
    Module,
    /// No repair, only the loudness target.
    None,
}

impl Chain {
    const ALL: [Chain; 3] = [Chain::Proposed, Chain::Module, Chain::None];

    fn label(self) -> &'static str {
        match self {
            Chain::Proposed => "Each file's proposed fixes",
            Chain::Module => "The chosen module",
            Chain::None => "No repair",
        }
    }
}

enum Msg {
    File(PathBuf, Result<Outcome, String>),
    Done,
}

/// The section's settings and the running batch.
pub struct Batch {
    /// Files and folders, one per line.
    pub inputs: String,
    pub out_dir: String,
    pub chain: Chain,
    pub loudness: bool,
    pub target: f64,
    pub ceiling: f64,
    /// One line per finished file.
    pub results: Vec<(PathBuf, Result<Outcome, String>)>,
    pub total: usize,
    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
}

impl Default for Batch {
    fn default() -> Self {
        Batch {
            inputs: String::new(),
            out_dir: String::new(),
            chain: Chain::Proposed,
            loudness: false,
            target: -23.0,
            ceiling: -1.0,
            results: Vec::new(),
            total: 0,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Batch {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }

    /// The chain step for the chosen module, or why it cannot run in a batch.
    fn module_step(id: &str, values: &module::Values) -> Result<Step, String> {
        let node = match id {
            "declip" => "tool.declip".to_string(),
            other if weavecraft_nodes::def(other).is_some() => other.to_string(),
            _ => return Err(tl!("This module needs a selection or a reference; choose a repair effect for a batch").to_string()),
        };
        let params = if node == "tool.declip" { Vec::new() } else { values.iter().map(|(k, v)| (k.clone(), *v)).collect() };
        Ok(Step { node, params })
    }

    /// Starts the batch in the background; says why not when it cannot start.
    pub fn start(&mut self, module_id: &str, values: &module::Values) -> Result<usize, String> {
        if self.running() {
            return Err(tl!("A batch is already running").to_string());
        }
        let paths: Vec<PathBuf> = self.inputs.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
        let files = batch::inputs(&paths)?;
        if self.out_dir.trim().is_empty() {
            return Err(tl!("Type the folder the results go into").to_string());
        }
        let dir = PathBuf::from(self.out_dir.trim());
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let steps = match self.chain {
            Chain::Proposed => None,
            Chain::Module => Some(vec![Batch::module_step(module_id, values)?]),
            Chain::None if !self.loudness => return Err(tl!("Choose a repair or a loudness target").to_string()),
            Chain::None => Some(Vec::new()),
        };
        let plan = Plan { steps, loudness: self.loudness.then_some((self.target, self.ceiling)) };
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.results.clear();
        self.total = files.len();
        let n = files.len();
        std::thread::Builder::new()
            .name("spectral-batch".into())
            .spawn(move || {
                for f in files {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let r = batch::one(&f, &plan, &dir, &|| cancel.load(Ordering::Relaxed));
                    if tx.send(Msg::File(f, r)).is_err() {
                        return;
                    }
                }
                let _ = tx.send(Msg::Done);
            })
            .map_err(|e| e.to_string())?;
        self.rx = Some(rx);
        Ok(n)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Takes in what the batch finished since the last frame; true when it has just ended.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        loop {
            match rx.try_recv() {
                Ok(Msg::File(f, r)) => self.results.push((f, r)),
                Ok(Msg::Done) | Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    return true;
                }
                Err(TryRecvError::Empty) => return false,
            }
        }
    }

    pub fn failed(&self) -> usize {
        self.results.iter().filter(|r| r.1.is_err()).count()
    }
}

/// The Batch section.
pub fn section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if app.batch.poll() {
        let (done, failed) = (app.batch.results.len(), app.batch.failed());
        app.status = if failed > 0 {
            tlf!("Batch finished: {done} files, {failed} failed", done = done, failed = failed)
        } else {
            tlf!("Batch finished: {done} files", done = done)
        };
    }
    if app.batch.running() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
    egui::CollapsingHeader::new(tl!("Batch")).id_salt("spectral-batch").default_open(false).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Runs a repair over many files, every channel alike, keeping their rate and markers.")).color(pal.weak));
        let l = ui.label(tl!("Files and folders, one per line"));
        ui.add(egui::TextEdit::multiline(&mut app.batch.inputs).desired_rows(2).desired_width(f32::INFINITY).hint_text(tl!("Path of a file or folder")))
            .labelled_by(l.id);
        crate::browse::path_row(ui, tl!("Results folder"), tl!("Path of a folder"), &mut app.batch.out_dir, crate::browse::Pick::Folder);
        egui::ComboBox::from_label(tl!("Repair")).selected_text(tl!(app.batch.chain.label())).show_ui(ui, |ui| {
            for c in Chain::ALL {
                ui.selectable_value(&mut app.batch.chain, c, tl!(c.label()));
            }
        });
        if app.batch.chain == Chain::Module
            && let Some(m) = module::module(app.spectral.mods.id)
        {
            ui.label(egui::RichText::new(tlf!("Module: {name}", name = tl!(m.label.as_str()))).color(pal.text));
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut app.batch.loudness, tl!("Loudness target"));
            ui.add_enabled(app.batch.loudness, egui::Slider::new(&mut app.batch.target, -40.0..=-5.0).suffix(" LUFS").text(tl!("Target")));
            ui.add_enabled(app.batch.loudness, egui::Slider::new(&mut app.batch.ceiling, -9.0..=0.0).suffix(" dBTP").text(tl!("True-peak ceiling")));
        });
        ui.horizontal(|ui| {
            if app.batch.running() {
                ui.label(egui::RichText::new(tlf!("{done} of {total} files", done = app.batch.results.len(), total = app.batch.total)).color(pal.text));
                if ui.button(tl!("Cancel Batch")).clicked() {
                    app.batch.cancel();
                }
            } else if ui.button(tl!("Run Batch")).on_hover_text(tl!("Process every file into the results folder")).clicked() {
                let (id, values) = (app.spectral.mods.id, app.spectral.mods.values.clone());
                app.status = match app.batch.start(id, &values) {
                    Ok(n) => tlf!("Batch started: {count} files", count = n),
                    Err(e) => tlf!("Batch not started: {error}", error = e),
                };
            }
        });
        for (f, r) in &app.batch.results {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let line = match r {
                Ok(o) => {
                    let lufs = o.lufs.map(|l| format!(", {l:.1} LUFS")).unwrap_or_default();
                    tlf!("{file}: {steps} steps, {channels} channels{lufs}", file = name, steps = o.steps.len(), channels = o.channels, lufs = lufs)
                }
                Err(e) => tlf!("{file}: failed: {error}", file = name, error = e),
            };
            ui.label(egui::RichText::new(line).color(if r.is_ok() { pal.text } else { pal.weak }));
        }
    });
}
