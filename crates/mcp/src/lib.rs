//! WeaveCraft's MCP tools (layer 6), served over stdio by craft-mcp-server
//! (`weavecraft-cli mcp [file]`). The tools drive the same [`Session`] and commands as the GUI,
//! so an agent's edits land in the same undo history: discover node types, add and wire nodes,
//! start from a template, and render the graph offline to hear and see what it does.
//!
//! Every tool that reads or writes a file checks its path against the [`Roots`] the server was
//! started with (house rule 18) and refuses paths outside them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub mod roots;
pub use roots::Roots;

pub mod batch;
pub mod dnssd;
pub mod remote;
pub mod remote_page;
mod splat_tools;
pub mod sync_net;
pub mod tempo_net;
pub mod ws;

pub use craft_mcp_server::Server;
use craft_mcp_server::{Effect, Info, Tools, object, string, text_result, tool};
use serde_json::{Value, json};
use weavecraft_engine::{Applied, Command, Session};
use weavecraft_graph::{Document, Edge, NodeId, Socket};
use weavecraft_media::{carry, models, package, variations};
use weavecraft_nodes::demos::{TEMPLATES, template};
use weavecraft_nodes::{Family, registry};
use weavecraft_sched::Runner;

/// The longest JSON-RPC line the server reads.
pub const MAX_LINE: usize = 16 << 20;
/// The longest render an agent may ask for, in seconds.
pub const MAX_AGENT_RENDER: f64 = 60.0;

