//! WeaveCraft's MCP tools (layer 4), served over stdio by craft-mcp-server
//! (`weavecraft-cli mcp [file]`). The tools drive the same [`Session`] and commands as the GUI,
//! so an agent's edits land in the same undo history. This is the phase-1 stub: document, graph
//! and history tools; node families, rendering and transport control come with the engine core.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::path::Path;

use craft_mcp_server::{Effect, Info, Server, Tools, object, string, text_result, tool};
use serde_json::{Value, json};
use weavecraft_engine::{Applied, Command, Session};

/// The longest JSON-RPC line the server reads.
pub const MAX_LINE: usize = 16 << 20;

/// The tool set over one session.
pub struct WeaveTools {
    pub session: Session,
}

fn ok(v: Value) -> Value {
    text_result(v.to_string(), false)
}

fn err(e: impl std::fmt::Display) -> Value {
    text_result(e.to_string(), true)
}

impl Tools for WeaveTools {
    fn instructions(&self) -> String {
        "WeaveCraft: a real-time node graph shared by five workspaces (live, spectral, track, foley, splat). \
         Read with `document`; change it with `apply` (one engine command as JSON, one undo step each); \
         `undo`, `redo` and `save` work as in the app."
            .into()
    }

    fn list(&mut self) -> Vec<Value> {
        vec![
            tool("document", "Document", "The open document as JSON: title, transport, workspace, nodes and wires.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "apply",
                "Apply command",
                "Apply one engine command, e.g. {\"cmd\":\"add_node\",\"node\":{\"kind\":\"live.lfo\",\"name\":\"LFO\",\"clock\":\"control\"}}. Returns the new node id for add_node.",
                object(json!({"command": {"type": "object", "description": "The command, tagged by `cmd`"}}), &["command"]),
                Effect::Edits,
            ),
            tool("undo", "Undo", "Take back the last step.", object(json!({}), &[]), Effect::Edits),
            tool("redo", "Redo", "Apply the last undone step again.", object(json!({}), &[]), Effect::Edits),
            tool("history", "History", "The undo history, oldest first.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "save",
                "Save",
                "Save the document, to `path` or to its own file.",
                object(json!({"path": string("Where to save (.weave)")}), &[]),
                Effect::Edits,
            ),
        ]
    }

    fn call(&mut self, name: &str, args: &Value) -> Value {
        match name {
            "document" => match serde_json::to_value(self.session.document()) {
                Ok(v) => ok(v),
                Err(e) => err(e),
            },
            "apply" => {
                let cmd: Command = match serde_json::from_value(args.get("command").cloned().unwrap_or(Value::Null)) {
                    Ok(c) => c,
                    Err(e) => return err(format!("not a command: {e}")),
                };
                match self.session.apply(cmd) {
                    Ok(Applied::Node(id)) => ok(json!({"node": id.0})),
                    Ok(Applied::Done) => ok(json!({"ok": true})),
                    Err(e) => err(e),
                }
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
            other => err(format!("no tool `{other}`")),
        }
    }
}

/// A server over `session`.
pub fn server(session: Session) -> Server<WeaveTools> {
    Server::new(Info { name: "weavecraft", title: "WeaveCraft", version: env!("CARGO_PKG_VERSION"), max_line: MAX_LINE }, WeaveTools { session })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(s: &mut Server<WeaveTools>, id: u64, name: &str, args: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
        let reply = s.handle_line(&line).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    #[test]
    fn an_agent_adds_a_node_and_undoes_it() {
        let mut s = server(Session::new("Set"));
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": craft_mcp_server::PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
        assert!(s.handle_line(&init.to_string()).is_some());
        let _ = s.handle_line(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
        let r = call(&mut s, 1, "apply", json!({"command": {"cmd": "add_node", "node": {"kind": "live.lfo", "name": "LFO", "clock": "control"}}}));
        assert!(!r["result"]["isError"].as_bool().unwrap_or(false), "{r}"); // the server omits isError on success
        assert_eq!(s.tools().session.document().graph.node_count(), 1);
        let r = call(&mut s, 2, "apply", json!({"command": {"cmd": "nonsense"}}));
        assert_eq!(r["result"]["isError"], json!(true), "{r}");
        call(&mut s, 3, "undo", json!({}));
        assert!(s.tools().session.document().graph.is_empty());
    }
}
