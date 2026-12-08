//! The Run Queue panel: offline renders lined up and run one after another in the background
//! (`weavecraft_media::queue`, the same queue as `weavecraft-cli queue`). Add the open document or
//! saved files with a number of takes and a length; **Run** starts the queue, **Cancel** stops it
//! between audio blocks and drops the rest. With **Re-run on save**, each file in the list (and
//! the open document once it has a file) renders again whenever it is saved. **Free model memory**
//! lets the AI models go after each job.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use egui::Ui;
use weavecraft_graph::Document;
use weavecraft_media::queue::{self, Done, Job as RenderJob, Queue, Watched};

use crate::app::WeaveApp;
use crate::state::Job;

/// One line of the queue.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// The saved file it renders (watched when re-running on save); `None` for a copy of the
    /// open document taken when it was added.
    pub file: Option<PathBuf>,
    pub doc: Document,
    pub takes: usize,
    pub seconds: f64,
}

/// What the Run Queue panel keeps.
pub struct QueueUi {
    pub entries: Vec<Entry>,
    pub dir: String,
    pub takes: usize,
    pub seconds: f64,
    pub add_path: String,
    pub free_models: bool,
    pub watch: bool,
    watched: Vec<Watched>,
    pub job: Option<Job<Vec<Done>>>,
    cancel: Option<Arc<AtomicBool>>,
    /// Jobs finished in the running batch, and how many it has.
    pub finished: Arc<AtomicUsize>,
    pub running_total: usize,
    pub done: Vec<Done>,
}

impl Default for QueueUi {
    fn default() -> Self {
        QueueUi {
            entries: Vec::new(),
            dir: std::env::temp_dir().join("weavecraft-queue").display().to_string(),
            takes: 1,
            seconds: 4.0,
            add_path: String::new(),
            free_models: false,
            watch: false,
            watched: Vec::new(),
            job: None,
            cancel: None,
            finished: Arc::new(AtomicUsize::new(0)),
            running_total: 0,
            done: Vec::new(),
        }
    }
}

impl QueueUi {
    /// (jobs finished, jobs in the running batch), while one runs.
    pub fn progress(&self) -> Option<(usize, usize)> {
        self.job.as_ref().map(|_| (self.finished.load(Ordering::Relaxed), self.running_total))
    }
}

/// Adds the open document as it is now.
pub fn add_open(app: &mut WeaveApp) {
    let doc = app.session.document().clone();
    let q = &mut app.ui.run_queue;
    let file = app.session.path().map(std::path::Path::to_path_buf);
    q.entries.push(Entry { name: doc.title.clone(), file, doc, takes: q.takes, seconds: q.seconds });
}

/// Adds a saved document file.
pub fn add_file(app: &mut WeaveApp, path: &str) -> Result<(), String> {
    let path = PathBuf::from(path.trim());
    let doc = weavecraft_format::load(&path).map_err(|e| e.to_string())?;
    let q = &mut app.ui.run_queue;
    let name = path.file_stem().map_or_else(|| doc.title.clone(), |s| s.to_string_lossy().into_owned());
    q.entries.push(Entry { name, file: Some(path), doc, takes: q.takes, seconds: q.seconds });
    Ok(())
}

/// Starts running `entries` in the background.
pub fn run(app: &mut WeaveApp, entries: Vec<Entry>) -> Result<(), String> {
    if app.ui.run_queue.job.is_some() {
        return Err(tl!("The queue is already running").to_string());
    }
    if entries.is_empty() {
        return Err(tl!("The queue is empty").to_string());
    }
    let q = &mut app.ui.run_queue;
    let dir = PathBuf::from(q.dir.trim());
    let mut queue = Queue::new();
    queue.free_models = q.free_models;
    for e in &entries {
        queue
            .push(RenderJob { doc: e.doc.clone(), name: e.name.clone(), seconds: e.seconds, count: e.takes, dir: dir.clone() })
            .map_err(|err| format!("{}: {err}", e.name))?;
    }
    q.cancel = Some(queue.cancel_flag());
    q.finished.store(0, Ordering::Relaxed);
    q.running_total = entries.len();
    let finished = q.finished.clone();
    q.job = Some(Job::spawn(entries.len(), move |progress| {
        queue.run(|_| {
            progress.fetch_add(1, Ordering::Relaxed);
            finished.fetch_add(1, Ordering::Relaxed);
        })
    }));
    Ok(())
}

/// Cancels the running batch between two audio blocks; the rest of the queue is dropped.
pub fn cancel(app: &mut WeaveApp) {
    if let Some(c) = &app.ui.run_queue.cancel {
        c.store(true, Ordering::Relaxed);
    }
}