/// The tool set over one session.
pub struct WeaveTools {
    pub session: Session,
    /// The splat scene the splat tools work on.
    pub splat: splat_tools::SplatState,
    /// The folders file tools may read and write.
    pub roots: Roots,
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
/// frame to `png` when asked; both carry the graph that made them. Returns a summary of what came
/// out.
pub fn render_to(doc: &Document, seconds: f64, wav: Option<&Path>, png: Option<&Path>) -> Result<Value, String> {
    weavecraft_media::render::render_files(doc, seconds, wav, png, true)
}

/// The engine commands, each with an example, for `commands` and for anyone writing a command
/// file for `weavecraft-cli run`.
pub fn command_catalogue() -> Value {
    let mut all = json!([
        {"cmd": "add_node", "about": "Add a node (prefer the add_node tool).", "example": {"cmd": "add_node", "node": {"kind": "audio.osc", "name": "Oscillator", "clock": "audio"}}},
        {"cmd": "add_wired", "about": "Add a node wired to a port already in the graph, as one step: side from_output feeds the new node's input port from an existing output; side to_input feeds an existing input (replacing its wire) from the new node's output port. With `parent` the node goes inside that subgraph, where the wire's other end must be.", "example": {"cmd": "add_wired", "node": {"kind": "audio.out", "name": "Audio Out", "clock": "audio"}, "wire": {"side": "from_output", "from": {"node": 0, "port": 0}, "port": 0}}},
        {"cmd": "remove_node", "about": "Delete a node and its wires.", "example": {"cmd": "remove_node", "id": 0}},
        {"cmd": "connect", "about": "Wire an output to an input.", "example": {"cmd": "connect", "edge": {"from": {"node": 0, "port": 0}, "to": {"node": 1, "port": 0}}}},
        {"cmd": "disconnect", "about": "Remove a wire.", "example": {"cmd": "disconnect", "edge": {"from": {"node": 0, "port": 0}, "to": {"node": 1, "port": 0}}}},
        {"cmd": "set_param", "about": "Set a parameter (value null clears it).", "example": {"cmd": "set_param", "id": 0, "key": "freq", "value": 440.0}},
        {"cmd": "set_params", "about": "Set several parameters of one node as one undo step (at most 64; all or none).", "example": {"cmd": "set_params", "id": 0, "values": [["x0", 0.25], ["y0", 0.3]]}},
        {"cmd": "move_node", "about": "Move a node in the editor.", "example": {"cmd": "move_node", "id": 0, "pos": [120.0, 40.0]}},
        {"cmd": "rename", "about": "Rename the document.", "example": {"cmd": "rename", "title": "Set"}},
        {"cmd": "set_transport", "about": "Sample rate, frame rate and tempo.", "example": {"cmd": "set_transport", "transport": {"sample_rate": 48000, "frame_rate": 60.0, "bpm": 120.0}}},
        {"cmd": "set_workspace", "about": "Which workspace the document shows.", "example": {"cmd": "set_workspace", "workspace": "foley"}},
        {"cmd": "set_macro", "about": "A dashboard macro: one 0..1 control driving many parameters.", "example": {"cmd": "set_macro", "name": "Energy", "targets": [{"node": 0, "key": "freq", "from": 110.0, "to": 880.0}]}},
        {"cmd": "set_macro_value", "about": "Move a macro and every parameter it drives.", "example": {"cmd": "set_macro_value", "name": "Energy", "value": 0.5}},
        {"cmd": "remove_macro", "about": "Delete a macro.", "example": {"cmd": "remove_macro", "name": "Energy"}},
        {"cmd": "save_snapshot", "about": "Copy every parameter into a named snapshot.", "example": {"cmd": "save_snapshot", "name": "Soft"}},
        {"cmd": "recall_snapshot", "about": "Put a snapshot's parameters back.", "example": {"cmd": "recall_snapshot", "name": "Soft"}},
        {"cmd": "remove_snapshot", "about": "Delete a snapshot.", "example": {"cmd": "remove_snapshot", "name": "Soft"}},
        {"cmd": "set_morph_corner", "about": "Snapshot at a morph pad corner: 0 top left, 1 top right, 2 bottom left, 3 bottom right.", "example": {"cmd": "set_morph_corner", "corner": 0, "snapshot": "Soft"}},
        {"cmd": "set_morph_point", "about": "Move the morph pad's point (0..1 each) and blend the corners' parameters.", "example": {"cmd": "set_morph_point", "x": 0.5, "y": 0.5}},
        {"cmd": "add_bookmark", "about": "Save a place in the node editor.", "example": {"cmd": "add_bookmark", "bookmark": {"name": "Drums", "pan": [0.0, 0.0]}}},
        {"cmd": "remove_bookmark", "about": "Delete a bookmark.", "example": {"cmd": "remove_bookmark", "name": "Drums"}},
        {"cmd": "toggle_favourite", "about": "Star or unstar a node type in the library.", "example": {"cmd": "toggle_favourite", "kind": "audio.osc"}},
        {"cmd": "add_media", "about": "Register a file or a folder of numbered pictures the project uses.", "example": {"cmd": "add_media", "media": {"name": "shot", "path": "shot/", "kind": "sequence"}}},
        {"cmd": "remove_media", "about": "Forget a media reference.", "example": {"cmd": "remove_media", "name": "shot"}},
        {"cmd": "set_link", "about": "Tie a parameter to a source while the graph runs: lfo (rate, wave), beat (cycles per beat, wave), envelope (beats, decay), level, node (node, port: a control output) or expr (expr over t, beat, bpm, level, base). depth scales the source around the parameter's value; replace sets the value to the source.", "example": {"cmd": "set_link", "link": {"node": 0, "key": "freq", "source": "beat", "cycles": 1.0, "wave": "sine", "depth": 100.0}}},
        {"cmd": "remove_link", "about": "Untie a parameter from its source.", "example": {"cmd": "remove_link", "node": 0, "key": "freq"}},
        {"cmd": "rename_node", "about": "Rename a node.", "example": {"cmd": "rename_node", "id": 0, "name": "Bass"}},
        {"cmd": "collapse_to_subgraph", "about": "Move nodes (all in one graph) into a new subgraph node; wires crossing the selection go through new exposed ports. Returns the subgraph's id.", "example": {"cmd": "collapse_to_subgraph", "nodes": [0, 1], "name": "Voice"}},
        {"cmd": "expand_subgraph", "about": "Put a subgraph's nodes back in its place and join its wires.", "example": {"cmd": "expand_subgraph", "id": 2}},
        {"cmd": "add_node_in", "about": "Add a node inside a subgraph.", "example": {"cmd": "add_node_in", "parent": 2, "node": {"kind": "audio.osc", "name": "Oscillator", "clock": "audio"}}},
        {"cmd": "add_subgraph_port", "about": "Add an exposed input (or with output true, an output) to a subgraph.", "example": {"cmd": "add_subgraph_port", "id": 2, "output": false, "name": "pitch", "kind": "control"}},
        {"cmd": "remove_subgraph_port", "about": "Remove an exposed port of a subgraph and the wires on it.", "example": {"cmd": "remove_subgraph_port", "id": 2, "output": false, "index": 0}},
        {"cmd": "rename_subgraph_port", "about": "Rename an exposed port of a subgraph.", "example": {"cmd": "rename_subgraph_port", "id": 2, "output": true, "index": 0, "name": "mix"}},
        {"cmd": "remove_footage", "about": "Take a clip out of the Track footage bin and out of the chain (add clips with the footage_add tool).", "example": {"cmd": "remove_footage", "name": "plate"}},
        {"cmd": "move_footage", "about": "Move the footage bin's clip at `from` to `to`.", "example": {"cmd": "move_footage", "from": 1, "to": 0}},
        {"cmd": "set_footage_camera", "about": "The camera (0 to 15) a bin clip was shot with; clips of one camera share one solved lens and must have one picture size.", "example": {"cmd": "set_footage_camera", "name": "pickup", "camera": 1}},
        {"cmd": "set_footage_chain", "about": "Replace the footage chain: bin clips played in order, each from frame `start` to frame `end` (0-based, both included); a clip may come more than once; `continues` carries the trackers on from the entry before instead of starting a new shot. A Footage Chain node (texture.footage) plays it.", "example": {"cmd": "set_footage_chain", "chain": [{"clip": "plate", "start": 0, "end": 99}, {"clip": "pickup", "start": 10, "end": 40, "continues": false}]}}
    ]);
    // the node editor's layout commands, in a list of their own (one `json!` this long hits the
    // macro recursion limit)
    let layout = json!([
        {"cmd": "move_nodes", "about": "Move several nodes as one step.", "example": {"cmd": "move_nodes", "nodes": [{"id": 0, "pos": [0.0, 0.0]}, {"id": 1, "pos": [220.0, 0.0]}]}},
        {"cmd": "resize_node", "about": "Resize a node (size null fits its content).", "example": {"cmd": "resize_node", "id": 0, "pos": [0.0, 0.0], "size": [260.0, 120.0]}},
        {"cmd": "arrange_nodes", "about": "Place and size several nodes as one step.", "example": {"cmd": "arrange_nodes", "nodes": [{"id": 0, "pos": [0.0, 0.0], "size": null}]}},
        {"cmd": "remove_nodes", "about": "Delete several nodes and their wires as one step.", "example": {"cmd": "remove_nodes", "ids": [0, 1]}},
        {"cmd": "paste_nodes", "about": "Add copies of nodes (as `graph` lists them, ids only tie the wires) offset by `offset`, with the wires between them; with `parent`, inside that subgraph. A copied subgraph brings copies of everything inside it under fresh ids; its inputs and outputs nodes cannot be copied on their own.", "example": {"cmd": "paste_nodes", "nodes": [{"id": 0, "kind": "live.lfo", "name": "LFO", "clock": "control"}], "edges": [], "offset": [24.0, 24.0]}},
        {"cmd": "add_group", "about": "A titled, coloured frame in the node editor (colour 0..7); returns its id.", "example": {"cmd": "add_group", "group": {"name": "Drums", "colour": 2, "pos": [0.0, 0.0], "size": [400.0, 240.0]}}},
        {"cmd": "set_group", "about": "Rename, recolour or resize a group.", "example": {"cmd": "set_group", "group": {"id": 0, "name": "Beat", "colour": 4, "pos": [0.0, 0.0], "size": [420.0, 260.0]}}},
        {"cmd": "move_group", "about": "Move a group's frame and the nodes inside it as one step.", "example": {"cmd": "move_group", "id": 0, "pos": [40.0, 0.0], "nodes": [{"id": 0, "pos": [60.0, 30.0]}]}},
        {"cmd": "remove_group", "about": "Ungroup: the frame goes, its nodes stay.", "example": {"cmd": "remove_group", "id": 0}}
    ]);
    if let (Some(all), Some(layout)) = (all.as_array_mut(), layout.as_array()) {
        all.extend(layout.iter().cloned());
    }
    all
}

/// The footage bin and chain as JSON: the clips, the chain's segments, its length and problems.
pub fn footage_json(doc: &Document) -> Value {
    let f = &doc.extras.footage;
    json!({
        "clips": f.clips,
        "chain": f.chain,
        "segments": f.segments(),
        "frames": f.len(),
        "problems": f.problems(),
    })
}

/// The graph as text an agent can read at a glance: each node with its id, type, parameters and
/// where each input comes from. A subgraph node lists the graph inside it under `subgraph`, with
/// the ids of its inputs and outputs nodes.
pub fn describe(doc: &Document) -> Value {
    json!({"title": doc.title, "nodes": describe_graph(&doc.graph, 0), "wires": doc.graph.total_edges(), "macros": doc.extras.macros.iter().map(|m| &m.name).collect::<Vec<_>>(), "snapshots": doc.extras.snapshots.iter().map(|s| &s.name).collect::<Vec<_>>(), "bookmarks": doc.extras.bookmarks.iter().map(|b| &b.name).collect::<Vec<_>>()})
}

fn describe_graph(g: &weavecraft_graph::Graph, level: usize) -> Vec<Value> {
    g.nodes()
        .map(|n| {
            let inputs: Vec<Value> = n
                .inputs
                .iter()
                .enumerate()
                .map(|(k, p)| {
                    let from = g.edges().iter().find(|e| e.to.node == n.id && usize::from(e.to.port) == k).map(|e| json!({"node": e.from.node.0, "port": e.from.port}));
                    json!({"name": p.name, "kind": p.kind, "from": from})
                })
                .collect();
            let mut v = json!({"id": n.id.0, "kind": n.kind, "name": n.name, "clock": n.clock.label(), "params": n.params, "inputs": inputs, "outputs": n.outputs.iter().map(|p| json!({"name": p.name, "kind": p.kind})).collect::<Vec<_>>()});
            // the depth is held by the document's limits; the check keeps this walk bounded anyway
            if let (Some(sub), Some(obj)) = (n.subgraph.as_deref(), v.as_object_mut())
                && level < weavecraft_core::limits::MAX_SUBGRAPH_DEPTH
            {
                obj.insert("subgraph".into(), json!({"inputs_node": sub.inputs.0, "outputs_node": sub.outputs.0, "nodes": describe_graph(&sub.graph, level + 1)}));
            }
            v
        })
        .collect()
}

fn node_label(doc: &Document, id: NodeId) -> String {
    doc.graph.node(id).map_or_else(|| id.to_string(), |n| n.name.clone())
}

/// Runs the graph for `seconds` and reports what every node's outputs hold, which nodes are in
/// trouble and how long each node took.
pub fn probe(doc: &Document, seconds: f64) -> Value {
    let mut r = Runner::new(doc, weavecraft_sched::DEFAULT_BLOCK);
    r.set_capture(false);
    let flat = doc.graph.flattened();
    for n in flat.nodes.values() {
        for k in 0..n.outputs.len() {
            r.watch(n.id, k);
        }
    }
    r.run_for(seconds);
    let outputs: Vec<Value> = flat
        .nodes
        .values()
        .flat_map(|n| {
            let r = &r;
            n.outputs.iter().enumerate().map(move |(k, p)| {
                let v = r.output(n.id, k);
                let hist = r.probe(n.id, k);
                let (lo, hi) = hist.iter().fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
                json!({
                    "node": n.id.0, "name": n.name, "port": k, "output": p.name,
                    "value": v.map_or_else(|| "none".to_string(), |v| v.describe()),
                    "scalar": v.and_then(|v| v.scalar()),
                    "min": if hist.is_empty() { Value::Null } else { json!(lo) },
                    "max": if hist.is_empty() { Value::Null } else { json!(hi) },
                })
            })
        })
        .collect();
    json!({"seconds": seconds, "outputs": outputs, "problems": problems_json(doc, &r)})
}

fn problems_json(doc: &Document, r: &Runner) -> Vec<Value> {
    r.problems().iter().map(|(id, p)| json!({"node": id.0, "name": node_label(doc, *id), "error": p.error, "text": p.text})).collect()
}

/// Runs the graph for `seconds` and reports what each node cost (microseconds per tick, the
/// dearest first) and how much of its time budget the engine used.
pub fn profile(doc: &Document, seconds: f64) -> Value {
    let mut r = Runner::new(doc, weavecraft_sched::DEFAULT_BLOCK);
    r.set_capture(false);
    r.run_for(seconds);
    let m = r.monitor();
    json!({
        "seconds": seconds,
        "block_budget_us": m.budget_us,
        "block_avg_us": m.avg_us(),
        "block_peak_us": m.peak_us(),
        "load": m.load(),
        "overruns": m.overruns,
        "nodes": r.cook_table().iter().map(|(id, c)| json!({
            "node": id.0, "name": node_label(doc, *id),
            "kind": doc.graph.node(*id).map(|n| n.kind.clone()),
            "avg_us": c.avg_us, "max_us": c.max_us, "last_us": c.last_us, "ticks": c.calls,
        })).collect::<Vec<_>>(),
    })
}

/// The largest file `open_file` reads.
fn max_open_bytes() -> u64 {
    256 << 20
}

fn seconds_arg(args: &Value, default: f64) -> Result<f64, String> {
    let s = args.get("seconds").and_then(Value::as_f64).unwrap_or(default);
    if s.is_finite() && s > 0.0 && s <= MAX_AGENT_RENDER { Ok(s) } else { Err(format!("seconds must be between 0 and {MAX_AGENT_RENDER}")) }
}

fn id_arg(args: &Value, key: &str) -> Result<NodeId, String> {
    args.get(key).and_then(Value::as_u64).map(NodeId).ok_or_else(|| format!("`{key}` must be a node id"))
}

fn port_arg(args: &Value, key: &str) -> Result<u16, String> {
    args.get(key).and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).ok_or_else(|| format!("`{key}` must be a port number"))
}

