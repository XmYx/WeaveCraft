//! A run queue of offline renders: each job renders a document a number of times (a batch, each
//! take with its own seed) into a folder; a job can be cancelled between audio blocks, a document
//! can be watched so it renders again whenever its file changes, and the AI models can be let go
//! after each job so their memory is free for the next one.
//!
//! Jobs run one after another on the caller's thread; [`Queue::cancel_flag`] is the handle another
//! thread (a Cancel button, a stop file, a signal) sets to stop the job running now and every one
//! after it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use weavecraft_graph::Document;
use weavecraft_sched::{DEFAULT_BLOCK, Rendered, Runner};

use crate::render;

/// The most jobs waiting at once.
pub const MAX_JOBS: usize = 1_000;
/// The most takes one job renders.
pub const MAX_COUNT: usize = 256;
/// The longest take, in seconds.
pub const MAX_SECONDS: f64 = 600.0;

/// One render job.
#[derive(Clone, Debug)]
pub struct Job {
    pub doc: Document,
    /// The base name of the files.
    pub name: String,
    pub seconds: f64,
    /// Takes in the batch.
    pub count: usize,
    pub dir: PathBuf,
}

/// What a job did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub name: String,
    pub files: Vec<PathBuf>,
    /// The job stopped early because it was cancelled.
    pub cancelled: bool,
}

impl Done {
    pub fn json(&self) -> Value {
        json!({"name": self.name, "files": self.files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(), "cancelled": self.cancelled})
    }
}

/// Checks a job; the error names what is out of range.
pub fn check(job: &Job) -> Result<(), String> {
    if job.count == 0 || job.count > MAX_COUNT {
        return Err(format!("the batch count must be 1 to {MAX_COUNT}"));
    }
    if !(job.seconds.is_finite() && job.seconds > 0.0 && job.seconds <= MAX_SECONDS) {
        return Err(format!("seconds must be above 0 and at most {MAX_SECONDS}"));
    }
    Ok(())
}

/// The file stem of take `index` (from 1) of a job named `name`.
fn stem(name: &str, index: usize) -> String {
    let base: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    format!("{}_{index:03}", if base.is_empty() { "render" } else { &base })
}

/// Renders `doc` for `seconds` with `seed`, stopping between blocks when `cancel` is set (then
/// `None`).
fn render_cancellable(doc: &Document, seconds: f64, seed: u64, cancel: &AtomicBool) -> Option<Rendered> {
    let mut r = Runner::with_seed(doc, DEFAULT_BLOCK, seed);
    let blocks = (seconds * f64::from(r.sample_rate()) / r.block() as f64).ceil() as u64;
    for _ in 0..blocks {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        r.step();
    }
    Some(Rendered {
        sample_rate: r.sample_rate(),
        audio: r.take_audio(),
        frame: r.frame().cloned(),
        frames: r.frames(),
        warnings: r.warnings().to_vec(),
        dropped: r.dropped(),
    })
}

/// Runs one job: `count` takes, each written as `<name>_<nnn>.wav` and, when the graph has a
/// picture, `<name>_<nnn>.png`. Take 1 uses seed 0 (the document as it plays); later takes differ.
pub fn run_job(job: &Job, cancel: &AtomicBool) -> Result<Done, String> {
    check(job)?;
    std::fs::create_dir_all(&job.dir).map_err(|e| format!("{}: {e}", job.dir.display()))?;
    let mut done = Done { name: job.name.clone(), ..Done::default() };
    for index in 1..=job.count {
        let seed = if index == 1 { 0 } else { crate::variations::take_seed(0, index) };
        let Some(r) = render_cancellable(&job.doc, job.seconds, seed, cancel) else {
            done.cancelled = true;
            return Ok(done);
        };
        let stem = stem(&job.name, index);
        let wav = job.dir.join(format!("{stem}.wav"));
        craft_atomic::atomic_write(&wav, &render::wav_bytes(&r.audio, r.sample_rate, None, None)?).map_err(|e| format!("{}: {e}", wav.display()))?;
        done.files.push(wav);
        if r.frame.is_some() {
            let png = job.dir.join(format!("{stem}.png"));
            craft_atomic::atomic_write(&png, &render::png_bytes(&r, None)?).map_err(|e| format!("{}: {e}", png.display()))?;
            done.files.push(png);
        }
    }
    Ok(done)
}

/// Jobs waiting to run, in order.
#[derive(Debug, Default)]
pub struct Queue {
    jobs: VecDeque<Job>,
    cancel: Arc<AtomicBool>,
    /// Let the AI models go after each job.
    pub free_models: bool,
}

impl Queue {
    pub fn new() -> Queue {
        Queue::default()
    }

