//! WeaveCraft's MCP tools (layer 6), served over stdio by craft-mcp-server
//! (`weavecraft-cli mcp [file]`). The tools drive the same [`Session`] and commands as the GUI,
//! so an agent's edits land in the same undo history: discover node types, add and wire nodes,
//! start from a template, and render the graph offline to hear and see what it does.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::path::Path;

mod splat_tools;

use craft_mcp_server::{Effect, Info, Server, Tools, object, string, text_result, tool};
use serde_json::{Value, json};
use weavecraft_engine::{Applied, Command, Session};
use weavecraft_graph::Document;
use weavecraft_nodes::demos::{TEMPLATES, template};
use weavecraft_nodes::{Family, registry};

/// The longest JSON-RPC line the server reads.
pub const MAX_LINE: usize = 16 << 20;
/// The longest render an agent may ask for, in seconds.
pub const MAX_AGENT_RENDER: f64 = 60.0;

/// The tool set over one session.
pub struct WeaveTools {
    pub session: Session,
    /// The splat scene the splat tools work on.
    pub splat: splat_tools::SplatState,
}

fn ok(v: Value) -> Value {
    text_result(v.to_string(), false)
}

fn err(e: impl std::fmt::Display) -> Value {
    text_result(e.to_string(), true)
}

/// Every node type (or those of one family, by its id such as `audio` or `splat`) as JSON:
/// type, name, family, workspace, clock, ports and parameters.
pub fn node_types(family: Option<&str>) -> Value {
    let list: Vec<Value> = registry()
        .iter()
        .filter(|d| family.is_none_or(|f| family_id(d.family) == f))
        .map(|d| {
            json!({
                "kind": d.kind,
                "name": d.label,
                "family": family_id(d.family),
                "workspace": d.workspace.id(),
                "clock": d.clock.label(),
                "about": d.about,
                "inputs": d.inputs.iter().map(|(n, k)| json!({"name": n, "kind": k})).collect::<Vec<_>>(),
                "outputs": d.outputs.iter().map(|(n, k)| json!({"name": n, "kind": k})).collect::<Vec<_>>(),
                "params": d.params,
            })
        })
        .collect();
    json!(list)
}

fn family_id(f: Family) -> String {
    f.label().to_lowercase()
}