fn edge_args(args: &Value) -> Result<Edge, String> {
    Ok(Edge {
        from: Socket { node: id_arg(args, "from")?, port: port_arg(args, "from_port")? },
        to: Socket { node: id_arg(args, "to")?, port: port_arg(args, "to_port")? },
    })
}

fn edge_schema() -> Value {
    json!({
        "from": {"type": "integer", "description": "Id of the node whose output feeds the wire"},
        "from_port": {"type": "integer", "description": "Output port number"},
        "to": {"type": "integer", "description": "Id of the node whose input takes the wire"},
        "to_port": {"type": "integer", "description": "Input port number"}
    })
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
                        "png": string("Where to write the last frame (.png)"),
                        "frames": string("Write every frame instead of the last: a .mov file, or the first part of numbered picture files"),
                        "format": {"type": "string", "enum": ["png", "exr", "prores"], "description": "How `frames` are written (default png)"},
                        "fps": {"type": "number", "description": "Frames per second for `frames` (default the document's)"},
                        "embed_graph": {"type": "boolean", "description": "Keep the graph inside the files so they can be opened again (default true)"},
                        "markers": {"type": "array", "items": {"type": "number"}, "description": "Timeline markers in seconds: render once to the last and write the sound between each pair of markers (from 0 to the first) to <wav stem>_01.wav, _02.wav, … beside `wav`, which is then required"}
                    }),
                    &[],
                ),
                Effect::Files,
            ),
            tool(
                "describe",
                "Describe",
                "The graph at a glance: each node with its id, type, parameters and where each input comes from, plus the macros, snapshots and bookmarks.",
                object(json!({}), &[]),
                Effect::ReadOnly,
            ),
            tool("commands", "Commands", "Every engine command with an example, for `apply` and command files.", object(json!({}), &[]), Effect::ReadOnly),
            tool(
                "set_param",
                "Set parameter",
                "Set one parameter of a node (one undo step).",
                object(json!({"id": {"type": "integer"}, "key": string("Parameter key"), "value": {"type": "number"}}), &["id", "key", "value"]),
                Effect::Edits,
            ),
            tool(
                "connect",
                "Connect",
                "Wire an output to an input (kinds must match).",
                object(edge_schema(), &["from", "from_port", "to", "to_port"]),
                Effect::Edits,
            ),
            tool("disconnect", "Disconnect", "Remove a wire.", object(edge_schema(), &["from", "from_port", "to", "to_port"]), Effect::Edits),
            tool("remove_node", "Remove node", "Delete a node and its wires.", object(json!({"id": {"type": "integer"}}), &["id"]), Effect::Edits),
            tool(
                "move_node",
                "Move node",
                "Move a node in the editor.",
                object(json!({"id": {"type": "integer"}, "x": {"type": "number"}, "y": {"type": "number"}}), &["id", "x", "y"]),
                Effect::Edits,
            ),
            tool(
                "probe",
                "Probe",
                "Run the graph for a few seconds and read what every node output holds (a value line, one number, and the lowest and highest it reached), with the nodes in trouble.",
                object(json!({"seconds": {"type": "number", "description": "How long to run, up to 60 s (default 1)"}}), &[]),
                Effect::ReadOnly,
            ),
            tool(
                "profile",
                "Profile",
                "Run the graph for a few seconds and report what each node cost per tick (dearest first) and how much of its time budget the engine used.",
                object(json!({"seconds": {"type": "number", "description": "How long to run, up to 60 s (default 1)"}}), &[]),
                Effect::ReadOnly,
            ),
            tool(
                "variations",
                "Variations",
                "Render the patch many times into a folder, each take a little different, as named and tagged WAV files (sound-library names and metadata unless `ucs` is false).",
                object(
                    json!({
                        "dir": string("The folder to write into"),
                        "count": {"type": "integer", "description": "How many takes, 1 to 256 (default 4)"},
                        "seconds": {"type": "number", "description": "Length of each, up to 60 s (default 2)"},
                        "seed": {"type": "integer", "description": "Batch seed; the same seed makes the same files (default 1)"},
                        "spread": {"type": "number", "description": "How far Foley parameters move between takes, 0 to 1 (default 0.25)"},
                        "name": string("The effect's name (default: the document's title)"),
                        "ucs": {"type": "boolean", "description": "Name files CatID_FXName01_Creator_Source.wav and write metadata (default true)"},
                        "category": string("Category, e.g. Impact (default: from the patch)"),
                        "subcategory": string("Subcategory, e.g. Metal"),
                        "creator": string("Creator in the file name (default WeaveCraft)"),
                        "source": string("Source in the file name (default Patch)"),
                        "peak_limit": {"type": "number", "description": "Scale takes louder than this peak (0 to 1) down to it; 0 leaves levels alone"}
                    }),
                    &["dir"],
                ),
                Effect::Files,
            ),
            tool(
                "package",
                "Package",
                "Write a zip with the document, its media files and a manifest, for another machine.",
                object(
                    json!({"out": string("Where to write the .zip"), "base": string("The folder relative media paths are relative to (default: the document's folder)")}),
                    &["out"],
                ),
                Effect::Files,
            ),
            tool(
                "check_models",
                "Check models",
                "Which models the document's nodes need, which are installed and what a download would cost.",
                object(json!({}), &[]),
                Effect::ReadOnly,
            ),
            tool(
                "open_file",
                "Open file",
                "Replace the open document with a .weave file, or with the graph a rendered PNG or WAV carries.",
                object(json!({"path": string("The file")}), &["path"]),
                Effect::Replaces,
            ),
            tool(
                "footage",
                "Footage",
                "The Track footage bin (clips with frames, rate, size and camera), the chain resolved into segments, its length in frames and what would stop it solving.",
                object(json!({}), &[]),
                Effect::ReadOnly,
            ),
            tool(
                "footage_add",
                "Add footage",
                "Read a folder of numbered pictures, a name with #### for the number, or a .mov/.mp4 movie, and add it to the footage bin (one undo step). Optionally put the whole clip at the end of the chain (a second step).",
                object(
                    json!({
                        "path": string("The footage, inside the automation read root"),
                        "name": string("The clip's name in the bin (default: from the path; made unique)"),
                        "camera": {"type": "integer", "description": "The camera it was shot with, 0 to 15 (default 0)"},
                        "chain": {"type": "boolean", "description": "Also put it at the end of the chain (default false)"}
                    }),
                    &["path"],
                ),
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
                let (wav, png) = match (self.out_path(args, "wav"), self.out_path(args, "png")) {
                    (Ok(w), Ok(p)) => (w, p),
                    (Err(e), _) | (_, Err(e)) => return err(e),
                };
                let embed = args.get("embed_graph").and_then(Value::as_bool).unwrap_or(true);
                if args.get("frames").is_some() {
                    use weavecraft_media::sequence::{PictureFormat, SequenceOptions, render_sequence};
                    let frames = match self.out_path(args, "frames") {
                        Ok(Some(p)) => p,
                        Ok(None) => return err("`frames` must be a path"),
                        Err(e) => return err(e),
                    };
                    let format = match args.get("format").and_then(Value::as_str) {
                        Some(f) => match PictureFormat::from_id(f) {
                            Some(f) => f,
                            None => return err("`format` is png, exr or prores"),
                        },
                        None => PictureFormat::Png,
                    };
                    let fps = args.get("fps").and_then(Value::as_f64).unwrap_or(self.session.document().transport.frame_rate);
                    if !(fps.is_finite() && (1.0..=240.0).contains(&fps)) {
                        return err("`fps` must be between 1 and 240");
                    }
                    let opts = SequenceOptions { seconds, fps, pictures: Some((frames, format)), wav, embed };
                    let (done, cancel) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicBool::new(false));
                    return render_sequence(self.session.document(), &opts, &done, &cancel).map_or_else(err, ok);
                }
                if let Some(markers) = args.get("markers") {
                    let Some(list) = markers.as_array() else { return err("`markers` must be a list of seconds") };
                    let Some(wav) = wav else { return err("rendering to markers needs `wav`, the name the region files are made from") };
                    let marks: Option<Vec<f64>> = list.iter().take(weavecraft_media::render::MAX_MARKERS + 1).map(Value::as_f64).collect();
                    let Some(marks) = marks else { return err("every marker must be a number of seconds") };
                    let bounds = match weavecraft_media::render::region_bounds(&marks, MAX_AGENT_RENDER) {
                        Ok(b) => b,
                        Err(e) => return err(e),
                    };
                    let paths = weavecraft_media::render::region_paths(&wav, bounds.len() - 1);
                    for p in &paths {
                        if let Err(e) = self.roots.writable(p) {
                            return err(e);
                        }
                    }
                    return weavecraft_media::render::render_regions(self.session.document(), &bounds, &paths, embed).map_or_else(err, ok);
                }
                weavecraft_media::render::render_files(self.session.document(), seconds, wav.as_deref(), png.as_deref(), embed).map_or_else(err, ok)
            }
            "describe" => ok(describe(self.session.document())),
            "commands" => ok(command_catalogue()),
            "set_param" => {
                let (id, key) = match (id_arg(args, "id"), args.get("key").and_then(Value::as_str)) {
                    (Ok(id), Some(k)) => (id, k.to_string()),
                    (Err(e), _) => return err(e),
                    _ => return err("`key` must be a parameter name"),
                };
                let Some(value) = args.get("value").and_then(Value::as_f64) else { return err("`value` must be a number") };
                self.apply(Command::SetParam { id, key, value: Some(value) })
            }
            "connect" => edge_args(args).map_or_else(err, |edge| self.apply(Command::Connect { edge })),
            "disconnect" => edge_args(args).map_or_else(err, |edge| self.apply(Command::Disconnect { edge })),
            "remove_node" => id_arg(args, "id").map_or_else(err, |id| self.apply(Command::RemoveNode { id })),
            "move_node" => {
                let id = match id_arg(args, "id") {
                    Ok(id) => id,
                    Err(e) => return err(e),
                };
                let f = |k: &str| args.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                self.apply(Command::MoveNode { id, pos: [f("x"), f("y")] })
            }
            "variations" => self.variations(args),
            "package" => {
                let Some(out) = args.get("out").and_then(Value::as_str) else { return err("`out` must be a file path") };
                let out = match self.roots.writable(Path::new(out)) {
                    Ok(p) => p,
                    Err(e) => return err(e),
                };
                let base = args
                    .get("base")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .or_else(|| self.session.path().and_then(Path::parent).map(Path::to_path_buf))
                    .unwrap_or_else(|| self.roots.read_root().to_path_buf());
                if let Err(e) = self.media_readable(&base) {
                    return err(e);
                }
                match package::package(self.session.document(), &base, &out) {
                    Ok(r) => ok(json!({"files": r.files, "bytes": r.bytes, "missing_media": r.missing, "package": out.display().to_string()})),
                    Err(e) => err(e),
                }
            }
            "check_models" => ok(models::report(self.session.document())),
            "footage" => ok(footage_json(self.session.document())),
            "footage_add" => self.footage_add(args),
            "open_file" => self.open_file(args),
            "probe" => seconds_arg(args, 1.0).map_or_else(err, |s| ok(probe(self.session.document(), s))),
            "profile" => seconds_arg(args, 1.0).map_or_else(err, |s| ok(profile(self.session.document(), s))),
            "undo" => self.session.undo().map_or_else(err, |l| ok(json!({"undone": l}))),
            "redo" => self.session.redo().map_or_else(err, |l| ok(json!({"redone": l}))),
            "history" => ok(json!(self.session.history())),
            "save" => {
                let target = match args.get("path").and_then(Value::as_str) {
                    Some(p) => self.roots.writable(Path::new(p)).map(Some),
                    None => match self.session.path() {
                        Some(p) => self.roots.writable(p).map(|_| None),
                        None => Err("the document has no file yet: give a `path` inside the automation write root".to_string()),
                    },
                };
                let path = match target {
                    Ok(p) => p,
                    Err(e) => return err(e),
                };
                match self.session.save(path.as_deref()) {
                    Ok(p) => ok(json!({"saved": p.display().to_string()})),
                    Err(e) => err(e),
                }
            }
            other => {
                // the splat tools read and write files, so their paths are checked against the roots first
                let args = match self.splat_paths(other, args) {
                    Ok(a) => a,
                    Err(e) => return err(e),
                };
                splat_tools::call(&mut self.splat, other, &args).unwrap_or_else(|| err(format!("no tool `{other}`")))
            }
        }
    }
}

