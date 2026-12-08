//! The server side of WebSocket (RFC 6455) for the remote: a browser or script connects to
//! `/ws`, sends engine commands, tool calls or MCP JSON-RPC as text messages and gets the answers
//! back, plus a stream of events (edits, the transport, run-queue progress) without asking.
//! Plain `ws://` only; frames from the client must be masked, as the standard requires; messages
//! are bounded. The handshake digest is the one the WebSocket node already uses.
//!
//! A message is JSON: `{"id": 1, "command": {…}}` applies an engine command; `{"id": 2, "tool":
//! "add_node", "args": {…}}` calls a tool; a JSON-RPC message (`"jsonrpc": "2.0"`) goes to the MCP
//! server as is. Answers carry the same `id`: `{"id": 1, "status": 200, "result": …}`.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::remote::{Request, Response};

/// The longest message read.
pub const MAX_MESSAGE: usize = 1 << 20;
/// WebSocket connections one server keeps open.
pub const MAX_SOCKETS: usize = 8;

/// One open WebSocket connection.
#[derive(Debug)]
pub struct Socket {
    stream: TcpStream,
    buf: Vec<u8>,
    /// A message being put together from fragments.
    partial: Vec<u8>,
    closed: bool,
}

/// Answers the handshake for a request that carried `Sec-WebSocket-Key: key`.
pub fn upgrade(mut stream: TcpStream, key: &str) -> std::io::Result<Socket> {
    let accept = weavecraft_nodes::websocket::accept_key(key.trim());
    let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.set_nonblocking(true)?;
    Ok(Socket { stream, buf: Vec::new(), partial: Vec::new(), closed: false })
}

