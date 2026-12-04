//! Running models: engines register [`Runner`]s, nodes submit [`Request`]s to [`Lane`]s, and each
//! model works through its lanes on its own worker thread.
//!
//! - **The AI clock never blocks the others.** A node submits and returns at once; the model runs
//!   on its worker and the node reads the latest [`Frame`] on a later tick (sample-and-hold).
//! - **Latest wins.** A lane holds at most one waiting request; a newer one replaces it and the
//!   replaced one is counted, so a slow model never builds a backlog.
//! - **One job per model at a time**, round-robin over its lanes: a graphics card rarely likes
//!   two, and memory stays bounded.
//! - **Frames carry the time of their input** (transport seconds), so a consumer can line up a
//!   depth map with the video frame it came from.
//! - **Never a crash.** A missing model, a refused licence, a failed load or a run that panics
//!   inside an engine becomes [`LaneState::Failed`] with words for the user; the lane keeps its
//!   previous frame.
//!
//! The runtime is one per process ([`runtime`]); the app or the CLI registers engines and sets
//! the model folder at start-up. A process with neither still loads and runs every document; its
//! AI nodes say what is missing.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use crate::card::ModelCard;
use crate::error::AiError;
use crate::media::{Output, Request};
use crate::store::ModelStore;

/// One model on one engine: a description plus a loader. Registering one costs nothing until a
/// job needs it.
pub trait Runner: Send + Sync {
    /// The card it runs.
    fn card(&self) -> &'static ModelCard;

    /// Loads the model from its verified files (in the card's order). Called once and kept,
    /// because loading is the slow part.
    fn load(&self, files: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError>;

    /// Whether the model needs its card's files from the store. A runner that carries everything
    /// it needs (a signal-processing model, a test double) says `false` and is ready at once.
    fn needs_files(&self) -> bool {
        true
    }
}

/// A model in memory, ready to run. Jobs for one model run one at a time, so `run` may use
/// `&mut self` for scratch buffers.
pub trait Loaded: Send {
    /// Runs one request. Check [`RunCx::cancelled`] between steps.
    fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError>;

    /// Where it runs ("graphics card", "processor"), for the status line.
    fn device(&self) -> &str {
        "processor"
    }
}

/// What a running job may do: report progress and notice Cancel.
#[derive(Clone, Debug, Default)]
pub struct RunCx {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicU8>,
}

impl RunCx {
    /// A context for running a [`Loaded`] model directly (tests, tools).
    pub fn detached() -> RunCx {
        RunCx::default()
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// `Err(Cancelled)` once Cancel is pressed.
    pub fn check(&self) -> Result<(), AiError> {
        if self.cancelled() { Err(AiError::Cancelled) } else { Ok(()) }
    }

    /// Progress 0–99; it never goes backwards.
    pub fn progress(&self, percent: u8) {
        self.percent.fetch_max(percent.min(99), Ordering::AcqRel);
    }
}

/// One finished result.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Transport seconds of the input this result was made from.
    pub at: f64,
    /// Counts up per lane; a node shows a frame once per new number.
    pub seq: u64,
    pub output: Output,
    /// How long the run took.
    pub took: Duration,
}

/// Where a lane is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaneState {
    /// Nothing submitted yet.
    Idle,
    /// A request waits for the model.
    Waiting,
    /// The model is loading or running; `percent` when it reports.
    Running { percent: u8 },
    /// The last request finished; its frame is the latest.
    Ready,
    /// The last request failed; the previous frame (if any) is still the latest.
    Failed(AiError),
}

/// Whether a model can run here and now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStatus {
    Ready,
    /// The files are missing; `consented` says whether the download is already agreed.
    Missing {
        consented: bool,
    },
    /// The weights' licence is restricted and not accepted yet (the app's AI Models asks).
    NeedsLicence,
    /// No model folder is set.
    NoStore,
    /// No engine in this build runs it.
    NoEngine,
    /// Its licence or terms are not offered.
    Refused(String),
}

impl ModelStatus {
    /// The error a lane reports for this status, `None` when ready.
    pub fn error(&self, card: &ModelCard) -> Option<AiError> {
        let label = card.label.to_string();
        match self {
            ModelStatus::Ready => None,
            ModelStatus::Missing { consented: false } => Some(AiError::NeedsConsent { label, mb: card.megabytes(), licence: card.licence.into() }),
            ModelStatus::Missing { consented: true } => Some(AiError::Missing { label }),
            ModelStatus::NeedsLicence => Some(AiError::LicenceNotAccepted { label, licence: card.licence_label() }),
            ModelStatus::NoStore => Some(AiError::NoStore { label }),
            ModelStatus::NoEngine => Some(AiError::NoEngine { label }),
            ModelStatus::Refused(why) => Some(AiError::Refused { label, why: why.clone() }),
        }
    }
}