    /// Adds a job at the end; refused when it is out of range or the queue is full.
    pub fn push(&mut self, job: Job) -> Result<(), String> {
        check(&job)?;
        if self.jobs.len() >= MAX_JOBS {
            return Err(format!("the queue holds at most {MAX_JOBS} jobs"));
        }
        self.jobs.push_back(job);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// The handle that cancels the running job and empties the queue.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// Runs every job in order, reporting each as it finishes. A cancel stops the job running now,
    /// drops the rest and clears the flag for the next run.
    pub fn run(&mut self, mut on_done: impl FnMut(&Done)) -> Result<Vec<Done>, String> {
        let mut out = Vec::new();
        while let Some(job) = self.jobs.pop_front() {
            let done = run_job(&job, &self.cancel)?;
            if self.free_models {
                weavecraft_ai::runtime().unload_all();
            }
            on_done(&done);
            let stop = done.cancelled;
            out.push(done);
            if stop {
                self.jobs.clear();
                break;
            }
        }
        self.cancel.store(false, Ordering::Relaxed);
        Ok(out)
    }
}

/// A document file watched for changes, so it renders again when it is saved.
#[derive(Clone, Debug)]
pub struct Watched {
    pub path: PathBuf,
    last: Option<u64>,
}

fn fingerprint(bytes: &[u8]) -> u64 {
    // FNV-1a: enough to tell one saved version from the next
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

impl Watched {
    pub fn new(path: &Path) -> Watched {
        Watched { path: path.to_path_buf(), last: None }
    }

    /// The document when the file changed since the last call (the first call always gives it);
    /// `None` when it is the same, unreadable or not a document, so a half-written save waits.
    pub fn changed(&mut self) -> Option<Document> {
        let bytes = std::fs::read(&self.path).ok()?;
        let print = fingerprint(&bytes);
        if self.last == Some(print) {
            return None;
        }
        let doc = weavecraft_format::from_bytes(&bytes).ok()?;
        self.last = Some(print);
        Some(doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-queue-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn job(doc: Document, name: &str, count: usize, dir: &Path) -> Job {
        Job { doc, name: name.into(), seconds: 0.2, count, dir: dir.to_path_buf() }
    }

    #[test]
    fn jobs_run_in_order_with_their_batch_counts() {
        let d = dir("order");
        let mut q = Queue::new();
        q.push(job(template("synth").unwrap(), "synth", 2, &d)).unwrap();
        q.push(job(template("visuals").unwrap(), "pic", 1, &d)).unwrap();
        let mut seen = Vec::new();
        let done = q.run(|j| seen.push(j.name.clone())).unwrap();
        assert_eq!(seen, ["synth", "pic"]);
        assert_eq!(done[0].files.iter().filter(|f| f.extension().is_some_and(|e| e == "wav")).count(), 2);
        assert!(done[1].files.iter().any(|f| f.extension().is_some_and(|e| e == "png")), "a picture graph also writes its frame");
        assert!(done.iter().all(|d| !d.cancelled && d.files.iter().all(|f| f.exists())));
        assert!(q.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_cancel_stops_the_running_job_and_drops_the_rest() {
        let d = dir("cancel");
        let mut q = Queue::new();
        q.push(job(template("synth").unwrap(), "a", 3, &d)).unwrap();
        q.push(job(template("synth").unwrap(), "b", 3, &d)).unwrap();
        let flag = q.cancel_flag();
        let mut calls = 0;
        // cancelled before it starts: nothing is written
        flag.store(true, Ordering::Relaxed);
        let done = q.run(|_| calls += 1).unwrap();
        assert_eq!((done.len(), calls), (1, 1));
        assert!(done[0].cancelled && done[0].files.is_empty());
        assert!(q.is_empty(), "the waiting job was dropped");
        assert!(!flag.load(Ordering::Relaxed), "the flag is ready for the next run");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_watched_file_renders_again_only_when_it_changes() {
        let d = dir("watch");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("set.weave");
        let mut doc = template("synth").unwrap();
        weavecraft_format::save(&doc, &path).unwrap();
        let mut w = Watched::new(&path);
        assert!(w.changed().is_some(), "the first look renders");
        assert!(w.changed().is_none(), "unchanged");
        std::fs::write(&path, b"{ half a save").unwrap();
        assert!(w.changed().is_none(), "a broken file waits");
        doc.title = "Edited".into();
        weavecraft_format::save(&doc, &path).unwrap();
        assert_eq!(w.changed().map(|d| d.title), Some("Edited".into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_jobs_are_refused() {
        let d = dir("bad");
        let mut q = Queue::new();
        for (count, seconds) in [(0, 1.0), (MAX_COUNT + 1, 1.0), (1, f64::NAN), (1, 1.0e9), (1, 0.0)] {
            let mut j = job(template("synth").unwrap(), "x", count, &d);
            j.seconds = seconds;
            assert!(q.push(j).is_err());
        }
        assert!(q.is_empty() && !d.exists());
    }
}
