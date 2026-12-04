//! Run a document with no window, from the command line or as a service (`weavecraft-cli
//! headless`). It runs the same engine the window does, one audio block at a time, and reports
//! on one JSON line per interval so an install script or a CI job can watch it.
//!
//! - With `realtime` the run keeps to the wall clock, sleeping between blocks (a service); without
//!   it the run goes as fast as it can (a test or a batch render). Sound goes to files for now:
//!   the audio device arrives with the real-time host (docs/ROADMAP.md, M2).
//! - A run ends after `seconds`, when the `stop_file` appears, or never (a service with
//!   `realtime` and no limit; stop it by killing it).
//! - With `reload` the document file is watched and edits are applied to the running graph,
//!   keeping every node's state; a file that does not load is reported and the old graph stays.
//! - Exit codes: [`EXIT_OK`], [`EXIT_BAD`] (the document or the options are wrong),
//!   [`EXIT_PROBLEMS`] (`strict` and a node was in trouble) and [`EXIT_OVERRUN`] (`strict` and a
//!   block took longer than it plays for).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use weavecraft_sched::Runner;

use crate::render;

pub const EXIT_OK: i32 = 0;
pub const EXIT_BAD: i32 = 2;
pub const EXIT_PROBLEMS: i32 = 3;
pub const EXIT_OVERRUN: i32 = 4;

/// The longest bounded run, in seconds (a day).
pub const MAX_SECONDS: f64 = 86_400.0;

#[derive(Clone, Debug)]
pub struct Options {
    /// How long to run; `None` runs until the stop file appears (needs `realtime` or a stop file).
    pub seconds: Option<f64>,
    pub realtime: bool,
    /// Seconds of run time between status lines (0 for none besides the last).
    pub status_every: f64,
    pub strict: bool,
    pub reload: bool,
    pub stop_file: Option<PathBuf>,
    pub wav: Option<PathBuf>,
    pub png: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options { seconds: Some(10.0), realtime: false, status_every: 1.0, strict: false, reload: false, stop_file: None, wav: None, png: None }
    }
}