struct Pending {
    request: Request,
    at: f64,
}

/// What a lane and its model's worker share.
struct LaneShared {
    pending: Mutex<Option<Pending>>,
    latest: Mutex<Option<Arc<Frame>>>,
    state: Mutex<LaneState>,
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicU8>,
    seq: AtomicU64,
    replaced: AtomicU64,
    /// Signalled when a frame lands or the lane fails, for [`Lane::wait`].
    done: Condvar,
    done_lock: Mutex<u64>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LaneShared {
    fn new() -> LaneShared {
        LaneShared {
            pending: Mutex::new(None),
            latest: Mutex::new(None),
            state: Mutex::new(LaneState::Idle),
            cancel: Arc::new(AtomicBool::new(false)),
            percent: Arc::new(AtomicU8::new(0)),
            seq: AtomicU64::new(0),
            replaced: AtomicU64::new(0),
            done: Condvar::new(),
            done_lock: Mutex::new(0),
        }
    }

    fn set_state(&self, s: LaneState) {
        *lock(&self.state) = s;
    }

    fn finish(&self, result: Result<(Output, Duration, f64), AiError>) {
        match result {
            Ok((output, took, at)) => {
                let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
                *lock(&self.latest) = Some(Arc::new(Frame { at, seq, output, took }));
                // A request that arrived while this one ran keeps the lane waiting.
                let next = if lock(&self.pending).is_some() { LaneState::Waiting } else { LaneState::Ready };
                self.set_state(next);
            }
            Err(e) => self.set_state(LaneState::Failed(e)),
        }
        let mut n = lock(&self.done_lock);
        *n = n.wrapping_add(1);
        self.done.notify_all();
    }
}

/// A node's line to one model: submit requests, read the latest frame.
pub struct Lane {
    card: &'static ModelCard,
    shared: Arc<LaneShared>,
}

impl std::fmt::Debug for Lane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lane").field("model", &self.card.id).field("state", &self.state()).finish()
    }
}

impl Lane {
    pub fn card(&self) -> &'static ModelCard {
        self.card
    }

    /// Submits a request made from input at transport time `at`. Returns at once. A request still
    /// waiting is replaced. When the model cannot run (missing, refused, no engine) the lane fails
    /// with that reason and nothing is queued.
    pub fn submit(&self, request: Request, at: f64) {
        let rt = runtime();
        let status = rt.status(self.card);
        if let Some(e) = status.error(self.card) {
            self.shared.set_state(LaneState::Failed(e));
            let mut n = lock(&self.shared.done_lock);
            *n = n.wrapping_add(1);
            self.shared.done.notify_all();
            return;
        }
        self.shared.cancel.store(false, Ordering::Release);
        let at = if at.is_finite() { at } else { 0.0 };
        if lock(&self.shared.pending).replace(Pending { request, at }).is_some() {
            self.shared.replaced.fetch_add(1, Ordering::AcqRel);
        }
        {
            let mut s = lock(&self.shared.state);
            if !matches!(*s, LaneState::Running { .. }) {
                *s = LaneState::Waiting;
            }
        }
        if let Err(e) = rt.wake(self.card, &self.shared) {
            lock(&self.shared.pending).take();
            self.shared.set_state(LaneState::Failed(e));
        }
    }

    /// The latest finished frame.
    pub fn latest(&self) -> Option<Arc<Frame>> {
        lock(&self.shared.latest).clone()
    }

    pub fn state(&self) -> LaneState {
        let s = lock(&self.shared.state).clone();
        match s {
            LaneState::Running { .. } => LaneState::Running { percent: self.shared.percent.load(Ordering::Acquire) },
            other => other,
        }
    }

    /// Requests replaced before they ran.
    pub fn replaced(&self) -> u64 {
        self.shared.replaced.load(Ordering::Acquire)
    }

    /// Cancels the waiting request and asks the running one to stop.
    pub fn cancel(&self) {
        let dropped = lock(&self.shared.pending).take().is_some();
        self.shared.cancel.store(true, Ordering::Release);
        // A request that never started leaves nothing to finish it: end the wait here.
        let mut s = lock(&self.shared.state);
        if dropped && *s == LaneState::Waiting {
            *s = LaneState::Failed(AiError::Cancelled);
            drop(s);
            let mut n = lock(&self.shared.done_lock);
            *n = n.wrapping_add(1);
            self.shared.done.notify_all();
        }
    }

    /// Waits up to `timeout` until nothing is waiting or running (offline renders), and returns
    /// the latest frame.
    pub fn wait(&self, timeout: Duration) -> Option<Arc<Frame>> {
        let deadline = Instant::now() + timeout;
        let mut n = lock(&self.shared.done_lock);
        loop {
            let busy = matches!(self.state(), LaneState::Waiting | LaneState::Running { .. });
            let now = Instant::now();
            if !busy || now >= deadline {
                break;
            }
            n = match self.shared.done.wait_timeout(n, (deadline - now).min(Duration::from_millis(50))) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
        drop(n);
        self.latest()
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// One model's worker: its lanes, the loaded model, the thread that serves them.
struct Worker {
    lanes: Mutex<Vec<Weak<LaneShared>>>,
    wake: Condvar,
    next: Mutex<usize>,
}

/// One model's place in memory: empty until a job loads it.
type Slot = Arc<Mutex<Option<Box<dyn Loaded>>>>;

/// The process's model runtime.
pub struct Runtime {
    runners: RwLock<BTreeMap<&'static str, Arc<dyn Runner>>>,
    store: RwLock<Option<ModelStore>>,
    workers: Mutex<BTreeMap<&'static str, Arc<Worker>>>,
    loaded: Mutex<BTreeMap<&'static str, Slot>>,
    statuses: Mutex<BTreeMap<&'static str, (Instant, ModelStatus)>>,
    offline: AtomicBool,
    /// Bumped by [`Runtime::unload_all`] so workers drop what they hold.
    generation: AtomicU64,
}

/// How long a model status is trusted before the disk is read again.
const STATUS_TTL: Duration = Duration::from_millis(500);

/// The process's runtime.
pub fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| Runtime {
        runners: RwLock::new(BTreeMap::new()),
        store: RwLock::new(None),
        workers: Mutex::new(BTreeMap::new()),
        loaded: Mutex::new(BTreeMap::new()),
        statuses: Mutex::new(BTreeMap::new()),
        offline: AtomicBool::new(false),
        generation: AtomicU64::new(0),
    })
}

