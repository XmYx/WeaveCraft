//! A curve over time: points typed in or imported from an animation tool's exported curve, played
//! against the transport (or any time input) as a parameter timeline, with a cue event as the
//! playhead passes each point.
//!
//! The text forms it reads are the plain ones animation tools export: one key per line, the time
//! first and the values after it, separated by spaces, tabs, commas or semicolons. Lines that do
//! not start with a number (headers, comments) are skipped. Times are seconds, or frames when the
//! frame-rate parameter is set.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_EVENTS;
use crate::{Cx, Event, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// The most keys one curve holds.
pub const MAX_KEYS: usize = 100_000;
/// The largest curve file read.
pub const MAX_FILE: u64 = 8 << 20;
/// The most value columns a key line may have.
pub const MAX_COLUMNS: usize = 64;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "control.curve",
            "Curve",
            Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control },
            "Plays a curve of timed keys, typed in or imported from an animation tool, and fires a cue at each key.",
            curve,
        )
        .i("time", K::Control)
        .o("value", K::Control)
        .o("cue", K::Events)
        .c("interp", "Between keys", 0, &["Linear", "Smooth", "Hold"])
        .c("loop", "Loop", 0, &["Off", "On"])
        .p("fps", "Frames per second (0: seconds)", 0.0, 0.0, 1000.0)
        .p("column", "Value column", 1.0, 1.0, MAX_COLUMNS as f64)
        .p("speed", "Speed", 1.0, -100.0, 100.0)
        .p("offset", "Start at (s)", 0.0, -1.0e6, 1.0e6)
        .t("keys", "Keys (time value per line)", "0 0\n1 1\n2 0", true)
        .t("file", "Curve file", "", false),
    );
}

/// Keys sorted by time: (time in the file's units, value).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keys {
    pub keys: Vec<(f64, f64)>,
}

impl Keys {
    /// Reads keys from text, taking the value from `column` (1 is the first number after the
    /// time). Lines that do not start with a number are skipped; keys with non-finite numbers or
    /// without that column are dropped. Sorted by time; at most [`MAX_KEYS`].
    pub fn parse(text: &str, column: usize) -> Keys {
        let mut keys = Vec::new();
        for line in text.lines() {
            if keys.len() >= MAX_KEYS {
                break;
            }
            let mut nums =
                line.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|s| !s.is_empty()).take(MAX_COLUMNS + 1).map(str::parse::<f64>);
            let Some(Ok(t)) = nums.next() else { continue };
            let Some(Ok(v)) = nums.nth(column.saturating_sub(1)) else { continue };
            if t.is_finite() && v.is_finite() {
                keys.push((t, v));
            }
        }
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        Keys { keys }
    }

    /// The first and last key times.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.keys.first()?.0, self.keys.last()?.0))
    }

    /// The curve's value at `t`: held before the first key and after the last.
    pub fn at(&self, t: f64, interp: usize) -> f64 {
        let Some(&(t0, v0)) = self.keys.first() else { return 0.0 };
        if !t.is_finite() || t <= t0 {
            return v0;
        }
        // the first key after t
        let i = self.keys.partition_point(|k| k.0 <= t);
        let (Some(&(ta, va)), Some(&(tb, vb))) = (self.keys.get(i.wrapping_sub(1)), self.keys.get(i)) else {
            return self.keys.last().map_or(0.0, |k| k.1);
        };
        let span = tb - ta;
        let f = if span > 1e-12 { ((t - ta) / span).clamp(0.0, 1.0) } else { 1.0 };
        let f = match interp {
            1 => f * f * (3.0 - 2.0 * f),
            2 => 0.0,
            _ => f,
        };
        va + (vb - va) * f
    }

    /// The indices of keys in `(from, to]`.
    fn passed(&self, from: f64, to: f64) -> std::ops::Range<usize> {
        let a = self.keys.partition_point(|k| k.0 <= from);
        let b = self.keys.partition_point(|k| k.0 <= to);
        a..b.max(a)
    }
}

struct Curve {
    typed: String,
    file: String,
    column: usize,
    keys: Keys,
    problem: Option<String>,
    /// Where the playhead was on the last tick, in key units.
    last: Option<f64>,
}

fn curve(_: &Setup) -> Box<dyn Processor> {
    let typed = "0 0\n1 1\n2 0".to_string();
    Box::new(Curve { keys: Keys::parse(&typed, 1), typed, file: String::new(), column: 1, problem: None, last: None })
}

