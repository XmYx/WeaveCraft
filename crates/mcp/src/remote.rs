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
}

/// One HTTP answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub json: bool,
}

impl Response {
    fn json(status: u16, v: &Value) -> Response {
        Response { status, body: v.to_string(), json: true }
    }

    fn text(status: u16, t: impl Into<String>) -> Response {
        Response { status, body: t.into(), json: false }
    }

    fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            411 => "Length Required",
            413 => "Content Too Large",
            _ => "Error",
        }
    }

    /// The answer as bytes on the wire.
    pub fn to_bytes(&self) -> Vec<u8> {
        let kind = if self.json { "application/json" } else { "text/plain; charset=utf-8" };
        let mut out =
            format!("HTTP/1.1 {} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", self.status, self.reason(), self.body.len())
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
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        match k.trim().to_ascii_lowercase().as_str() {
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
    Ok(Request { method, path: path.to_string(), query: query.to_string(), body })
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

/// The command an OSC message stands for.
pub fn osc_command(m: &osc::Message) -> Result<Command, String> {
    let v = m.first_number().ok_or_else(|| format!("{}: no number", m.addr))?;
    let parts: Vec<&str> = m.addr.split('/').skip(1).collect();
    match parts.as_slice() {
        ["node", id, key] => {
            let id = id.parse::<u64>().map_err(|_| format!("{}: not a node id", m.addr))?;
            Ok(Command::SetParam { id: NodeId(id), key: (*key).to_string(), value: Some(v) })
        }
        ["macro", name] => Ok(Command::SetMacroValue { name: (*name).to_string(), value: v }),
        // `/channel/<name> <value> [<seconds to glide>]`
        ["channel", name] => {
            let seconds = match m.args.get(1) {
                Some(osc::Arg::Float(f)) => f64::from(*f),
                Some(osc::Arg::Int(i)) => f64::from(*i),
                _ => 0.0,
            };
            Ok(Command::SetChannel { name: (*name).to_string(), value: v, seconds })
        }
        _ => Err(format!("{}: not a parameter, macro or channel address", m.addr)),
    }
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
                Some(reply) => Response { status: 200, body: reply, json: true },
                None => Response::text(202, ""),
            },
            Err(_) => Response::text(400, "the body is not UTF-8"),
        },
        (_, _) => Response::text(405, "use GET to read and POST to change"),
    }
}

/// Makes the server ready for tool calls, as an MCP client would.
pub fn start(server: &mut Server<WeaveTools>) {
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": craft_mcp_server::PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "weavecraft-remote", "version": env!("CARGO_PKG_VERSION")}}});
    let _ = server.handle_line(&init.to_string());
    let _ = server.handle_line(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
}

fn connection(server: &mut Server<WeaveTools>, mut s: TcpStream, osc_port: Option<u16>) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let answer = match read_request(&mut s) {
        Ok(req) => handle(server, &req, osc_port),
        Err(r) => r,
    };
    let _ = s.write_all(&answer.to_bytes());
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
    while !stop.load(Ordering::Relaxed) {
        let mut idle = true;
        match http.accept() {
            Ok((s, _)) => {
                idle = false;
                connection(server, s, osc_port);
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
        Request { method: "POST".into(), path: path.into(), query: String::new(), body: body.as_bytes().to_vec() }
    }

    fn get(path: &str) -> Request {
        Request { method: "GET".into(), path: path.into(), query: String::new(), body: Vec::new() }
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