/// A server frame (never masked) of `opcode` carrying `payload`.
fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    let n = payload.len();
    if n < 126 {
        out.push(n as u8);
    } else if n <= 0xFFFF {
        out.push(126);
        out.extend((n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend((n as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// A frame read: (fin, opcode, payload, bytes used).
type Parsed = (bool, u8, Vec<u8>, usize);

/// One whole frame at the start of `buf`: (fin, opcode, payload, bytes used), `Ok(None)` when
/// more bytes are needed, `Err` for a frame the standard forbids from a client.
fn parse(buf: &[u8]) -> Result<Option<Parsed>, String> {
    let (Some(&b0), Some(&b1)) = (buf.first(), buf.get(1)) else { return Ok(None) };
    let (fin, opcode, masked) = (b0 & 0x80 != 0, b0 & 0x0F, b1 & 0x80 != 0);
    if !masked {
        return Err("a client frame must be masked".into());
    }
    let (len, mut at) = match b1 & 0x7F {
        126 => match buf.get(2..4) {
            Some(b) => (usize::from(u16::from_be_bytes([b[0], b[1]])), 4),
            None => return Ok(None),
        },
        127 => match buf.get(2..10) {
            Some(b) => {
                let mut a = [0u8; 8];
                a.copy_from_slice(b);
                (usize::try_from(u64::from_be_bytes(a)).unwrap_or(usize::MAX), 10)
            }
            None => return Ok(None),
        },
        n => (usize::from(n), 2),
    };
    if len > MAX_MESSAGE {
        return Err(format!("a message longer than {MAX_MESSAGE} bytes"));
    }
    let Some(mask) = buf.get(at..at + 4) else { return Ok(None) };
    let mask = [mask[0], mask[1], mask[2], mask[3]];
    at += 4;
    let Some(data) = buf.get(at..at + len) else { return Ok(None) };
    let payload: Vec<u8> = data.iter().enumerate().map(|(k, b)| b ^ mask[k % 4]).collect();
    Ok(Some((fin, opcode, payload, at + len)))
}

impl Socket {
    /// The text messages that arrived since the last call; answers pings and notices a close.
    pub fn poll(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => {
                    self.buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
                    if self.buf.len() > MAX_MESSAGE + 16 {
                        self.closed = true;
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
        while !self.closed {
            match parse(&self.buf) {
                Ok(None) => break,
                Err(_) => {
                    self.close();
                    break;
                }
                Ok(Some((fin, opcode, payload, used))) => {
                    self.buf.drain(..used);
                    match opcode {
                        0 | 1 => {
                            self.partial.extend_from_slice(&payload);
                            if self.partial.len() > MAX_MESSAGE {
                                self.close();
                                break;
                            }
                            if fin {
                                out.push(String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned());
                            }
                        }
                        8 => self.close(),
                        9 => {
                            let _ = self.write(&frame(10, &payload));
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    fn write(&mut self, bytes: &[u8]) -> bool {
        let mut at = 0;
        let until = Instant::now() + Duration::from_secs(2);
        while at < bytes.len() {
            match self.stream.write(bytes.get(at..).unwrap_or_default()) {
                Ok(0) => return false,
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(1)),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.closed = true;
                    return false;
                }
            }
        }
        true
    }

    /// Sends a text message; false once the connection has gone.
    pub fn send(&mut self, text: &str) -> bool {
        if self.closed {
            return false;
        }
        let f = frame(1, text.as_bytes());
        self.write(&f)
    }

    fn close(&mut self) {
        if !self.closed {
            let _ = self.write(&frame(8, &[]));
        }
        self.closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

/// What a WebSocket message asks for, as the HTTP request that does the same, and its `id`.
pub fn request_of(msg: &str) -> Result<(Value, Request), String> {
    let v: Value = serde_json::from_str(msg).map_err(|e| format!("not JSON: {e}"))?;
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let post = |path: String, body: Vec<u8>| Request { method: "POST".into(), path, query: String::new(), body, ws_key: None };
    if v.get("jsonrpc").is_some() {
        return Ok((id, post("/mcp".into(), msg.as_bytes().to_vec())));
    }
    if let Some(c) = v.get("command") {
        return Ok((id, post("/command".into(), c.to_string().into_bytes())));
    }
    if let Some(t) = v.get("tool").and_then(Value::as_str) {
        let name: String = t.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(64).collect();
        let args = v.get("args").cloned().unwrap_or_else(|| json!({}));
        return Ok((id, post(format!("/tool/{name}"), args.to_string().into_bytes())));
    }
    Err("send {\"command\": …}, {\"tool\": …, \"args\": …} or a JSON-RPC message".into())
}

/// The answer to a WebSocket message: the HTTP answer's status and body, with the message's `id`.
pub fn answer_of(id: &Value, r: &Response) -> String {
    if r.json && id.is_null() && r.body.contains("\"jsonrpc\"") {
        // a JSON-RPC answer goes back as it is
        return r.body.clone();
    }
    let result = if r.json { serde_json::from_str::<Value>(&r.body).unwrap_or(Value::Null) } else { Value::String(r.body.clone()) };
    json!({"id": id, "status": r.status, "result": result}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A masked client frame.
    fn client(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
        if payload.len() < 126 {
            out.push(0x80 | payload.len() as u8);
        } else {
            out.push(0x80 | 126);
            out.extend((payload.len() as u16).to_be_bytes());
        }
        out.extend(mask);
        out.extend(payload.iter().enumerate().map(|(k, b)| b ^ mask[k % 4]));
        out
    }

    #[test]
    fn frames_read_whole_in_pieces_and_refuse_unmasked() {
        let f = client(1, true, b"hello");
        assert_eq!(parse(&f[..3]).unwrap(), None, "more bytes needed");
        let (fin, op, payload, used) = parse(&f).unwrap().unwrap();
        assert!(fin && op == 1 && payload == b"hello" && used == f.len());
        let long = vec![b'x'; 300];
        assert_eq!(parse(&client(1, true, &long)).unwrap().unwrap().2.len(), 300);
        assert!(parse(&frame(1, b"server frames are not masked")).is_err());
    }

    #[test]
    fn messages_become_requests_and_answers_keep_their_id() {
        let (id, r) = request_of(r#"{"id": 7, "command": {"cmd": "rename", "title": "x"}}"#).unwrap();
        assert_eq!((id, r.path.as_str()), (json!(7), "/command"));
        let (_, r) = request_of(r#"{"tool": "add_node", "args": {"kind": "audio.osc"}}"#).unwrap();
        assert_eq!(r.path, "/tool/add_node");
        let (_, r) = request_of(r#"{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}"#).unwrap();
        assert_eq!(r.path, "/mcp");
        assert!(request_of("[]").is_err() && request_of("nope").is_err());
        let a = answer_of(&json!(7), &Response { status: 200, body: "{\"ok\":true}".into(), json: true, html: false, location: None });
        assert_eq!(serde_json::from_str::<Value>(&a).unwrap(), json!({"id": 7, "status": 200, "result": {"ok": true}}));
    }
}
