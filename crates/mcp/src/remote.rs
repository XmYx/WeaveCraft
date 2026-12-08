//! Remote control over HTTP and OSC, beside the MCP stdio server and over the same tools and
//! undo history (`weavecraft-cli serve`):
//!
//! - `GET /` describes every node parameter and dashboard macro as an OSCQuery-style tree
//!   (`FULL_PATH`, `CONTENTS`, `TYPE`, `VALUE`, `RANGE`, `ACCESS`, `DESCRIPTION`); `GET /node/3`
//!   or `GET /node/3/freq` gives one branch, and `GET /?HOST_INFO` names the OSC port.
//! - OSC `/node/<id>/<key> <number>` sets a parameter, `/macro/<name> <number>` moves a macro and
//!   `/channel/<name> <number> [<seconds>]` sets a named channel (gliding over the seconds), each
//!   one command, so a control surface can play the graph.
//! - `POST /command` applies one engine command (the JSON `weavecraft-cli run` reads), `POST
//!   /tool/<name>` runs one MCP tool with a JSON body of arguments (for example `render`, to a
//!   clip length inside the write folder), and `POST /mcp` takes one JSON-RPC message.
//! - `GET /healthz` answers `ok`.
//!
//! The server listens on the loopback interface unless told otherwise, reads one request at a time
//! with bounded headers and body, and closes each connection after its answer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use craft_mcp_server::{Server, Tools as _};
use serde_json::{Map, Value, json};
use weavecraft_engine::Command;
use weavecraft_graph::{Document, NodeId};
use weavecraft_nodes::proto::osc;

use crate::WeaveTools;

/// The longest request head read.
pub const MAX_HEAD: usize = 16 << 10;
/// The longest request body read.
pub const MAX_BODY: usize = crate::MAX_LINE;

/// One HTTP request.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: Vec<u8>,
    /// The `Sec-WebSocket-Key` of a request to open a WebSocket (`Upgrade: websocket`).
    pub ws_key: Option<String>,
}

/// One HTTP answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub json: bool,
    /// An HTML page rather than text or JSON.
    pub html: bool,
    /// Where a 303 sends the browser.
    pub location: Option<String>,
}

impl Response {
    fn json(status: u16, v: &Value) -> Response {
        Response { status, body: v.to_string(), json: true, html: false, location: None }
    }

    fn text(status: u16, t: impl Into<String>) -> Response {
        Response { status, body: t.into(), json: false, html: false, location: None }
    }

    fn html(status: u16, page: String) -> Response {
        Response { status, body: page, json: false, html: true, location: None }
    }

    /// Sends the browser back to `to` (after a form post).
    fn see_other(to: &str) -> Response {
        Response { status: 303, body: String::new(), json: false, html: false, location: Some(to.to_string()) }
    }

    fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            202 => "Accepted",
            303 => "See Other",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            411 => "Length Required",
            413 => "Content Too Large",
            503 => "Service Unavailable",
            _ => "Error",
        }
    }

    /// The answer as bytes on the wire.
    pub fn to_bytes(&self) -> Vec<u8> {
        let kind = if self.json {
            "application/json"
        } else if self.html {
            "text/html; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        };
        // a location never carries a line break into the head
        let location = self.location.as_deref().map(|l| format!("Location: {}\r\n", l.replace(['\r', '\n'], ""))).unwrap_or_default();
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{location}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
            self.status,
            self.reason(),
            self.body.len()
        )
        .into_bytes();
        out.extend(self.body.as_bytes());
        out
    }
}