impl Runtime {
    /// Registers an engine's runner for its card. A card outside the allowlist is refused.
    pub fn register(&self, runner: Arc<dyn Runner>) -> Result<(), AiError> {
        let card = runner.card();
        card.check()?;
        self.runners.write().unwrap_or_else(PoisonError::into_inner).insert(card.id, runner);
        self.refresh();
        Ok(())
    }

    /// Whether an engine for `card` is registered.
    pub fn has_engine(&self, card: &ModelCard) -> bool {
        self.runners.read().unwrap_or_else(PoisonError::into_inner).contains_key(card.id)
    }

    /// Sets the model folder.
    pub fn set_store(&self, store: ModelStore) {
        *self.store.write().unwrap_or_else(PoisonError::into_inner) = Some(store);
        self.refresh();
    }

    /// Forgets cached model statuses (after a download, an agreement or a removal).
    pub fn refresh(&self) {
        lock(&self.statuses).clear();
    }

    pub fn store(&self) -> Option<ModelStore> {
        self.store.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Offline renders set this: AI nodes then wait for their result on the tick that asked, so
    /// a render is complete and repeatable. Live runs never wait.
    pub fn set_offline(&self, on: bool) {
        self.offline.store(on, Ordering::Release);
    }

    pub fn offline(&self) -> bool {
        self.offline.load(Ordering::Acquire)
    }

    /// Whether `card` can run now, and if not, why. Cached for half a second, because lanes ask
    /// on every submit and the answer reads the disk.
    pub fn status(&self, card: &ModelCard) -> ModelStatus {
        if let Some((when, s)) = lock(&self.statuses).get(card.id)
            && when.elapsed() < STATUS_TTL
        {
            return s.clone();
        }
        let s = self.status_now(card);
        lock(&self.statuses).insert(card.id, (Instant::now(), s.clone()));
        s
    }

    fn status_now(&self, card: &ModelCard) -> ModelStatus {
        if let Err(AiError::Refused { why, .. }) = card.check() {
            return ModelStatus::Refused(why);
        }
        let Some(runner) = self.runner(card) else { return ModelStatus::NoEngine };
        if !runner.needs_files() {
            return ModelStatus::Ready;
        }
        let Some(store) = self.store() else { return ModelStatus::NoStore };
        if store.present(card) {
            ModelStatus::Ready
        } else if !store.licences().allows(card) {
            ModelStatus::NeedsLicence
        } else {
            ModelStatus::Missing { consented: !store.needs_consent(card) }
        }
    }

    /// A new lane to the model on `card`.
    pub fn lane(&self, card: &'static ModelCard) -> Lane {
        Lane { card, shared: Arc::new(LaneShared::new()) }
    }

    /// Drops every loaded model; the next job loads again.
    pub fn unload_all(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let models: Vec<_> = lock(&self.loaded).values().cloned().collect();
        for m in models {
            // A model busy in a job is dropped by its worker after the job (generation check).
            if let Ok(mut g) = m.try_lock() {
                g.take();
            }
        }
    }

    /// Ids of the models loaded now.
    pub fn loaded(&self) -> Vec<&'static str> {
        lock(&self.loaded)
            .iter()
            .filter(|(_, m)| match m.try_lock() {
                Ok(g) => g.is_some(),
                // Busy in a job, so loaded.
                Err(_) => true,
            })
            .map(|(k, _)| *k)
            .collect()
    }

