//! Debugging a running graph: watchpoints on a wire's value that stop the engine when it passes a
//! limit, and stepping the stopped engine one audio block at a time. A wire carries its source
//! output's value, so a watchpoint sits on an output (set in the Console); watchpoints are saved
//! with the document. **Show Flow** animates what moves along the wires.

use weavecraft_engine::Command;
use weavecraft_graph::NodeId;
pub use weavecraft_graph::Watchpoint;

use crate::app::WeaveApp;

/// The debugger's view state.
#[derive(Default)]
pub struct DebugUi {
    /// Wires show what flows along them while the engine runs.
    pub flow: bool,
}

/// The watchpoint on an output, if the document has one.
pub fn get(app: &WeaveApp, node: NodeId, port: usize) -> Option<Watchpoint> {
    app.session.document().extras.watchpoints.iter().find(|w| w.node == node && usize::from(w.port) == port).copied()
}

/// Sets or replaces the watchpoint on an output (one undo step; refused past the limit).
pub fn set(app: &mut WeaveApp, w: Watchpoint) {
    app.apply(Command::SetWatchpoint { watchpoint: w });
}

/// Takes the watchpoint off an output.
pub fn clear(app: &mut WeaveApp, node: NodeId, port: usize) {
    if let Ok(port) = u16::try_from(port)
        && get(app, node, usize::from(port)).is_some()
    {
        app.apply(Command::RemoveWatchpoint { node, port });
    }
}

/// Stops the engine at the first watchpoint whose output is past its limit, and says which.
/// Watchpoints on outputs that are gone are dropped.
pub fn check(app: &mut WeaveApp) {
    let doc = app.session.document();
    if doc.extras.watchpoints.is_empty() {
        return;
    }
    // watchpoints on outputs that are gone wait quietly (an undo may bring the node back)
    let hit = doc.extras.watchpoints.iter().find_map(|w| {
        let v = app.runner.output(w.node, usize::from(w.port)).and_then(|v| v.scalar())?;
        w.hit(v).then_some((*w, v))
    });
    if let Some((w, v)) = hit {
        let doc = app.session.document();
        let (node, port) = doc.graph.node(w.node).map_or_else(
            || (w.node.to_string(), String::new()),
            |n| (n.name.clone(), n.outputs.get(usize::from(w.port)).map(|p| p.name.clone()).unwrap_or_default()),
        );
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