/// Reads one request, refusing heads and bodies past their limits.
pub fn read_request(r: &mut impl Read) -> Result<Request, Response> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match r.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return Err(Response::text(400, "the request ended early")),
        }
        if head.len() > MAX_HEAD {
            return Err(Response::text(413, "the request head is too long"));
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target) = (first.next().unwrap_or_default().to_string(), first.next().unwrap_or_default());
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut length = None;
    let (mut upgrade, mut key) = (false, None);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        match k.trim().to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = v.trim().eq_ignore_ascii_case("websocket"),
            "sec-websocket-key" => key = Some(v.trim().chars().take(64).collect::<String>()),
            "content-length" => length = Some(v.trim().parse::<usize>().map_err(|_| Response::text(400, "bad Content-Length"))?),
            "transfer-encoding" => return Err(Response::text(411, "send a Content-Length; chunked bodies are not read")),
            _ => {}
        }
    }
    let n = length.unwrap_or(0);
    if n > MAX_BODY {
        return Err(Response::text(413, format!("the body is longer than {MAX_BODY} bytes")));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).map_err(|_| Response::text(400, "the body ended early"))?;
    Ok(Request { method, path: path.to_string(), query: query.to_string(), body, ws_key: if upgrade { key } else { None } })
}

/// The OSCQuery-style tree of every parameter and macro.
pub fn tree(doc: &Document) -> Value {
    let mut nodes = Map::new();
    for n in doc.graph.all_nodes() {
        let def = weavecraft_nodes::def(&n.kind);
        let mut params = Map::new();
        for (key, value) in &n.params {
            let d = def.and_then(|d| d.params.iter().find(|p| &p.key == key));
            let path = format!("/node/{}/{key}", n.id.0);
            let mut leaf = json!({"FULL_PATH": path, "TYPE": "f", "VALUE": [value], "ACCESS": 3, "DESCRIPTION": d.map_or(key.as_str(), |d| d.label.as_str())});
            if let Some(d) = d {
                leaf["RANGE"] = json!([{"MIN": d.min, "MAX": d.max}]);
            }
            params.insert(key.clone(), leaf);
        }
        let id = n.id.0.to_string();
        nodes.insert(
            id.clone(),
            json!({"FULL_PATH": format!("/node/{id}"), "DESCRIPTION": format!("{} ({})", n.name, n.kind), "ACCESS": 0, "CONTENTS": params}),
        );
    }
    let mut macros = Map::new();
    for m in &doc.extras.macros {
        macros.insert(m.name.clone(), json!({"FULL_PATH": format!("/macro/{}", m.name), "TYPE": "f", "VALUE": [m.value], "RANGE": [{"MIN": 0.0, "MAX": 1.0}], "ACCESS": 3, "DESCRIPTION": m.name}));
    }
    let mut channels = Map::new();
    for c in &doc.extras.channels {
        channels
            .insert(c.name.clone(), json!({"FULL_PATH": format!("/channel/{}", c.name), "TYPE": "f", "VALUE": [c.value], "ACCESS": 3, "DESCRIPTION": c.name}));
    }
    json!({"FULL_PATH": "/", "ACCESS": 0, "DESCRIPTION": doc.title, "CONTENTS": {
        "node": {"FULL_PATH": "/node", "ACCESS": 0, "CONTENTS": nodes},
        "macro": {"FULL_PATH": "/macro", "ACCESS": 0, "CONTENTS": macros},
        "channel": {"FULL_PATH": "/channel", "ACCESS": 0, "CONTENTS": channels},
    }})
}

/// The branch of `tree` at `path`, or `None`.
fn branch<'a>(tree: &'a Value, path: &str) -> Option<&'a Value> {
    let mut at = tree;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        at = at.get("CONTENTS")?.get(part)?;
    }
    Some(at)
}

/// A path segment with its `%XX` escapes read (a `+` stays a plus).
fn segment(s: &str) -> String {
    crate::remote_page::decode(&s.replace('+', "%2B"))
}

/// The command that sets the parameter, macro or channel at `addr` (`/node/<id>/<key>`,
/// `/macro/<name>`, `/channel/<name>`) to `v`; a channel glides over `seconds`.
pub fn path_command(addr: &str, v: f64, seconds: f64) -> Result<Command, String> {
    let parts: Vec<&str> = addr.split('/').skip(1).collect();
    match parts.as_slice() {
        ["node", id, key] => {
            let id = id.parse::<u64>().map_err(|_| format!("{addr}: not a node id"))?;
            Ok(Command::SetParam { id: NodeId(id), key: segment(key), value: Some(v) })
        }
        ["macro", name] => Ok(Command::SetMacroValue { name: segment(name), value: v }),
        ["channel", name] => Ok(Command::SetChannel { name: segment(name), value: v, seconds }),
        _ => Err(format!("{addr}: not a parameter, macro or channel address")),
    }
}