/// Once a frame: collects a finished batch, and with re-run on save queues the files that
/// changed.
pub fn tick(app: &mut WeaveApp) {
    let q = &mut app.ui.run_queue;
    if let Some(result) = q.job.as_mut().and_then(Job::poll) {
        q.job = None;
        q.cancel = None;
        app.status = match result {
            Ok(done) => {
                let files: usize = done.iter().map(|d| d.files.len()).sum();
                let cancelled = done.iter().any(|d| d.cancelled);
                q.done = done;
                if cancelled { tl!("The run queue was cancelled").to_string() } else { tlf!("The run queue made {count} files", count = files) }
            }
            Err(e) => tlf!("The run queue stopped: {error}", error = e),
        };
    }
    if !app.ui.run_queue.watch || app.ui.run_queue.job.is_some() {
        return;
    }
    let q = &mut app.ui.run_queue;
    // the files to watch: every entry with a file, once each
    for e in &q.entries {
        if let Some(f) = &e.file
            && !q.watched.iter().any(|w| &w.path == f)
        {
            let mut w = Watched::new(f);
            // what is there now is what was added; only a later save re-runs
            let _ = w.changed();
            q.watched.push(w);
        }
    }
    let mut again = Vec::new();
    for w in &mut q.watched {
        if let Some(doc) = w.changed() {
            for e in q.entries.iter_mut().filter(|e| e.file.as_ref() == Some(&w.path)) {
                e.doc = doc.clone();
                again.push(e.clone());
            }
        }
    }
    if !again.is_empty() {
        let names: Vec<String> = again.iter().map(|e| e.name.clone()).collect();
        match run(app, again) {
            Ok(()) => app.status = tlf!("Saved, rendering again: {names}", names = names.join(", ")),
            Err(e) => app.status = e,
        }
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let running = app.ui.run_queue.job.is_some();
    ui.horizontal_wrapped(|ui| {
        let q = &mut app.ui.run_queue;
        ui.add(egui::DragValue::new(&mut q.takes).range(1..=queue::MAX_COUNT).prefix(format!("{} ", tl!("Takes"))));
        ui.add(egui::DragValue::new(&mut q.seconds).range(0.1..=queue::MAX_SECONDS).speed(0.1).suffix(" s"));
        let l = ui.label(tl!("Folder"));
        ui.add(egui::TextEdit::singleline(&mut q.dir).desired_width(220.0)).labelled_by(l.id);
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Add open document")).on_hover_text(tl!("Queue the document as it is now")).clicked() {
            add_open(app);
        }
        let l = ui.label(tl!("File"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.run_queue.add_path).desired_width(200.0).hint_text(tl!("Path of a .weave file"))).labelled_by(l.id);
        if ui.button(tl!("Add file")).clicked() {
            let p = app.ui.run_queue.add_path.clone();
            match add_file(app, &p) {
                Ok(()) => app.ui.run_queue.add_path.clear(),
                Err(e) => app.status = tlf!("Cannot add {file}: {error}", file = p, error = e),
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        let q = &mut app.ui.run_queue;
        ui.checkbox(&mut q.watch, tl!("Re-run on save")).on_hover_text(tl!("Render a queued file again each time it is saved"));
        ui.checkbox(&mut q.free_models, tl!("Free model memory")).on_hover_text(tl!("Let the AI models go after each job"));
    });
    ui.separator();
    let mut remove = None;
    egui::Grid::new("run-queue").striped(true).show(ui, |ui| {
        for (k, e) in app.ui.run_queue.entries.iter_mut().enumerate() {
            ui.label(&e.name);
            ui.label(egui::RichText::new(e.file.as_ref().map_or_else(|| tl!("open document").to_string(), |f| f.display().to_string())).color(pal.weak));
            ui.add(egui::DragValue::new(&mut e.takes).range(1..=queue::MAX_COUNT).suffix(format!(" {}", tl!("takes"))));
            ui.add(egui::DragValue::new(&mut e.seconds).range(0.1..=queue::MAX_SECONDS).speed(0.1).suffix(" s"));
            if ui.add_enabled(!running, egui::Button::new(tl!("Remove"))).clicked() {
                remove = Some(k);
            }
            ui.end_row();
        }
    });
    if let Some(k) = remove {
        app.ui.run_queue.entries.remove(k);
    }
    ui.horizontal(|ui| {
        if running {
            if let Some((done, total)) = app.ui.run_queue.progress() {
                ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(200.0).text(tlf!(
                    "{done} of {total} jobs",
                    done = done,
                    total = total
                )));
            }
            if ui.button(tl!("Cancel")).clicked() {
                cancel(app);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        } else if ui.add_enabled(!app.ui.run_queue.entries.is_empty(), egui::Button::new(tl!("Run"))).clicked() {
            let entries = app.ui.run_queue.entries.clone();
            if let Err(e) = run(app, entries) {
                app.status = e;
            }
        }
    });
    for d in &app.ui.run_queue.done {
        let text = if d.cancelled { tlf!("{name}: cancelled", name = d.name) } else { tlf!("{name}: {count} files", name = d.name, count = d.files.len()) };
        ui.label(egui::RichText::new(text).color(pal.weak)).on_hover_text(d.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join("\n"));
    }
}