impl WeaveTools {
    /// `args` with the file path a splat tool names resolved against the automation roots: read
    /// for `splat_open`, write for the exports and the picture.
    fn splat_paths(&self, tool: &str, args: &Value) -> Result<Value, String> {
        let (key, write) = match tool {
            "splat_open" => ("path", false),
            "splat_cameras_import" => ("folder", false),
            "splat_export" | "splat_collision" | "splat_web" => ("path", true),
            "splat_render" => ("png", true),
            _ => return Ok(args.clone()),
        };
        let mut out = args.clone();
        if let Some(p) = args.get(key).and_then(Value::as_str) {
            let r = if write { self.roots.writable(Path::new(p))? } else { self.roots.readable(Path::new(p))? };
            out[key] = Value::String(r.display().to_string());
        }
        Ok(out)
    }

    fn variations(&mut self, args: &Value) -> Value {
        let Some(dir) = args.get("dir").and_then(Value::as_str) else { return err("`dir` must be a folder") };
        let dir = match self.roots.writable(Path::new(dir)) {
            Ok(d) => d,
            Err(e) => return err(e),
        };
        let mut plan = variations::Plan::default();
        let num = |k: &str| args.get(k).and_then(Value::as_f64);
        if let Some(v) = num("count") {
            plan.count = if v >= 1.0 && v.is_finite() { v as usize } else { 0 };
        }
        if let Some(v) = num("seconds") {
            plan.seconds = v;
        }
        if let Some(v) = args.get("seed").and_then(Value::as_u64) {
            plan.seed = v;
        }
        if let Some(v) = num("spread") {
            plan.spread = v;
        }
        if let Some(v) = num("peak_limit") {
            plan.peak_limit = v as f32;
        }
        plan.name = args.get("name").and_then(Value::as_str).map_or_else(|| self.session.document().title.clone(), str::to_string);
        plan.ucs = args.get("ucs").and_then(Value::as_bool).unwrap_or(true);
        if let Some(v) = args.get("creator").and_then(Value::as_str) {
            plan.creator = v.to_string();
        }
        if let Some(v) = args.get("source").and_then(Value::as_str) {
            plan.source = v.to_string();
        }
        if let Some(c) = args.get("category").and_then(Value::as_str) {
            plan.category = Some(weavecraft_media::sfx::Category::new(c, args.get("subcategory").and_then(Value::as_str).unwrap_or_default()));
        }
        variations::render_batch(self.session.document(), &plan, &dir).map_or_else(err, |t| ok(variations::takes_json(&t)))
    }