/// The command an OSC message stands for.
pub fn osc_command(m: &osc::Message) -> Result<Command, String> {
    let v = m.first_number().ok_or_else(|| format!("{}: no number", m.addr))?;
    // `/channel/<name> <value> [<seconds to glide>]`
    let seconds = match m.args.get(1) {
        Some(osc::Arg::Float(f)) => f64::from(*f),
        Some(osc::Arg::Int(i)) => f64::from(*i),
        _ => 0.0,
    };
    path_command(&m.addr, v, seconds)
}

/// What the remote answers from the document alone (no tools): health, the OSCQuery tree and
/// host info, the web remote page and its forms, and engine commands. The command that comes
/// with an answer is the change asked for, still to be applied. `None` for a request it leaves
/// to the tools.
pub fn handle_doc(doc: &Document, req: &Request, osc_port: Option<u16>) -> Option<(Response, Option<Command>)> {
    Some(match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/healthz") => (Response::text(200, "ok"), None),
        ("GET", "/") if req.query == "HOST_INFO" => (
            Response::json(
                200,
                &json!({"NAME": "WeaveCraft", "OSC_PORT": osc_port, "OSC_TRANSPORT": "UDP", "EXTENSIONS": {"ACCESS": true, "VALUE": true, "RANGE": true, "DESCRIPTION": true}}),
            ),
            None,
        ),
        ("GET", "/remote") => (Response::html(200, crate::remote_page::page(doc)), None),
        ("POST", "/remote/set") => match crate::remote_page::set_command(&crate::remote_page::form(&req.body)) {
            Ok(cmd) => (Response::see_other("/remote"), Some(cmd)),
            Err(e) => (Response::text(400, e), None),
        },
        ("POST", "/remote/cue") => match crate::remote_page::cue_command(doc, &crate::remote_page::form(&req.body)) {
            Ok(cmd) => (Response::see_other("/remote"), Some(cmd)),
            Err(e) => (Response::text(400, e), None),
        },
        ("POST", "/command") => match serde_json::from_slice::<Command>(&req.body) {
            Ok(cmd) => (Response::json(202, &json!({"queued": cmd.label()})), Some(cmd)),
            Err(e) => (Response::text(400, format!("not a command: {e}")), None),
        },
        ("GET", p) => {
            let t = tree(doc);
            match branch(&t, p) {
                Some(b) => (Response::json(200, b), None),
                None => (Response::text(404, format!("nothing at {p}")), None),
            }
        }
        _ => return None,
    })
}

fn tool_answer(v: &Value) -> Response {
    let text = v["content"][0]["text"].as_str().unwrap_or_default().to_string();
    let failed = v["isError"].as_bool().unwrap_or(false);
    match serde_json::from_str::<Value>(&text) {
        Ok(j) => Response::json(if failed { 400 } else { 200 }, &j),
        Err(_) => Response::text(if failed { 400 } else { 200 }, text),
    }
}

