//! Timed transitions between parameter states and the cue list that plays them.
//!
//! A [`Fade`] is one parameter gliding from the value it had to the value the document now holds,
//! over some seconds; recalling a snapshot or going to a cue with a fade time leaves one per
//! parameter it moved, and the running graph works the glide out tick by tick. Fades are show
//! state, not part of the saved file.
//!
//! A [`Cue`] names a snapshot and/or a channel preset to recall, the seconds to fade over, and
//! optionally how long to wait before going on to the next cue by itself.

use serde::{Deserialize, Serialize};
use weavecraft_core::clean_name;

use crate::NodeId;

/// Cues in one document.
pub const MAX_CUES: usize = 512;
/// The longest fade, in seconds.
pub const MAX_FADE: f64 = 600.0;
/// Parameters fading at once.
pub const MAX_FADES: usize = crate::extras::MAX_SNAPSHOT_VALUES;

fn secs(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, MAX_FADE) } else { 0.0 }
}

/// One parameter gliding from `from` to the value the document holds, over `seconds`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fade {
    pub node: NodeId,
    pub key: String,
    pub from: f64,
    pub seconds: f64,
    /// Which recall made it: a later recall of the same values is a new fade, not the old one.
    #[serde(default)]
    pub serial: u64,
}

impl Fade {
    /// The value `since` seconds into the fade towards `to`.
    pub fn at(&self, to: f64, since: f64) -> f64 {
        fade_at(self.from, to, self.seconds, since)
    }
}

/// The value `since` seconds into a fade of `seconds` from `from` to `to`, eased at both ends.
pub fn fade_at(from: f64, to: f64, seconds: f64, since: f64) -> f64 {
    if seconds.is_nan() || seconds <= 0.0 || !since.is_finite() || since >= seconds {
        return to;
    }
    let t = (since / seconds).clamp(0.0, 1.0);
    // smooth at both ends, so a long fade does not start or stop with a jolt
    let t = t * t * (3.0 - 2.0 * t);
    from + (to - from) * t
}

/// One step of a show: what to recall, how long the change takes, and when to go on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub name: String,
    /// The parameter snapshot to recall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// The channel preset to recall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<String>,
    /// Seconds the change takes.
    #[serde(default)]
    pub fade: f64,
    /// Seconds after this cue goes before the next one goes by itself; `None` waits for Go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<f64>,
}

impl Cue {
    pub fn sanitized(mut self) -> Cue {
        self.name = clean_name(&self.name);
        self.snapshot = self.snapshot.map(|s| clean_name(&s)).filter(|s| !s.is_empty());
        self.channels = self.channels.map(|s| clean_name(&s)).filter(|s| !s.is_empty());
        self.fade = secs(self.fade);
        self.follow = self.follow.map(secs);
        self
    }
}

/// Fades held to their bounds: one per parameter (the last wins), finite numbers.
pub fn sanitized_fades(fades: Vec<Fade>) -> Vec<Fade> {
    let mut out: Vec<Fade> = Vec::new();
    for mut f in fades.into_iter().rev().take(MAX_FADES * 2) {
        f.key = clean_name(&f.key);
        f.from = if f.from.is_finite() { f.from.clamp(-1.0e12, 1.0e12) } else { 0.0 };
        f.seconds = secs(f.seconds);
        if !f.key.is_empty() && f.seconds > 0.0 && out.len() < MAX_FADES && !out.iter().any(|k| k.node == f.node && k.key == f.key) {
            out.push(f);
        }
    }
    out.reverse();
    out
}

/// Cues held to their bounds, unnamed ones dropped.
pub fn sanitized_cues(cues: Vec<Cue>) -> Vec<Cue> {
    cues.into_iter().take(MAX_CUES).map(Cue::sanitized).filter(|c| !c.name.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fade_runs_from_its_start_to_the_target_and_holds_there() {
        let f = Fade { node: NodeId(1), key: "x".into(), from: 0.0, seconds: 2.0, serial: 1 };
        assert_eq!(f.at(10.0, 0.0), 0.0);
        let mid = f.at(10.0, 1.0);
        assert!(mid > 2.0 && mid < 8.0, "{mid}");
        assert!(f.at(10.0, 0.5) < mid && mid < f.at(10.0, 1.5), "it only moves towards the target");
        assert_eq!(f.at(10.0, 5.0), 10.0);
        assert_eq!(f.at(10.0, f64::NAN), 10.0, "a bad clock lands on the target");
    }

    #[test]
    fn hostile_cues_and_fades_are_held() {
        let cues = sanitized_cues(vec![
            Cue { name: "a\u{1}".into(), snapshot: Some("".into()), channels: None, fade: f64::NAN, follow: Some(1e300) },
            Cue { name: "".into(), ..Cue::default() },
        ]);
        assert_eq!(cues.len(), 1);
        let c = &cues[0];
        assert!(c.snapshot.is_none() && c.fade == 0.0 && c.follow.is_some_and(|f| f <= MAX_FADE));
        let fades = sanitized_fades(vec![
            Fade { node: NodeId(1), key: "x".into(), from: f64::INFINITY, seconds: 1.0, serial: 1 },
            Fade { node: NodeId(1), key: "x".into(), from: 2.0, seconds: 3.0, serial: 2 },
            Fade { node: NodeId(2), key: "y".into(), from: 0.0, seconds: 0.0, serial: 3 },
        ]);
        assert_eq!(fades, vec![Fade { node: NodeId(1), key: "x".into(), from: 2.0, seconds: 3.0, serial: 2 }], "one per parameter, none of no length");
    }
}
