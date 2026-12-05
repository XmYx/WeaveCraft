//! Debugging a running graph: watchpoints on a wire's value that stop the engine when it passes a
//! limit, and stepping the stopped engine one audio block at a time. A wire carries its source
//! output's value, so a watchpoint sits on an output (set in the Console).

use weavecraft_graph::NodeId;

use crate::app::WeaveApp;

/// Watchpoints one window keeps.
pub const MAX_WATCHPOINTS: usize = 32;

/// Stop the engine when an output's value reaches `limit` (from below when `above`, else from
/// above).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Watchpoint {
    pub node: NodeId,
    pub port: usize,
    pub limit: f64,
    pub above: bool,
}

impl Watchpoint {
    /// Whether `v` is past the limit. A value that is not a finite number never is.
    pub fn hit(&self, v: f64) -> bool {
        if !v.is_finite() || !self.limit.is_finite() {
            return false;
        }
        if self.above { v >= self.limit } else { v <= self.limit }
    }
}

/// The debugger's state.
#[derive(Default)]
pub struct DebugUi {
    pub watchpoints: Vec<Watchpoint>,
}

impl DebugUi {
    pub fn get(&self, node: NodeId, port: usize) -> Option<&Watchpoint> {
        self.watchpoints.iter().find(|w| w.node == node && w.port == port)
    }

    /// Sets or replaces the watchpoint on an output; false when there are too many.
    pub fn set(&mut self, w: Watchpoint) -> bool {
        if let Some(slot) = self.watchpoints.iter_mut().find(|x| x.node == w.node && x.port == w.port) {
            *slot = w;
            return true;
        }
        if self.watchpoints.len() >= MAX_WATCHPOINTS {
            return false;
        }
        self.watchpoints.push(w);
        true
    }

    pub fn clear(&mut self, node: NodeId, port: usize) {
        self.watchpoints.retain(|w| !(w.node == node && w.port == port));
    }
}

/// Stops the engine at the first watchpoint whose output is past its limit, and says which.
/// Watchpoints on outputs that are gone are dropped.
pub fn check(app: &mut WeaveApp) {
    if app.ui.debug.watchpoints.is_empty() {
        return;
    }
    let doc = app.session.document();
    app.ui.debug.watchpoints.retain(|w| doc.graph.node(w.node).is_some_and(|n| w.port < n.outputs.len()));
    let hit = app.ui.debug.watchpoints.iter().find_map(|w| {
        let v = app.runner.output(w.node, w.port).and_then(|v| v.scalar())?;
        w.hit(v).then_some((*w, v))
    });
    if let Some((w, v)) = hit {
        let doc = app.session.document();
        let (node, port) = doc
            .graph
            .node(w.node)
            .map_or_else(|| (w.node.to_string(), String::new()), |n| (n.name.clone(), n.outputs.get(w.port).map(|p| p.name.clone()).unwrap_or_default()));
        app.playing = false;
        app.status = tlf!(
            "Stopped at a watchpoint: {node} {port} is {value} at {seconds} s",
            node = node,
            port = port,
            value = format!("{v:.4}"),
            seconds = format!("{:.3}", app.runner.time())
        );
    }
}

/// Runs the stopped engine for one audio block, then checks the watchpoints.
pub fn step(app: &mut WeaveApp) {
    let sr = f64::from(app.runner.sample_rate()).max(1.0);
    let dt = app.runner.block() as f64 / sr;
    app.advance_runner(dt);
    app.status = tlf!("Stepped one block, to {seconds} s", seconds = format!("{:.3}", app.runner.time()));
    check(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watchpoint_fires_past_its_limit_and_never_on_bad_numbers() {
        let up = Watchpoint { node: NodeId(1), port: 0, limit: 0.5, above: true };
        assert!(up.hit(0.5) && up.hit(0.9) && !up.hit(0.4));
        let down = Watchpoint { above: false, ..up };
        assert!(down.hit(0.1) && !down.hit(0.6));
        for bad in [f64::NAN, f64::INFINITY] {
            assert!(!up.hit(bad) && !down.hit(bad));
            assert!(!Watchpoint { limit: bad, ..up }.hit(0.7));
        }
    }

    #[test]
    fn watchpoints_are_one_per_output_and_bounded() {
        let mut d = DebugUi::default();
        let w = |n: u64| Watchpoint { node: NodeId(n), port: 0, limit: 1.0, above: true };
        assert!(d.set(w(1)));
        assert!(d.set(Watchpoint { limit: 2.0, ..w(1) }));
        assert_eq!(d.watchpoints.len(), 1, "the same output is replaced");
        for n in 2..100 {
            d.set(w(n));
        }
        assert_eq!(d.watchpoints.len(), MAX_WATCHPOINTS);
        d.clear(NodeId(1), 0);
        assert!(d.get(NodeId(1), 0).is_none());
    }
}