/// Answers one request against the tools.
pub fn handle(server: &mut Server<WeaveTools>, req: &Request, osc_port: Option<u16>) -> Response {
    // the web remote's page and forms work on the document directly
    if matches!((req.method.as_str(), req.path.as_str()), ("GET", "/remote") | ("POST", "/remote/set") | ("POST", "/remote/cue"))
        && let Some((answer, cmd)) = handle_doc(server.tools().session.document(), req, osc_port)
    {
        if let Some(cmd) = cmd
            && let Err(e) = server.tools().session.apply(cmd)
        {
            return Response::text(400, e.to_string());
        }
        return answer;
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/healthz") => Response::text(200, "ok"),
        ("GET", p) if p == "/" && req.query == "HOST_INFO" => Response::json(
            200,
            &json!({"NAME": "WeaveCraft", "OSC_PORT": osc_port, "OSC_TRANSPORT": "UDP", "EXTENSIONS": {"ACCESS": true, "VALUE": true, "RANGE": true, "DESCRIPTION": true}}),
        ),
        ("GET", p) => {
            let t = tree(server.tools().session.document());
            match branch(&t, p) {
                Some(b) => Response::json(200, b),
                None => Response::text(404, format!("nothing at {p}")),
            }
        }
        ("POST", "/command") => {
            if let Err(e) = serde_json::from_slice::<Command>(&req.body) {
                return Response::text(400, format!("not a command: {e}"));
            }
            let cmd: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            tool_answer(&server.tools().call("apply", &json!({ "command": cmd })))
        }
        ("POST", p) if p.starts_with("/tool/") => {
            let name = &p["/tool/".len()..];
            let args: Value = if req.body.is_empty() {
                json!({})
            } else {
                match serde_json::from_slice(&req.body) {
                    Ok(v) => v,
                    Err(e) => return Response::text(400, format!("the body is not JSON: {e}")),
                }
            };
            if !server.tools().list().iter().any(|t| t["name"] == name) {
                return Response::text(404, format!("no tool `{name}`"));
            }
            tool_answer(&server.tools().call(name, &args))
        }
        ("POST", "/mcp") => match std::str::from_utf8(&req.body) {
            Ok(line) => match server.handle_line(line) {
                Some(reply) => Response { status: 200, body: reply, json: true, html: false, location: None },
                None => Response::text(202, ""),
            },
            Err(_) => Response::text(400, "the body is not UTF-8"),
        },
        (_, _) => Response::text(405, "use GET to read and POST to change"),
    }
}

/// A request the window answers itself (a tool call or an MCP message on its own session), and
/// where the answer goes.
pub type AgentCall = (Request, std::sync::mpsc::Sender<Response>);

/// What a window shares with the remote it serves.
pub struct Window<'a> {
    /// The latest copy of the window's document.
    pub doc: &'a std::sync::Mutex<Document>,
    /// Changes asked for, for the window to apply.
    pub changes: &'a std::sync::mpsc::Sender<Command>,
    /// Tool calls and MCP messages, for the window to answer on its session; `None` serves no
    /// agent tools.
    pub agent: Option<&'a std::sync::mpsc::Sender<AgentCall>>,
    /// What WebSocket clients hear without asking (the window keeps it current).
    pub status: &'a std::sync::Mutex<Value>,
    /// Wakes the window, so a call is answered even while it is idle.
    pub wake: &'a (dyn Fn() + Send + Sync),
}

/// How long a tool call waits for the window.
const AGENT_WAIT: Duration = Duration::from_secs(20);

/// Answers one request for a window: from the document, or through the window for agent tools.
fn window_answer(w: &Window<'_>, req: &Request, osc_port: Option<u16>) -> Response {
    let now = match w.doc.lock() {
        Ok(d) => d.clone(),
        Err(p) => p.into_inner().clone(),
    };
    if let Some((answer, cmd)) = handle_doc(&now, req, osc_port) {
        if let Some(cmd) = cmd {
            let _ = w.changes.send(cmd);
            (w.wake)();
        }
        return answer;
    }
    let Some(agent) = w.agent else {
        return Response::text(404, "agent tools are off: turn on Agent tools in the Remote panel (or use `weavecraft-cli serve`)");
    };
    let (tx, rx) = std::sync::mpsc::channel();
    if agent.send((req.clone(), tx)).is_err() {
        return Response::text(503, "the window has closed");
    }
    (w.wake)();
    rx.recv_timeout(AGENT_WAIT).unwrap_or_else(|_| Response::text(503, "the window did not answer in time"))
}