    /// Makes sure `card`'s worker knows the lane and is awake.
    fn wake(&self, card: &'static ModelCard, lane: &Arc<LaneShared>) -> Result<(), AiError> {
        let mut workers = lock(&self.workers);
        let worker = match workers.get(card.id) {
            Some(w) => w.clone(),
            None => {
                let w = Arc::new(Worker { lanes: Mutex::new(Vec::new()), wake: Condvar::new(), next: Mutex::new(0) });
                let thread_worker = w.clone();
                std::thread::Builder::new()
                    .name(format!("weavecraft-ai-{}", card.id))
                    .spawn(move || serve(card, &thread_worker))
                    .map_err(|e| AiError::Run { label: card.label.into(), why: format!("could not start its worker: {e}") })?;
                workers.insert(card.id, w.clone());
                w
            }
        };
        drop(workers);
        let mut lanes = lock(&worker.lanes);
        lanes.retain(|l| l.strong_count() > 0);
        if !lanes.iter().any(|l| l.upgrade().is_some_and(|l| Arc::ptr_eq(&l, lane))) {
            lanes.push(Arc::downgrade(lane));
        }
        drop(lanes);
        worker.wake.notify_all();
        Ok(())
    }

    fn slot(&self, card: &'static ModelCard) -> Slot {
        lock(&self.loaded).entry(card.id).or_default().clone()
    }

    fn runner(&self, card: &ModelCard) -> Option<Arc<dyn Runner>> {
        self.runners.read().unwrap_or_else(PoisonError::into_inner).get(card.id).cloned()
    }
}

/// Takes the next waiting request from `worker`'s lanes, round-robin.
fn next_job(worker: &Worker) -> Option<(Arc<LaneShared>, Pending)> {
    let mut lanes = lock(&worker.lanes);
    lanes.retain(|l| l.strong_count() > 0);
    let n = lanes.len();
    if n == 0 {
        return None;
    }
    let mut next = lock(&worker.next);
    for k in 0..n {
        let i = (*next + k) % n;
        let Some(lane) = lanes.get(i).and_then(Weak::upgrade) else { continue };
        let pending = lock(&lane.pending).take();
        if let Some(p) = pending {
            *next = (i + 1) % n;
            return Some((lane, p));
        }
    }
    None
}

/// The worker thread: runs `card`'s jobs one at a time, forever (it idles on a condvar).
fn serve(card: &'static ModelCard, worker: &Worker) {
    let rt = runtime();
    loop {
        let job = next_job(worker);
        let Some((lane, pending)) = job else {
            let lanes = lock(&worker.lanes);
            drop(worker.wake.wait_timeout(lanes, Duration::from_millis(500)));
            continue;
        };
        lane.percent.store(0, Ordering::Release);
        lane.set_state(LaneState::Running { percent: 0 });
        let cx = RunCx { cancel: lane.cancel.clone(), percent: lane.percent.clone() };
        let started = Instant::now();
        let result = run_one(rt, card, &pending.request, &cx).map(|out| (out, started.elapsed(), pending.at));
        lane.finish(result);
    }
}

/// Loads `card` if needed and runs one request, turning a panic in the engine into an error.
fn run_one(rt: &Runtime, card: &'static ModelCard, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
    if let Some(e) = rt.status(card).error(card) {
        return Err(e);
    }
    let runner = rt.runner(card).ok_or(AiError::NoEngine { label: card.label.into() })?;
    let slot = rt.slot(card);
    let mut held = lock(&slot);
    let generation = rt.generation.load(Ordering::Acquire);
    if held.is_none() {
        let files = if runner.needs_files() { rt.store().ok_or(AiError::NoStore { label: card.label.into() })?.verified(card)? } else { Vec::new() };
        let loaded = catch_unwind(AssertUnwindSafe(|| runner.load(&files)))
            .map_err(|_| AiError::Load { label: card.label.into(), why: "the engine stopped while loading".into() })??;
        *held = Some(loaded);
    }
    cx.check()?;
    let Some(model) = held.as_mut() else { return Err(AiError::Missing { label: card.label.into() }) };
    let out = catch_unwind(AssertUnwindSafe(|| model.run(request, cx)));
    let out = match out {
        Ok(r) => r,
        Err(_) => {
            // A panic may leave the model's buffers half-written: drop it, the next job reloads.
            held.take();
            Err(AiError::Run { label: card.label.into(), why: "the engine stopped unexpectedly".into() })
        }
    };
    if rt.generation.load(Ordering::Acquire) != generation {
        held.take();
    }
    out
}