    fn open_file(&mut self, args: &Value) -> Value {
        let Some(path) = args.get("path").and_then(Value::as_str) else { return err("`path` must be a file") };
        let p = match self.roots.readable(Path::new(path)) {
            Ok(p) => p,
            Err(e) => return err(e),
        };
        let p = p.as_path();
        let session = if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("weave")) {
            Session::open(p).map_err(|e| e.to_string())
        } else {
            std::fs::metadata(p)
                .map_err(|e| format!("{path}: {e}"))
                .and_then(|m| {
                    if m.len() > max_open_bytes() { Err("the file is too large".to_string()) } else { std::fs::read(p).map_err(|e| format!("{path}: {e}")) }
                })
                .and_then(|b| carry::extract_document(&b).map_err(|e| e.to_string()))
                .and_then(|d| Session::from_document(d).map_err(|e| e.to_string()))
        };
        match session {
            Ok(s) => {
                self.session = s;
                ok(json!({"nodes": self.session.document().graph.node_count(), "title": self.session.document().title}))
            }
            Err(e) => err(e),
        }
    }

    /// The optional output file `key` names, checked against the write root.
    fn out_path(&self, args: &Value, key: &str) -> Result<Option<PathBuf>, String> {
        args.get(key).and_then(Value::as_str).map(|p| self.roots.writable(Path::new(p))).transpose()
    }

    /// Every media file the document names must be readable from `base` (packaging copies them).
    fn media_readable(&self, base: &Path) -> Result<(), String> {
        for m in &self.session.document().extras.media {
            let p = Path::new(&m.path);
            let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
            self.roots.readable(&full)?;
        }
        Ok(())
    }

    fn footage_add(&mut self, args: &Value) -> Value {
        let Some(path) = args.get("path").and_then(Value::as_str) else { return err("`path` must be the footage") };
        if let Err(e) = self.roots.readable(Path::new(path)) {
            return err(e);
        }
        let mut clip = match weavecraft_nodes::footage::probe(path) {
            Ok(c) => c,
            Err(e) => return err(format!("footage not added: {e}")),
        };
        let footage = &self.session.document().extras.footage;
        clip.name = footage.unique_name(args.get("name").and_then(Value::as_str).unwrap_or(&clip.name));
        if let Some(c) = args.get("camera") {
            match c.as_u64().and_then(|c| u32::try_from(c).ok()).filter(|c| *c < weavecraft_graph::footage::MAX_CAMERAS) {
                Some(c) => clip.camera = c,
                None => return err("`camera` must be 0 to 15"),
            }
        }
        let summary = json!({"name": clip.name, "frames": clip.frames, "fps": clip.fps, "width": clip.width, "height": clip.height, "camera": clip.camera});
        let name = clip.name.clone();
        if let Err(e) = self.session.apply(Command::AddFootage { clip }) {
            return err(e);
        }
        if args.get("chain").and_then(Value::as_bool).unwrap_or(false) {
            let mut chain = self.session.document().extras.footage.chain.clone();
            chain.push(weavecraft_graph::ChainEntry { clip: name, start: 0, end: u32::MAX, continues: false });
            if let Err(e) = self.session.apply(Command::SetFootageChain { chain }) {
                return err(e);
            }
        }
        ok(summary)
    }

    fn apply(&mut self, cmd: Command) -> Value {
        match self.session.apply(cmd) {
            Ok(Applied::Node(id)) => ok(json!({"node": id.0})),
            Ok(Applied::Done) => ok(json!({"ok": true})),
            Ok(Applied::Nodes { first, count }) => ok(json!({"nodes": (0..count as u64).map(|k| first.0 + k).collect::<Vec<_>>()})),
            Ok(Applied::Group(id)) => ok(json!({"group": id.0})),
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

/// A server over `session` whose file tools stay inside `roots`.
pub fn server(session: Session, roots: Roots) -> Server<WeaveTools> {
    Server::new(
        Info { name: "weavecraft", title: "WeaveCraft", version: env!("CARGO_PKG_VERSION"), max_line: MAX_LINE },
        WeaveTools { session, roots, splat: splat_tools::SplatState::default() },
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
        let tmp = std::env::temp_dir();
        let mut s = server(Session::new("Set"), Roots::new(&tmp, &tmp).unwrap());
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
    fn an_agent_edits_a_splat_scene_end_to_end_over_the_protocol() {
        let dir = std::env::temp_dir().join(format!("weavecraft-mcp-splat-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = started();
        let mut id = 1;
        let mut ok = |s: &mut Server<WeaveTools>, name: &str, args: Value| {
            id += 1;
            let r = call(s, id, name, args);
            assert!(!is_error(&r), "{name}: {r}");
            text(&r)
        };
        let start = dir.join("start.spz");
        weavecraft_splat::export(&weavecraft_splat::demo::scene(), &start).unwrap();
        ok(&mut s, "splat_open", json!({"path": start.display().to_string()}));
        let total = ok(&mut s, "splat_info", json!({}))["splats"].as_u64().unwrap();
        ok(&mut s, "splat_select", json!({"object": 0, "shape": {"kind": "color", "rgb": [0.5, 0.5, 0.5], "tolerance": 1.0}}));
        ok(&mut s, "splat_apply", json!({"command": {"cmd": "adjust_color", "object": 0, "brightness": 1.2}}));
        ok(&mut s, "splat_select", json!({"object": 0, "shape": {"kind": "opacity", "below": 0.5}, "mode": "replace"}));
        ok(&mut s, "splat_select", json!({"object": 0, "shape": {"kind": "invert"}}));
        ok(&mut s, "splat_apply", json!({"command": {"cmd": "crop", "object": 0}}));
        ok(&mut s, "splat_apply", json!({"command": {"cmd": "remove_floaters", "object": 0, "spacing": 0.5}}));
        let left = ok(&mut s, "splat_info", json!({}))["splats"].as_u64().unwrap();
        assert!(left > 0 && left <= total);
        ok(&mut s, "splat_select", json!({"object": 0, "shape": {"kind": "all"}}));
        ok(&mut s, "splat_transform", json!({"object": 0, "translate": [0, 1, 0]}));
        for file in ["scene.glb", "scene.spz"] {
            let path = dir.join(file).display().to_string();
            ok(&mut s, "splat_export", json!({"path": path}));
            assert_eq!(ok(&mut s, "splat_open", json!({"path": path}))["splats"].as_u64(), Some(left), "{file}");
        }
        let zip = dir.join("viewer.zip").display().to_string();
        ok(&mut s, "splat_web", json!({"path": zip, "form": "zip"}));
        let page = dir.join("viewer.html").display().to_string();
        let w = ok(&mut s, "splat_web", json!({"path": page, "form": "streamed"}));
        assert!(w["written"].as_array().unwrap().len() >= 2);
        ok(&mut s, "splat_render", json!({"png": dir.join("still.png").display().to_string(), "width": 64, "height": 40}));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_agent_fills_the_footage_bin_and_chains_it() {
        let dir = std::env::temp_dir().join(format!("weavecraft-mcp-footage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut png = Vec::new();
        craft_png::write_8bit(&mut png, 8, 4, craft_png::Layout::Rgba, &[128u8; 8 * 4 * 4]).unwrap();
        for k in 0..3 {
            std::fs::write(dir.join(format!("shot_{k:04}.png")), &png).unwrap();
        }
        let mut s = started();
        let r = call(&mut s, 1, "footage_add", json!({"path": dir.join("shot_####.png").display().to_string(), "name": "plate", "chain": true}));
        assert!(!is_error(&r), "{r}");
        assert_eq!(text(&r)["frames"], 3);
        let r = call(&mut s, 2, "footage_add", json!({"path": dir.display().to_string(), "name": "plate", "camera": 1}));
        assert_eq!(text(&r)["name"], "plate 2", "names stay unique");
        let r = call(
            &mut s,
            3,
            "apply",
            json!({"command": {"cmd": "set_footage_chain", "chain": [{"clip": "plate", "start": 1, "end": 2}, {"clip": "plate 2"}, {"clip": "plate", "start": 0, "end": 0, "continues": true}]}}),
        );
        assert!(!is_error(&r), "{r}");
        let f = text(&call(&mut s, 4, "footage", json!({})));
        assert_eq!(f["frames"], 2 + 3 + 1);
        assert_eq!(f["segments"].as_array().map(Vec::len), Some(3));
        assert!(is_error(&call(&mut s, 5, "apply", json!({"command": {"cmd": "set_footage_chain", "chain": [{"clip": "nope"}]}}))));
        assert!(is_error(&call(&mut s, 6, "footage_add", json!({"path": "/etc/hostname"}))), "outside the roots");
        assert!(is_error(&call(&mut s, 7, "footage_add", json!({"path": dir.display().to_string(), "camera": 99}))));
        call(&mut s, 8, "undo", json!({}));
        assert_eq!(text(&call(&mut s, 9, "footage", json!({})))["frames"], 3, "the chain edit was one step");
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn an_agent_edits_with_typed_tools_probes_and_profiles() {
        let mut s = started();
        let v = text(&call(&mut s, 1, "add_node", json!({"kind": "control.value", "params": {"value": 0.25}})))["node"].as_u64().unwrap();
        let m = text(&call(&mut s, 2, "add_node", json!({"kind": "control.math"})))["node"].as_u64().unwrap();
        assert!(!is_error(&call(&mut s, 3, "connect", json!({"from": v, "from_port": 0, "to": m, "to_port": 0}))));
        assert!(is_error(&call(&mut s, 4, "connect", json!({"from": v, "from_port": 0, "to": m, "to_port": 0}))), "the input is taken");
        let r = call(&mut s, 5, "connect", json!({"from": v}));
        assert!(is_error(&r) || r.get("error").is_some(), "missing arguments are refused: {r}");
        assert!(!is_error(&call(&mut s, 6, "set_param", json!({"id": v, "key": "value", "value": 0.75}))));
        assert!(!is_error(&call(&mut s, 7, "move_node", json!({"id": m, "x": 10.0, "y": 20.0}))));
        let d = text(&call(&mut s, 8, "describe", json!({})));
        assert_eq!(d["nodes"].as_array().map(Vec::len), Some(2));
        assert_eq!(d["wires"], 1);
        let p = text(&call(&mut s, 9, "probe", json!({"seconds": 0.1})));
        let out = p["outputs"].as_array().unwrap().iter().find(|o| o["node"] == v).unwrap();
        assert_eq!(out["scalar"].as_f64(), Some(0.75));
        assert!(p["problems"].as_array().unwrap().is_empty());
        let f = text(&call(&mut s, 10, "profile", json!({"seconds": 0.1})));
        assert!(f["nodes"].as_array().is_some_and(|a| a.len() == 2));
        assert!(f["block_budget_us"].as_f64().unwrap() > 0.0);
        assert!(is_error(&call(&mut s, 11, "probe", json!({"seconds": 1.0e9}))));
        assert!(!is_error(&call(&mut s, 12, "remove_node", json!({"id": m}))));
        assert!(is_error(&call(&mut s, 13, "remove_node", json!({"id": m}))));
        assert_eq!(text(&call(&mut s, 14, "history", json!({}))).as_array().map(Vec::len), Some(6));
    }

    #[test]
    fn every_catalogue_example_is_a_command() {
        for c in command_catalogue().as_array().unwrap() {
            let parsed: Result<Command, _> = serde_json::from_value(c["example"].clone());
            assert!(parsed.is_ok(), "{}: {:?}", c["cmd"], parsed.err());
        }
    }

    #[test]
    fn an_agent_builds_a_dashboard_and_a_morph_pad() {
        let mut s = started();
        let v = text(&call(&mut s, 1, "add_node", json!({"kind": "audio.osc"})))["node"].as_u64().unwrap();
        let c = |s: &mut Server<WeaveTools>, id: u64, cmd: Value| call(s, id, "apply", json!({"command": cmd}));
        assert!(!is_error(&c(&mut s, 2, json!({"cmd": "set_macro", "name": "Energy", "targets": [{"node": v, "key": "freq", "from": 100.0, "to": 900.0}]}))));
        assert!(!is_error(&c(&mut s, 3, json!({"cmd": "set_macro_value", "name": "Energy", "value": 0.5}))));
        let d = text(&call(&mut s, 4, "describe", json!({})));
        assert_eq!(d["nodes"][0]["params"]["freq"].as_f64(), Some(500.0));
        assert_eq!(d["macros"][0], "Energy");
        assert!(!is_error(&c(&mut s, 5, json!({"cmd": "save_snapshot", "name": "A"}))));
        assert!(!is_error(&c(&mut s, 6, json!({"cmd": "set_morph_corner", "corner": 0, "snapshot": "A"}))));
        assert!(is_error(&c(&mut s, 7, json!({"cmd": "set_morph_corner", "corner": 0, "snapshot": "missing"}))));
    }

    #[test]
    fn an_agent_renders_variations_packages_and_reopens_a_render() {
        let d = std::env::temp_dir().join(format!("weavecraft-mcp-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = started();
        call(&mut s, 1, "new_from_template", json!({"id": "foley"}));
        let r = call(&mut s, 2, "variations", json!({"dir": d.join("v").to_str().unwrap(), "count": 2, "seconds": 0.3, "name": "steel hit"}));
        assert!(!is_error(&r), "{r}");
        let takes = text(&r);
        assert_eq!(takes.as_array().map(Vec::len), Some(2));
        assert!(takes[0]["file"].as_str().unwrap().contains("SteelHit01"));
        assert!(is_error(&call(&mut s, 3, "variations", json!({"dir": d.to_str().unwrap(), "count": 0}))));
        let r = call(&mut s, 4, "variations", json!({}));
        assert!(is_error(&r) || r.get("error").is_some(), "dir is required: {r}");
        let zip = d.join("p.zip");
        assert!(!is_error(&call(&mut s, 5, "package", json!({"out": zip.to_str().unwrap(), "base": d.to_str().unwrap()}))));
        assert!(zip.is_file());
        let wav = d.join("r.wav");
        assert!(!is_error(&call(&mut s, 6, "render", json!({"seconds": 0.2, "wav": wav.to_str().unwrap()}))));
        let before = s.tools().session.document().graph.node_count();
        call(&mut s, 7, "new_from_template", json!({"id": "synth"}));
        assert_ne!(s.tools().session.document().graph.node_count(), before);
        let r = call(&mut s, 8, "open_file", json!({"path": wav.to_str().unwrap()}));
        assert!(!is_error(&r), "{r}");
        assert_eq!(s.tools().session.document().graph.node_count(), before, "the render's graph came back");
        assert!(is_error(&call(&mut s, 9, "open_file", json!({"path": d.join("none.png").to_str().unwrap()}))));
        let m = text(&call(&mut s, 10, "check_models", json!({})));
        assert!(m["missing"].as_array().is_some_and(Vec::is_empty));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn file_tools_refuse_paths_outside_the_roots() {
        let base = std::env::temp_dir().join(format!("weavecraft-mcp-roots-{}", std::process::id()));
        let (read, write, other) = (base.join("in"), base.join("out"), base.join("elsewhere"));
        for d in [&read, &write, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut s = server(Session::new("Set"), Roots::new(&read, &write).unwrap());
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": craft_mcp_server::PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
        s.handle_line(&init.to_string());
        let p = |d: &Path, f: &str| d.join(f).to_str().unwrap().to_string();
        assert!(is_error(&call(&mut s, 1, "save", json!({}))), "no file yet and no path: refused, not saved somewhere");
        assert!(is_error(&call(&mut s, 2, "save", json!({"path": p(&other, "x.weave")}))));
        assert!(!other.join("x.weave").exists());
        assert!(!is_error(&call(&mut s, 3, "save", json!({"path": p(&write, "x.weave")}))));
        assert!(is_error(&call(&mut s, 4, "render", json!({"seconds": 0.1, "wav": p(&other, "r.wav")}))));
        assert!(is_error(&call(&mut s, 40, "render", json!({"seconds": 0.1, "frames": p(&other, "shot"), "format": "png"}))), "frames obey the write root");
        let r = call(&mut s, 41, "render", json!({"seconds": 0.1, "frames": p(&write, "shot"), "format": "gif"}));
        assert!(is_error(&r) || r.get("error").is_some(), "an unknown picture format is refused: {r}");
        assert!(is_error(&call(&mut s, 5, "render", json!({"seconds": 0.1, "png": p(&write, "../elsewhere/r.png")}))));
        assert!(!other.join("r.wav").exists() && !other.join("r.png").exists());
        assert!(is_error(&call(&mut s, 6, "variations", json!({"dir": p(&other, "v"), "count": 1, "seconds": 0.1}))));
        assert!(is_error(&call(&mut s, 7, "package", json!({"out": p(&other, "p.zip")}))));
        std::fs::copy(write.join("x.weave"), other.join("y.weave")).unwrap();
        assert!(is_error(&call(&mut s, 8, "open_file", json!({"path": p(&other, "y.weave")}))));
        assert!(!is_error(&call(&mut s, 9, "open_file", json!({"path": p(&write, "x.weave")}))), "what was saved can be opened again");
        let _ = std::fs::remove_dir_all(&base);
    }
}