fn modified(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn status_line(r: &Runner, last: bool) -> Value {
    let m = r.monitor();
    json!({
        "status": if last { "finished" } else { "running" },
        "time": (r.time() * 1000.0).round() / 1000.0,
        "frames": r.frames(),
        "block_load": m.load(),
        "block_peak_us": m.peak_us(),
        "overruns": m.overruns,
        "dropped_events": r.dropped(),
        "problems": r.problems().len(),
        "warnings": r.warnings(),
    })
}

/// Runs `file` as `opt` says; calls `status` with each JSON line. Returns the exit code.
pub fn run(file: &Path, opt: &Options, mut status: impl FnMut(&Value)) -> i32 {
    let fail = |status: &mut dyn FnMut(&Value), msg: String| {
        status(&json!({"status": "error", "error": msg}));
        EXIT_BAD
    };
    if let Some(s) = opt.seconds
        && !(s.is_finite() && s > 0.0 && s <= MAX_SECONDS)
    {
        return fail(&mut status, format!("seconds must be above 0 and at most {MAX_SECONDS}"));
    }
    if opt.seconds.is_none() && !opt.realtime && opt.stop_file.is_none() {
        return fail(&mut status, "an offline run needs --seconds or --stop-file".into());
    }
    if !opt.status_every.is_finite() || opt.status_every < 0.0 {
        return fail(&mut status, "status interval must be 0 or more seconds".into());
    }
    let mut doc = match weavecraft_format::load(file) {
        Ok(d) => d,
        Err(e) => return fail(&mut status, format!("{}: {e}", file.display())),
    };
    let mut runner = Runner::new(&doc, weavecraft_sched::DEFAULT_BLOCK);
    runner.set_capture(opt.wav.is_some());
    let mut seen = modified(file);
    let started = Instant::now();
    let mut next_status = opt.status_every;
    let mut next_poll = 0.5;
    let mut ever_problem = false;
    loop {
        runner.step();
        ever_problem |= !runner.problems().is_empty();
        let t = runner.time();
        if opt.status_every > 0.0 && t >= next_status {
            status(&status_line(&runner, false));
            next_status = t + opt.status_every;
        }
        if opt.seconds.is_some_and(|s| t >= s) || opt.stop_file.as_ref().is_some_and(|p| p.exists()) {
            break;
        }
        if opt.reload && t >= next_poll {
            next_poll = t + 0.5;
            let now = modified(file);
            if now != seen {
                seen = now;
                match weavecraft_format::load(file) {
                    Ok(d) => {
                        doc = d;
                        runner.update(&doc);
                        status(&json!({"status": "reloaded", "nodes": doc.graph.node_count()}));
                    }
                    Err(e) => status(&json!({"status": "reload-failed", "error": e.to_string()})),
                }
            }
        }
        if opt.realtime {
            let due = Duration::from_secs_f64(t.max(0.0));
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait.min(Duration::from_millis(250)));
            }
        }
    }
    let r = weavecraft_sched::Rendered {
        sample_rate: runner.sample_rate(),
        audio: runner.take_audio(),
        frame: runner.frame().cloned(),
        frames: runner.frames(),
        warnings: runner.warnings().to_vec(),
        dropped: runner.dropped(),
    };
    if let Some(p) = &opt.wav {
        match render::wav_bytes(&r.audio, r.sample_rate, Some(&doc), None)
            .and_then(|b| craft_atomic::atomic_write(p, &b).map_err(|e| format!("{}: {e}", p.display())))
        {
            Ok(()) => {}
            Err(e) => return fail(&mut status, e),
        }
    }
    if let Some(p) = &opt.png {
        match render::png_bytes(&r, Some(&doc)).and_then(|b| craft_atomic::atomic_write(p, &b).map_err(|e| format!("{}: {e}", p.display()))) {
            Ok(()) => {}
            Err(e) => return fail(&mut status, e),
        }
    }
    status(&status_line(&runner, true));
    if opt.strict && ever_problem {
        EXIT_PROBLEMS
    } else if opt.strict && runner.monitor().overruns > 0 {
        EXIT_OVERRUN
    } else {
        EXIT_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn file(tag: &str, doc: &weavecraft_graph::Document) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-headless-{tag}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        let p = d.join("a.weave");
        weavecraft_format::save(doc, &p).unwrap();
        p
    }

    fn run_lines(p: &Path, opt: &Options) -> (i32, Vec<Value>) {
        let mut lines = Vec::new();
        let code = run(p, opt, |v| lines.push(v.clone()));
        (code, lines)
    }

    #[test]
    fn a_bounded_run_reports_and_exits_zero() {
        let p = file("ok", &template("synth").unwrap());
        let wav = p.with_file_name("o.wav");
        let (code, lines) = run_lines(&p, &Options { seconds: Some(2.0), status_every: 0.5, wav: Some(wav.clone()), ..Options::default() });
        assert_eq!(code, EXIT_OK, "{lines:?}");
        assert!(lines.len() >= 4, "{lines:?}");
        assert_eq!(lines.last().unwrap()["status"], "finished");
        assert!(lines.last().unwrap()["time"].as_f64().unwrap() >= 2.0);
        assert!(crate::carry::extract_document(&std::fs::read(&wav).unwrap()).is_ok(), "the output carries the graph");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn bad_input_exits_two_and_says_why() {
        let p = file("bad", &template("synth").unwrap());
        assert_eq!(run_lines(&p.with_file_name("missing.weave"), &Options::default()).0, EXIT_BAD);
        let (code, lines) = run_lines(&p, &Options { seconds: None, ..Options::default() });
        assert_eq!(code, EXIT_BAD);
        assert_eq!(lines[0]["status"], "error");
        assert_eq!(run_lines(&p, &Options { seconds: Some(f64::NAN), ..Options::default() }).0, EXIT_BAD);
        assert_eq!(run_lines(&p, &Options { seconds: Some(1.0e12), ..Options::default() }).0, EXIT_BAD);
        std::fs::write(&p, b"not json").unwrap();
        assert_eq!(run_lines(&p, &Options::default()).0, EXIT_BAD);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn strict_runs_exit_three_when_a_node_is_in_trouble() {
        let mut d = weavecraft_graph::Document::new("t");
        let mut spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).unwrap();
        spec.kind = "future.thing".into();
        d.graph.add_node(spec).unwrap();
        let p = file("strict", &d);
        assert_eq!(run_lines(&p, &Options { seconds: Some(0.2), strict: true, ..Options::default() }).0, EXIT_PROBLEMS);
        assert_eq!(run_lines(&p, &Options { seconds: Some(0.2), ..Options::default() }).0, EXIT_OK, "only strict runs fail on it");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn a_stop_file_ends_a_run_without_a_time_limit() {
        let p = file("stop", &template("synth").unwrap());
        let stop = p.with_file_name("stop");
        std::fs::write(&stop, b"").unwrap();
        let (code, lines) = run_lines(&p, &Options { seconds: None, stop_file: Some(stop), ..Options::default() });
        assert_eq!(code, EXIT_OK);
        assert_eq!(lines.last().unwrap()["status"], "finished");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