/// Serves the remote for a window that owns its own document: requests are answered from the
/// latest copy of the document in `doc`, and the changes they ask for are sent on `changes` for
/// the window to apply. Tools and JSON-RPC are left to `weavecraft-cli serve`.
pub fn serve_shared(
    doc: &std::sync::Mutex<Document>,
    changes: &std::sync::mpsc::Sender<Command>,
    http: &TcpListener,
    osc: Option<&UdpSocket>,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let status = std::sync::Mutex::new(Value::Null);
    serve_window(&Window { doc, changes, agent: None, status: &status, wake: &|| {} }, http, osc, stop)
}

/// Serves the remote for a window ([`Window`]): HTTP, OSC and WebSockets, with agent tools and
/// MCP answered by the window on its own session (one undo history with its panels).
pub fn serve_window(w: &Window<'_>, http: &TcpListener, osc: Option<&UdpSocket>, stop: &AtomicBool) -> std::io::Result<()> {
    http.set_nonblocking(true)?;
    if let Some(o) = osc {
        o.set_nonblocking(true)?;
    }
    let osc_port = osc.and_then(|o| o.local_addr().ok()).map(|a| a.port());
    let mut buf = vec![0u8; osc::MAX_PACKET];
    let mut sockets: Vec<crate::ws::Socket> = Vec::new();
    let mut last = (Value::Null, std::time::Instant::now());
    while !stop.load(Ordering::Relaxed) {
        let mut idle = true;
        if !sockets.is_empty() {
            let status = match w.status.lock() {
                Ok(s) => s.clone(),
                Err(p) => p.into_inner().clone(),
            };
            serve_sockets(&mut sockets, |req| window_answer(w, req, osc_port), &status, &mut last);
        }
        match http.accept() {
            Ok((mut s, _)) => {
                idle = false;
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
                let answer = match read_request(&mut s) {
                    Ok(req) if req.path == "/ws" && req.method == "GET" => match &req.ws_key {
                        Some(key) if sockets.len() < crate::ws::MAX_SOCKETS => {
                            if let Ok(ws) = crate::ws::upgrade(s, key) {
                                sockets.push(ws);
                            }
                            continue;
                        }
                        Some(_) => Response::text(503, "too many WebSocket connections"),
                        None => Response::text(400, "open /ws as a WebSocket"),
                    },
                    Ok(req) => window_answer(w, &req, osc_port),
                    Err(r) => r,
                };
                let _ = s.write_all(&answer.to_bytes());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => {}
        }
        if let Some(o) = osc {
            for _ in 0..64 {
                let Ok(n) = o.recv(&mut buf) else { break };
                idle = false;
                for m in osc::decode(buf.get(..n).unwrap_or_default()).unwrap_or_default() {
                    if let Ok(cmd) = osc_command(&m) {
                        let _ = w.changes.send(cmd);
                        (w.wake)();
                    }
                }
            }
        }
        if idle {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

/// Passes an MCP client's messages (one JSON-RPC message a line on `input`) to the remote of an
/// open window at `url` (`http://host:port`) and writes its answers to `output`: an agent drives
/// the open window, on its undo history.
pub fn bridge(url: &str, input: impl std::io::BufRead, mut output: impl Write) -> Result<(), String> {
    let addr = url.trim().trim_start_matches("http://").trim_end_matches('/').to_string();
    if addr.contains('/') || addr.is_empty() {
        return Err(format!("{url}: give the remote's address as http://host:port"));
    }
    for line in input.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let (status, body) = post(&addr, "/mcp", line.as_bytes())?;
        if status == 200 && !body.is_empty() {
            writeln!(output, "{body}").map_err(|e| e.to_string())?;
            output.flush().map_err(|e| e.to_string())?;
        } else if status >= 400 {
            return Err(format!("the window answered {status}: {body}"));
        }
    }
    Ok(())
}

/// One HTTP POST to `addr` (`host:port`): the status and the body.
pub fn post(addr: &str, path: &str, body: &[u8]) -> Result<(u16, String), String> {
    let mut s = TcpStream::connect(addr).map_err(|e| format!("Cannot reach {addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(AGENT_WAIT + Duration::from_secs(5)));
    let head = format!("POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).and_then(|()| s.write_all(body)).map_err(|e| e.to_string())?;
    let mut reply = Vec::new();
    s.take(MAX_BODY as u64 + MAX_HEAD as u64).read_to_end(&mut reply).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&reply);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("the answer has no head")?;
    let status = head.split(' ').nth(1).and_then(|c| c.parse::<u16>().ok()).ok_or("the answer has no status")?;
    Ok((status, body.to_string()))
}

/// Makes the server ready for tool calls, as an MCP client would.
pub fn start(server: &mut Server<WeaveTools>) {
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": craft_mcp_server::PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "weavecraft-remote", "version": env!("CARGO_PKG_VERSION")}}});
    let _ = server.handle_line(&init.to_string());
    let _ = server.handle_line(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
}

/// Answers one connection; a request to open a WebSocket gives the open socket back.
fn connection(server: &mut Server<WeaveTools>, mut s: TcpStream, osc_port: Option<u16>, sockets: usize) -> Option<crate::ws::Socket> {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let answer = match read_request(&mut s) {
        Ok(req) if req.path == "/ws" && req.method == "GET" => match &req.ws_key {
            Some(key) if sockets < crate::ws::MAX_SOCKETS => return crate::ws::upgrade(s, key).ok(),
            Some(_) => Response::text(503, "too many WebSocket connections"),
            None => Response::text(400, "open /ws as a WebSocket"),
        },
        Ok(req) => handle(server, &req, osc_port),
        Err(r) => r,
    };
    let _ = s.write_all(&answer.to_bytes());
    None
}

/// What the WebSocket clients hear about a document without asking.
pub fn status_event(doc: &Document) -> Value {
    json!({"event": "status", "title": doc.title, "nodes": doc.graph.node_count(), "wires": doc.graph.edges().len(), "bpm": doc.transport.bpm})
}

/// Serves the open WebSockets: answers their messages through `answer`, tells every socket about
/// an edit, and sends `status` when it changed or a second has passed. Drops closed sockets.
pub fn serve_sockets(
    sockets: &mut Vec<crate::ws::Socket>,
    mut answer: impl FnMut(&Request) -> Response,
    status: &Value,
    last: &mut (Value, std::time::Instant),
) {
    let mut edited = false;
    for s in sockets.iter_mut() {
        for msg in s.poll() {
            let reply = match crate::ws::request_of(&msg) {
                Ok((id, req)) => {
                    let r = answer(&req);
                    edited |= r.status < 300 && req.path != "/mcp";
                    crate::ws::answer_of(&id, &r)
                }
                Err(e) => json!({"status": 400, "result": e}).to_string(),
            };
            s.send(&reply);
        }
    }
    if edited || *status != last.0 || last.1.elapsed() >= Duration::from_secs(1) {
        let mut event = status.clone();
        if edited {
            event["edited"] = Value::Bool(true);
        }
        let text = event.to_string();
        for s in sockets.iter_mut() {
            s.send(&text);
        }
        *last = (status.clone(), std::time::Instant::now());
    }
    sockets.retain(|s| !s.is_closed());
}

/// Serves HTTP on `http` and OSC on `osc` until `stop` is set; one request or packet at a time.
pub fn serve(server: &mut Server<WeaveTools>, http: &TcpListener, osc: Option<&UdpSocket>, stop: &AtomicBool) -> std::io::Result<()> {
    http.set_nonblocking(true)?;
    if let Some(o) = osc {
        o.set_nonblocking(true)?;
    }
    let osc_port = osc.and_then(|o| o.local_addr().ok()).map(|a| a.port());
    let mut buf = vec![0u8; osc::MAX_PACKET];
    start(server);
    let mut sockets: Vec<crate::ws::Socket> = Vec::new();
    let mut last = (Value::Null, std::time::Instant::now());
    while !stop.load(Ordering::Relaxed) {
        let mut idle = true;
        if !sockets.is_empty() {
            let status = status_event(server.tools().session.document());
            serve_sockets(&mut sockets, |req| handle(server, req, osc_port), &status, &mut last);
        }
        match http.accept() {
            Ok((s, _)) => {
                idle = false;
                if let Some(ws) = connection(server, s, osc_port, sockets.len()) {
                    sockets.push(ws);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => eprintln!("remote control: {e}"),
        }
        if let Some(o) = osc {
            for _ in 0..64 {
                let Ok(n) = o.recv(&mut buf) else { break };
                idle = false;
                for m in osc::decode(buf.get(..n).unwrap_or_default()).unwrap_or_default() {
                    match osc_command(&m) {
                        Ok(cmd) => {
                            if let Err(e) = server.tools().session.apply(cmd) {
                                eprintln!("remote control: {}: {e}", m.addr);
                            }
                        }
                        Err(e) => eprintln!("remote control: {e}"),
                    }
                }
            }
        }
        if idle {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Roots, server};
    use std::sync::Arc;
    use weavecraft_engine::Session;

    fn started() -> Server<WeaveTools> {
        let tmp = std::env::temp_dir();
        let mut s = server(Session::new("Remote"), Roots::new(&tmp, &tmp).unwrap());
        start(&mut s);
        s
    }

    fn post(path: &str, body: &str) -> Request {
        Request { method: "POST".into(), path: path.into(), query: String::new(), body: body.as_bytes().to_vec(), ws_key: None }
    }

    fn get(path: &str) -> Request {
        Request { method: "GET".into(), path: path.into(), query: String::new(), body: Vec::new(), ws_key: None }
    }

    #[test]
    fn a_remote_builds_a_graph_and_discovers_its_parameters() {
        let mut s = started();
        let r = handle(&mut s, &post("/tool/add_node", r#"{"kind": "audio.osc"}"#), None);
        assert_eq!(r.status, 200, "{}", r.body);
        let id = serde_json::from_str::<Value>(&r.body).unwrap()["node"].as_u64().unwrap();
        let r = handle(&mut s, &post("/command", &format!(r#"{{"cmd": "set_param", "id": {id}, "key": "freq", "value": 440.0}}"#)), None);
        assert_eq!(r.status, 200, "{}", r.body);
        let leaf: Value = serde_json::from_str(&handle(&mut s, &get(&format!("/node/{id}/freq")), None).body).unwrap();
        assert_eq!(leaf["VALUE"][0], 440.0);
        assert!(leaf["RANGE"][0]["MAX"].as_f64().unwrap() > 440.0);
        // OSC moves the same parameter as one more command
        let cmd = osc_command(&osc::Message::new(&format!("/node/{id}/freq"), vec![osc::Arg::Float(220.0)])).unwrap();
        s.tools().session.apply(cmd).unwrap();
        assert_eq!(tree(s.tools().session.document())["CONTENTS"]["node"]["CONTENTS"][id.to_string()]["CONTENTS"]["freq"]["VALUE"][0], 220.0);
        assert_eq!(handle(&mut s, &post("/command", "{}"), None).status, 400);
        assert_eq!(handle(&mut s, &get("/node/999"), None).status, 404);
        assert_eq!(handle(&mut s, &post("/tool/no_such_tool", ""), None).status, 404);
        assert!(osc_command(&osc::Message::new("/elsewhere", vec![osc::Arg::Int(1)])).is_err());
        // a named channel set over OSC, gliding over two seconds, shows in the tree
        let cmd = osc_command(&osc::Message::new("/channel/Energy", vec![osc::Arg::Float(0.75), osc::Arg::Int(2)])).unwrap();
        assert!(matches!(&cmd, Command::SetChannel { name, seconds, .. } if name == "Energy" && *seconds == 2.0));
        s.tools().session.apply(cmd).unwrap();
        assert_eq!(tree(s.tools().session.document())["CONTENTS"]["channel"]["CONTENTS"]["Energy"]["VALUE"][0], 0.75);
    }

    #[test]
    fn the_web_remote_page_and_its_forms_play_the_document() {
        let mut s = started();
        s.tools().session.apply(Command::SetChannel { name: "Haze".into(), value: 0.2, seconds: 0.0 }).unwrap();
        let page = handle(&mut s, &get("/remote"), None);
        assert!(page.html && page.body.contains("Haze"), "{}", page.body);
        let set = handle(&mut s, &post("/remote/set", "path=%2Fchannel%2FHaze&value=0.9"), None);
        assert_eq!((set.status, set.location.as_deref()), (303, Some("/remote")));
        assert!(String::from_utf8_lossy(&set.to_bytes()).contains("Location: /remote\r\n"));
        assert_eq!(s.tools().session.document().extras.channel("Haze").map(|c| c.value), Some(0.9));
        assert_eq!(handle(&mut s, &post("/remote/set", "path=%2Fchannel%2FHaze&value=x"), None).status, 400);
        assert_eq!(handle(&mut s, &post("/remote/cue", "go=next"), None).status, 400, "no cues yet");
        // the same routes without tools, for the app: the change comes back to be applied
        let doc = s.tools().session.document().clone();
        let (answer, cmd) = handle_doc(&doc, &post("/remote/set", "path=%2Fnode%2F3%2Ffreq&value=440"), None).unwrap();
        assert_eq!(answer.status, 303);
        assert!(matches!(cmd, Some(Command::SetParam { value: Some(v), .. }) if v == 440.0));
        assert!(handle_doc(&doc, &post("/tool/render", "{}"), None).is_none(), "tools are not served without them");
        let bad = Response { location: Some("/x\r\nSet-Cookie: a".into()), ..Response::see_other("/") };
        assert!(!String::from_utf8_lossy(&bad.to_bytes()).contains("\r\nSet-Cookie"), "no header injection");
    }

    #[test]
    fn hostile_requests_are_refused() {
        let big = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert_eq!(read_request(&mut big.as_bytes()).unwrap_err().status, 413);
        let chunked = "POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(read_request(&mut chunked.as_bytes()).unwrap_err().status, 411);
        let long = format!("GET /{} HTTP/1.1\r\n", "a".repeat(MAX_HEAD + 10));
        assert_eq!(read_request(&mut long.as_bytes()).unwrap_err().status, 413);
        assert_eq!(read_request(&mut "POST /x HTTP/1.1\r\nContent-Length: 10\r\n\r\nab".as_bytes()).unwrap_err().status, 400);
    }

    #[test]
    fn the_server_answers_http_and_osc_on_loopback() {
        let http = TcpListener::bind("127.0.0.1:0").unwrap();
        let osc_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (http_addr, osc_addr) = (http.local_addr().unwrap(), osc_sock.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let t = std::thread::spawn(move || {
            let mut s = started();
            let _ = serve(&mut s, &http, Some(&osc_sock), &stop2);
            s.tools().session.document().graph.nodes().map(|n| n.params.get("freq").copied()).collect::<Vec<_>>()
        });
        let ask = |raw: String| {
            let mut c = TcpStream::connect(http_addr).unwrap();
            c.write_all(raw.as_bytes()).unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };
        assert!(ask("GET /healthz HTTP/1.1\r\n\r\n".into()).ends_with("ok"));
        let body = r#"{"kind": "audio.osc"}"#;
        let added = ask(format!("POST /tool/add_node HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert!(added.starts_with("HTTP/1.1 200"), "{added}");
        let id = serde_json::from_str::<Value>(added.split("\r\n\r\n").nth(1).unwrap()).unwrap()["node"].as_u64().unwrap();
        let info = ask("GET /?HOST_INFO HTTP/1.1\r\n\r\n".into());
        assert!(info.contains(&format!("\"OSC_PORT\":{}", osc_addr.port())), "{info}");
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.send_to(&osc::encode(&osc::Message::new(&format!("/node/{id}/freq"), vec![osc::Arg::Float(330.0)])), osc_addr).unwrap();
        // wait until the parameter shows the OSC value
        let mut seen = false;
        for _ in 0..200 {
            if ask(format!("GET /node/{id}/freq HTTP/1.1\r\n\r\n")).contains("[330.0]") {
                seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::Relaxed);
        let freqs = t.join().unwrap();
        assert!(seen);
        assert_eq!(freqs, vec![Some(330.0)]);
    }
}