/// The text of a curve file, or why it could not be read.
fn read_file(path: &str) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read the curve file {path}: {e}"))?;
    if meta.len() > MAX_FILE {
        return Err(format!("the curve file {path} is larger than {} MB", MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read the curve file {path}: {e}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl Curve {
    fn load(&mut self) {
        self.problem = None;
        let text = if self.file.trim().is_empty() {
            self.typed.clone()
        } else {
            match read_file(self.file.trim()) {
                Ok(t) => t,
                Err(e) => {
                    self.problem = Some(e);
                    self.keys = Keys::default();
                    return;
                }
            }
        };
        self.keys = Keys::parse(&text, self.column);
        if self.keys.keys.is_empty() {
            self.problem = Some(format!("the curve has no keys with a value in column {}", self.column));
        }
        self.last = None;
    }
}

impl Processor for Curve {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let column = count(pv(p, 3), MAX_COLUMNS).max(1);
        if column != self.column {
            self.column = column;
            self.load();
        }
        let fps = pv(p, 2);
        let seconds = input(i, 0).control().unwrap_or(cx.time * pv(p, 4) + pv(p, 5));
        let mut t = if fps > 0.0 { seconds * fps } else { seconds };
        let looped = pv(p, 1) >= 0.5;
        let span = self.keys.span();
        if looped && let Some((a, b)) = span.filter(|(a, b)| b - a > 1e-9) {
            t = a + (t - a).rem_euclid(b - a);
        }
        set(o, 0, Value::Control(self.keys.at(t, count(pv(p, 0), 2))));
        // cues for the keys the playhead passed since the last tick (forwards only)
        let mut cues = Vec::new();
        if let Some(last) = self.last {
            let ranges = match span {
                Some((a, b)) if looped && t < last => [self.keys.passed(last, b), self.keys.passed(a, t)],
                _ if t > last => [self.keys.passed(last, t), 0..0],
                _ => [0..0, 0..0],
            };
            for k in ranges.into_iter().flatten().take(MAX_EVENTS) {
                cues.push(Event { at: cx.time, value: (k + 1) as f64 });
            }
        }
        self.last = Some(t);
        set(o, 1, Value::Events(cues));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.typed = texts.first().cloned().unwrap_or_default();
        self.file = texts.get(1).cloned().unwrap_or_default();
        self.load();
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

/// The keys of a curve file, for tools that show or check one without running a graph.
pub fn read_keys(path: &str, column: usize) -> Result<Arc<Keys>, String> {
    let keys = Keys::parse(&read_file(path)?, column.max(1));
    if keys.keys.is_empty() { Err(format!("{path} has no keys")) } else { Ok(Arc::new(keys)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    #[test]
    fn keys_read_the_plain_export_forms() {
        let text = "# frame tx ty\nframe,tx,ty\n10, 1.5, 7\n0\t0\t3\n20;3;9\nbad line\n30 nan 1\n";
        let k = Keys::parse(text, 1);
        assert_eq!(k.keys, vec![(0.0, 0.0), (10.0, 1.5), (20.0, 3.0)], "sorted, headers and bad keys skipped");
        assert_eq!(Keys::parse(text, 2).keys.len(), 4, "the second column has the key with a NaN in the first");
        assert!(Keys::parse(text, 9).keys.is_empty());
        assert_eq!(k.at(5.0, 0), 0.75);
        assert_eq!(k.at(5.0, 2), 0.0, "hold");
        assert!(k.at(2.5, 1) < k.at(2.5, 0), "smooth starts slower");
        assert_eq!(k.at(-1.0, 0), 0.0);
        assert_eq!(k.at(99.0, 0), 3.0);
    }

    #[test]
    fn the_curve_plays_against_the_transport_and_fires_cues() {
        let mut c = curve(&setup());
        // keys in frames at 10 fps: 0 at frame 0, 10 at frame 10
        c.set_texts(&["0 0\n10 10\n20 0".to_string(), String::new()]);
        let p = [0.0, 0.0, 10.0, 1.0, 1.0, 0.0];
        let mut o = vec![Value::None, Value::None];
        let mut cues = 0;
        let mut peak = 0.0f64;
        for k in 0..2500 {
            c.process(&Cx::at(f64::from(k) / 1000.0, 0.001, 0), &p, &[], &mut o);
            peak = peak.max(o[0].control().unwrap());
            cues += o[1].events().len();
        }
        assert!((peak - 10.0).abs() < 0.05);
        assert_eq!(o[0].control(), Some(0.0), "held after the last key");
        assert_eq!(cues, 2, "the keys at frames 10 and 20 cue as they pass");
        assert!(c.problem().is_none());
    }

    #[test]
    fn a_looped_curve_wraps_and_cues_every_lap() {
        let mut c = curve(&setup());
        c.set_texts(&["0 0\n0.5 1\n1 0".to_string(), String::new()]);
        let p = [0.0, 1.0, 0.0, 1.0, 1.0, 0.0];
        let mut o = vec![Value::None, Value::None];
        let mut cues = 0;
        for k in 0..3200 {
            c.process(&Cx::at(f64::from(k) / 1000.0, 0.001, 0), &p, &[], &mut o);
            cues += o[1].events().len();
        }
        assert!((6..=7).contains(&cues), "{cues}");
    }

    #[test]
    fn an_imported_curve_file_drives_the_value() {
        let dir = std::env::temp_dir().join(format!("weavecraft-curve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("door.txt");
        std::fs::write(&path, "0 0 0\n1 0 5\n").unwrap();
        let mut c = curve(&setup());
        c.set_texts(&[String::new(), path.display().to_string()]);
        let mut o = vec![Value::None, Value::None];
        c.process(&Cx::at(0.5, 0.001, 0), &[0.0, 0.0, 0.0, 2.0, 1.0, 0.0], &[], &mut o);
        assert_eq!(o[0].control(), Some(2.5), "column 2 of the file");
        assert_eq!(read_keys(&path.display().to_string(), 2).unwrap().keys.len(), 2);
        c.set_texts(&[String::new(), dir.join("missing.txt").display().to_string()]);
        assert!(c.problem().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