/// Renders `doc` offline for `seconds` and writes the sound to `wav` (32-bit float) and the last
/// frame to `png` when asked; returns a summary of what came out.
pub fn render_to(doc: &Document, seconds: f64, wav: Option<&Path>, png: Option<&Path>) -> Result<Value, String> {
    let r = weavecraft_sched::render(doc, seconds);
    let peak = r.audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let rms = (r.audio.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / r.audio.len().max(1) as f64).sqrt();
    if let Some(p) = wav {
        let bytes = craft_audio::pcm_export::write_wav(&r.audio, 1, r.sample_rate, craft_audio::pcm_export::SampleFormat::Float32)?;
        craft_atomic::atomic_write(p, &bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let frame = r.frame.as_ref().map(|f| json!({"width": f.width, "height": f.height, "mean_rgb": &f.mean()[..3]}));
    if let Some(p) = png {
        let f = r.frame.as_ref().ok_or("the graph has no texture output to save")?;
        let mut bytes = Vec::new();
        craft_png::write_8bit(&mut bytes, f.width, f.height, craft_png::Layout::Rgba, &f.to_rgba8()).map_err(|e| e.to_string())?;
        craft_atomic::atomic_write(p, &bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(json!({
        "seconds": seconds,
        "sample_rate": r.sample_rate,
        "samples": r.audio.len(),
        "peak": peak,
        "rms": rms,
        "frames": r.frames,
        "frame": frame,
        "dropped_events": r.dropped,
        "warnings": r.warnings,
        "wav": wav.map(|p| p.display().to_string()),
        "png": png.map(|p| p.display().to_string()),
    }))
}

impl Tools for WeaveTools {
    fn instructions(&self) -> String {
        "WeaveCraft: a real-time node graph shared by five workspaces (live, spectral, track, foley, splat). \
         Find node types with `node_types`, add them with `add_node`, wire them with `apply` \
         ({\"cmd\":\"connect\",\"edge\":{\"from\":{\"node\":0,\"port\":0},\"to\":{\"node\":1,\"port\":0}}}), \
         or start from `templates`/`new_from_template`. `render` runs the graph offline and reports its \
         sound and picture (and can write a WAV and a PNG). Every edit is one undo step."
            .into()
    }

    fn list(&mut self) -> Vec<Value> {
        vec![
            tool("document", "Document", "The open document as JSON: title, transport, workspace, nodes and wires.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "node_types",
                "Node types",
                "The node types: kind, name, family, workspace, clock, ports and parameters with their ranges.",
                object(
                    json!({"family": string("Only this family: audio, effects, control, events, midi, texture, geometry, splat, spectral, track, physics, foley or data")}),
                    &[],
                ),
                Effect::ReadOnly,
            ),
            tool(
                "add_node",
                "Add node",
                "Add a node of a registered type with its ports and default parameters. Returns its id.",
                object(
                    json!({
                        "kind": string("The node type, e.g. audio.osc"),
                        "x": {"type": "number", "description": "Position in the editor"},
                        "y": {"type": "number", "description": "Position in the editor"},
                        "params": {"type": "object", "description": "Parameter values by key; others keep their defaults"}
                    }),
                    &["kind"],
                ),
                Effect::Edits,
            ),
            tool(
                "apply",
                "Apply command",
                "Apply one engine command, e.g. {\"cmd\":\"set_param\",\"id\":0,\"key\":\"freq\",\"value\":440}. Returns the new node id for add_node.",
                object(json!({"command": {"type": "object", "description": "The command, tagged by `cmd`"}}), &["command"]),
                Effect::Edits,
            ),
            tool("templates", "Templates", "The ready-made documents new_from_template can start from.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "new_from_template",
                "New from template",
                "Replace the open document with a template (unsaved).",
                object(json!({"id": string("The template id")}), &["id"]),
                Effect::Replaces,
            ),
            tool(
                "render",
                "Render",
                "Run the graph offline for some seconds and report its peak and RMS level, frames and warnings; optionally write the sound (WAV) and the last frame (PNG).",
                object(
                    json!({
                        "seconds": {"type": "number", "description": "How long to run, up to 60 s (default 2)"},
                        "wav": string("Where to write the sound (.wav)"),
                        "png": string("Where to write the last frame (.png)")
                    }),
                    &[],
                ),
                Effect::Files,
            ),
            tool("undo", "Undo", "Take back the last step.", object(json!({}), &[]), Effect::Edits),
            tool("redo", "Redo", "Apply the last undone step again.", object(json!({}), &[]), Effect::Edits),
            tool("history", "History", "The undo history, oldest first.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "save",
                "Save",
                "Save the document, to `path` or to its own file.",
                object(json!({"path": string("Where to save (.weave)")}), &[]),
                Effect::Files,
            ),
        ]
        .into_iter()
        .chain(splat_tools::list())
        .collect()
    }

    fn call(&mut self, name: &str, args: &Value) -> Value {
        match name {
            "document" => match serde_json::to_value(self.session.document()) {
                Ok(v) => ok(v),
                Err(e) => err(e),
            },
            "node_types" => ok(node_types(args.get("family").and_then(Value::as_str))),
            "add_node" => self.add_node(args),
            "apply" => {
                let cmd: Command = match serde_json::from_value(args.get("command").cloned().unwrap_or(Value::Null)) {
                    Ok(c) => c,
                    Err(e) => return err(format!("not a command: {e}")),
                };
                self.apply(cmd)
            }
            "templates" => {
                ok(json!(TEMPLATES.iter().map(|t| json!({"id": t.id, "title": t.title, "workspace": t.workspace.id(), "about": t.about})).collect::<Vec<_>>()))
            }
            "new_from_template" => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                let Some(doc) = template(id) else { return err(format!("no template `{id}`")) };
                match Session::from_document(doc) {
                    Ok(s) => {
                        self.session = s;
                        ok(json!({"nodes": self.session.document().graph.node_count()}))
                    }
                    Err(e) => err(e),
                }
            }
            "render" => {
                let seconds = args.get("seconds").and_then(Value::as_f64).unwrap_or(2.0);
                if !(seconds.is_finite() && seconds > 0.0 && seconds <= MAX_AGENT_RENDER) {
                    return err(format!("seconds must be between 0 and {MAX_AGENT_RENDER}"));
                }
                let wav = args.get("wav").and_then(Value::as_str).map(Path::new);
                let png = args.get("png").and_then(Value::as_str).map(Path::new);
                render_to(self.session.document(), seconds, wav, png).map_or_else(err, ok)
            }
            "undo" => self.session.undo().map_or_else(err, |l| ok(json!({"undone": l}))),
            "redo" => self.session.redo().map_or_else(err, |l| ok(json!({"redone": l}))),
            "history" => ok(json!(self.session.history())),
            "save" => {
                let path = args.get("path").and_then(Value::as_str).map(Path::new);
                match self.session.save(path) {
                    Ok(p) => ok(json!({"saved": p.display().to_string()})),
                    Err(e) => err(e),
                }
            }
            other => splat_tools::call(&mut self.splat, other, args).unwrap_or_else(|| err(format!("no tool `{other}`"))),
        }
    }
}

impl WeaveTools {
    fn apply(&mut self, cmd: Command) -> Value {
        match self.session.apply(cmd) {
            Ok(Applied::Node(id)) => ok(json!({"node": id.0})),
            Ok(Applied::Done) => ok(json!({"ok": true})),
            Err(e) => err(e),
        }
    }

    fn add_node(&mut self, args: &Value) -> Value {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or_default();
        let pos = [args.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32, args.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32];
        let Some(mut spec) = weavecraft_nodes::spec(kind, pos) else { return err(format!("no node type `{kind}`; see node_types")) };
        if let Some(params) = args.get("params").and_then(Value::as_object) {
            for (k, v) in params {
                match (spec.params.get_mut(k), v.as_f64()) {
                    (Some(slot), Some(v)) if v.is_finite() => *slot = v,
                    _ => return err(format!("`{kind}` has no number parameter `{k}`")),
                }
            }
        }
        self.apply(Command::AddNode { node: spec })
    }
}

/// A server over `session`.
pub fn server(session: Session) -> Server<WeaveTools> {
    Server::new(
        Info { name: "weavecraft", title: "WeaveCraft", version: env!("CARGO_PKG_VERSION"), max_line: MAX_LINE },
        WeaveTools { session, splat: splat_tools::SplatState::default() },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(s: &mut Server<WeaveTools>, id: u64, name: &str, args: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
        let reply = s.handle_line(&line).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    fn started() -> Server<WeaveTools> {
        let mut s = server(Session::new("Set"));
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": craft_mcp_server::PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
        assert!(s.handle_line(&init.to_string()).is_some());
        let _ = s.handle_line(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
        s
    }

    fn is_error(r: &Value) -> bool {
        // the server omits isError on success
        r["result"]["isError"].as_bool().unwrap_or(false)
    }

    fn text(r: &Value) -> Value {
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap_or("null")).unwrap_or(Value::Null)
    }

    #[test]
    fn an_agent_adds_a_node_and_undoes_it() {
        let mut s = started();
        let r = call(&mut s, 1, "apply", json!({"command": {"cmd": "add_node", "node": {"kind": "live.lfo", "name": "LFO", "clock": "control"}}}));
        assert!(!is_error(&r), "{r}");
        assert_eq!(s.tools().session.document().graph.node_count(), 1);
        let r = call(&mut s, 2, "apply", json!({"command": {"cmd": "nonsense"}}));
        assert!(is_error(&r), "{r}");
        call(&mut s, 3, "undo", json!({}));
        assert!(s.tools().session.document().graph.is_empty());
    }

    #[test]
    fn an_agent_builds_a_patch_and_hears_it() {
        let mut s = started();
        let r = call(&mut s, 1, "node_types", json!({"family": "foley"}));
        assert!(text(&r).as_array().is_some_and(|a| a.len() >= 4), "{r}");
        let osc = text(&call(&mut s, 2, "add_node", json!({"kind": "audio.osc", "params": {"freq": 330.0}})))["node"].as_u64().unwrap();
        let out = text(&call(&mut s, 3, "add_node", json!({"kind": "audio.out", "x": 200.0})))["node"].as_u64().unwrap();
        let r = call(&mut s, 4, "apply", json!({"command": {"cmd": "connect", "edge": {"from": {"node": osc, "port": 0}, "to": {"node": out, "port": 0}}}}));
        assert!(!is_error(&r), "{r}");
        let r = call(&mut s, 5, "render", json!({"seconds": 0.5}));
        let report = text(&r);
        assert!(report["rms"].as_f64().unwrap() > 0.1, "{r}");
        assert!(is_error(&call(&mut s, 6, "add_node", json!({"kind": "audio.osc", "params": {"nope": 1.0}}))));
        assert!(is_error(&call(&mut s, 7, "render", json!({"seconds": 1.0e9}))));
    }

    #[test]
    fn a_template_replaces_the_document_and_renders_a_picture() {
        let mut s = started();
        let r = call(&mut s, 1, "new_from_template", json!({"id": "splat"}));
        assert!(!is_error(&r), "{r}");
        let report = text(&call(&mut s, 2, "render", json!({"seconds": 0.2})));
        assert!(report["frame"]["width"].as_u64().is_some_and(|w| w > 0), "{report}");
    }
}
