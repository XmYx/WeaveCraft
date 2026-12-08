//! AI nodes that use a model behind a web API ([`weavecraft_ai::remote`]): AI Image Server (a
//! text prompt to a picture, from an image server on this machine or another one typed in), and
//! the optional cloud nodes AI Cloud Image and AI Cloud Text, which all share the one cloud key.
//!
//! Like every AI node they never block their clock: a changed prompt starts one call on its own
//! thread, and the result is held until the next one. A failed call is the node's problem and is
//! not retried until something changes. Offline renders wait for each result, as the local model
//! nodes do.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use weavecraft_ai::remote::{self, ImageAsk};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::Image;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, input, pv, set};

/// How long an offline render waits for one answer.
const OFFLINE_WAIT: Duration = Duration::from_secs(600);

fn place() -> Place {
    Place { family: Family::Ai, workspace: Workspace::Live, clock: Clock::Ai }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "ai.image_server",
            "AI Image Server",
            place(),
            "Makes a picture from a text prompt with an image server on this computer (or one you name); results arrive when ready.",
            image_server,
        )
        .i("prompt", K::Data)
        .o("out", K::Texture)
        .o("busy", K::Control)
        .p("width", "Width", 512.0, 64.0, 2048.0)
        .p("height", "Height", 512.0, 64.0, 2048.0)
        .p("seed", "Seed", 1.0, 0.0, 1_000_000.0)
        .t("server", "Server (port, address:port or URL)", "", false)
        .t("prompt", "Prompt", "", true)
        .t("model", "Model name on the server (optional)", "", false),
    );
    v.push(
        NodeDef::new(
            "ai.cloud_image",
            "AI Cloud Image",
            place(),
            "Makes a picture from a text prompt with a cloud model, using the one cloud key from the settings; off until a key is set.",
            cloud_image,
        )
        .i("prompt", K::Data)
        .o("out", K::Texture)
        .o("busy", K::Control)
        .p("width", "Width", 1024.0, 64.0, 2048.0)
        .p("height", "Height", 1024.0, 64.0, 2048.0)
        .p("seed", "Seed", 1.0, 0.0, 1_000_000.0)
        .t("prompt", "Prompt", "", true)
        .t("model", "Model name (optional)", "", false),
    );
    v.push(
        NodeDef::new(
            "ai.cloud_text",
            "AI Cloud Text",
            place(),
            "Answers a text prompt with a cloud language model, using the one cloud key from the settings; off until a key is set.",
            cloud_text,
        )
        .i("prompt", K::Data)
        .o("text", K::Data)
        .o("busy", K::Control)
        .t("prompt", "Prompt", "", true)
        .t("instructions", "Instructions", "", true)
        .t("model", "Model name (optional)", "", false),
    );
}

/// One call at a time on its own thread, and the fingerprint of what was last asked.
struct Call<T> {
    rx: Option<Receiver<Result<T, String>>>,
    asked: Option<u64>,
}

impl<T: Send + 'static> Call<T> {
    fn new() -> Call<T> {
        Call { rx: None, asked: None }
    }

    /// Starts `work` when `fp` differs from what was last asked and nothing is in flight.
    fn ask(&mut self, fp: u64, work: impl FnOnce() -> Result<T, String> + Send + 'static) {
        if self.rx.is_some() || self.asked == Some(fp) {
            return;
        }
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new().name("weavecraft-ai-remote".into()).spawn(move || {
            let _ = tx.send(work());
        });
        self.asked = Some(fp);
        if spawned.is_ok() {
            self.rx = Some(rx);
        }
    }

    /// The answer when it has come; an offline render waits for it.
    fn poll(&mut self) -> Option<Result<T, String>> {
        let rx = self.rx.as_ref()?;
        let got = if weavecraft_ai::runtime().offline() { rx.recv_timeout(OFFLINE_WAIT).map_err(|_| TryRecvError::Disconnected) } else { rx.try_recv() };
        match got {
            Ok(r) => {
                self.rx = None;
                Some(r)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                Some(Err("the call stopped without an answer".into()))
            }
        }
    }

    fn busy(&self) -> f64 {
        if self.rx.is_some() { 1.0 } else { 0.0 }
    }
}

fn fingerprint(parts: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// The prompt: the connected text input when it holds any, else the node's own.
fn prompt_of(i: &[&Value], own: &str) -> String {
    match input(i, 0).text() {
        Some(t) if !t.trim().is_empty() => t.to_string(),
        _ => own.to_string(),
    }
}

// --- pictures ---

struct ImageNode {
    cloud: bool,
    /// Server, prompt, model for the server node; prompt, model for the cloud one.
    texts: Vec<String>,
    call: Call<Image>,
    out: Option<Arc<Image>>,
    problem: Option<String>,
}

fn image_server(_: &Setup) -> Box<dyn Processor> {
    Box::new(ImageNode { cloud: false, texts: Vec::new(), call: Call::new(), out: None, problem: None })
}

fn cloud_image(_: &Setup) -> Box<dyn Processor> {
    Box::new(ImageNode { cloud: true, texts: Vec::new(), call: Call::new(), out: None, problem: None })
}

impl ImageNode {
    fn text(&self, k: usize) -> &str {
        self.texts.get(k).map_or("", String::as_str)
    }

    /// Where to ask, and with which key, or why the node cannot ask.
    fn target(&self) -> Result<(String, Option<String>), String> {
        if self.cloud {
            let c = remote::cloud()?;
            Ok((c.endpoint, Some(c.key)))
        } else {
            let server = self.text(0);
            if server.trim().is_empty() {
                return Err("type the image server's address (a port number means this computer)".into());
            }
            remote::base_url(server).map(|b| (b, None)).ok_or_else(|| format!("`{}` is not an address", server.trim()))
        }
    }

    fn take(&mut self, r: Result<Image, String>) {
        match r {
            Ok(img) => {
                self.out = Some(Arc::new(img));
                self.problem = None;
            }
            Err(e) => self.problem = Some(e),
        }
    }
}

impl Processor for ImageNode {
    fn set_texts(&mut self, texts: &[String]) {
        self.texts = texts.to_vec();
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let what = if self.cloud { "AI Cloud Image" } else { "AI Image Server" };
        let (prompt_at, model_at) = if self.cloud { (0, 1) } else { (1, 2) };
        let ask = ImageAsk {
            model: self.text(model_at).to_string(),
            prompt: prompt_of(i, self.text(prompt_at)),
            width: pv(p, 0).clamp(64.0, 2048.0) as u32,
            height: pv(p, 1).clamp(64.0, 2048.0) as u32,
            seed: pv(p, 2).clamp(0.0, 1e6) as u64,
        };
        if let Some(r) = self.call.poll() {
            self.take(r);
        }
        match weavecraft_core::network::allowed(what).and_then(|()| self.target()) {
            Err(e) => self.problem = Some(e),
            Ok(_) if ask.prompt.trim().is_empty() => self.problem = Some("type a prompt, or connect one".into()),
            Ok((base, key)) => {
                let fp = fingerprint(&(&base, &key, &ask));
                let what = what.to_string();
                self.call.ask(fp, move || {
                    let bytes = remote::image(&base, key.as_deref(), &ask, &what)?;
                    crate::sequence::from_bytes(&bytes).map_err(|e| format!("{what}: the picture could not be read: {e}"))
                });
                // an offline render takes the answer on the tick that asked
                if weavecraft_ai::runtime().offline()
                    && let Some(r) = self.call.poll()
                {
                    self.take(r);
                }
            }
        }
        set(o, 0, self.out.as_ref().map_or(Value::None, |img| Value::Texture(Arc::clone(img))));
        set(o, 1, Value::Control(self.call.busy()));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- text ---

struct TextNode {
    texts: Vec<String>,
    call: Call<String>,
    out: Option<Arc<str>>,
    problem: Option<String>,
}

fn cloud_text(_: &Setup) -> Box<dyn Processor> {
    Box::new(TextNode { texts: Vec::new(), call: Call::new(), out: None, problem: None })
}

impl TextNode {
    fn take(&mut self, r: Result<String, String>) {
        match r {
            Ok(t) => {
                self.out = Some(Arc::from(t.as_str()));
                self.problem = None;
            }
            Err(e) => self.problem = Some(e),
        }
    }
}

impl Processor for TextNode {
    fn set_texts(&mut self, texts: &[String]) {
        self.texts = texts.to_vec();
    }

    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        const WHAT: &str = "AI Cloud Text";
        if let Some(r) = self.call.poll() {
            self.take(r);
        }
        let t = |k: usize| self.texts.get(k).cloned().unwrap_or_default();
        let (prompt, instructions, model) = (prompt_of(i, &t(0)), t(1), t(2));
        match weavecraft_core::network::allowed(WHAT).and_then(|()| remote::cloud()) {
            Err(e) => self.problem = Some(e),
            Ok(_) if prompt.trim().is_empty() => self.problem = Some("type a prompt, or connect one".into()),
            Ok(c) => {
                let fp = fingerprint(&(&c.endpoint, &c.key, &prompt, &instructions, &model));
                self.call.ask(fp, move || remote::text(&c.endpoint, Some(&c.key), &model, &instructions, &prompt, WHAT));
                if weavecraft_ai::runtime().offline()
                    && let Some(r) = self.call.poll()
                {
                    self.take(r);
                }
            }
        }
        set(o, 0, self.out.as_ref().map_or(Value::None, |t| Value::Data(Arc::clone(t))));
        set(o, 1, Value::Control(self.call.busy()));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// Answers `n` requests on the loopback interface with `body`, counting them.
    fn serve(n: usize, body: String) -> (String, std::thread::JoinHandle<usize>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap().to_string();
        let h = std::thread::spawn(move || {
            let mut served = 0;
            for _ in 0..n {
                let (s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut b = vec![0; len];
                r.read_exact(&mut b).unwrap();
                let mut s = s;
                write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                served += 1;
            }
            served
        });
        (at, h)
    }

    #[test]
    fn the_image_server_node_turns_a_prompt_into_a_picture_once() {
        let _l = crate::net_test_lock();
        let mut png = Vec::new();
        craft_png::write_8bit(&mut png, 2, 2, craft_png::Layout::Rgba, &[255, 0, 0, 255].repeat(4)).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let (at, h) = serve(1, format!(r#"{{"data":[{{"b64_json":"{b64}"}}]}}"#));
        let d = crate::def("ai.image_server").unwrap();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None; 2];
        let cx = Cx::at(0.0, 0.02, 0);
        // without an address it says what to do
        node.set_texts(&[String::new(), "a red square".into(), String::new()]);
        node.process(&cx, &p, &[&crate::NONE], &mut o);
        assert!(node.problem().is_some_and(|e| e.contains("address")));
        node.set_texts(&[at, "a red square".into(), String::new()]);
        for _ in 0..500 {
            node.process(&cx, &p, &[&crate::NONE], &mut o);
            if o[0].texture().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let img = o[0].texture().unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert!(img.px[0][0] > 0.9 && img.px[0][1] < 0.1, "{:?}", img.px[0]);
        assert_eq!(node.problem(), None);
        // the same prompt is not asked again; the server served exactly one request
        for _ in 0..5 {
            node.process(&cx, &p, &[&crate::NONE], &mut o);
        }
        assert_eq!(o[1], Value::Control(0.0));
        assert_eq!(h.join().unwrap(), 1);
    }

    #[test]
    fn cloud_nodes_stay_off_without_a_key_and_with_the_network_off() {
        let _l = crate::net_test_lock();
        if std::env::var(remote::CLOUD_KEY_ENV).is_ok() {
            return; // a key from the environment would make the nodes ready
        }
        remote::set_cloud(None);
        for kind in ["ai.cloud_image", "ai.cloud_text"] {
            let d = crate::def(kind).unwrap();
            let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            node.set_texts(&["a kite".into()]);
            let p = d.resolve(&Default::default());
            let mut o = vec![Value::None; 2];
            node.process(&Cx::at(0.0, 0.02, 0), &p, &[&crate::NONE], &mut o);
            assert!(node.problem().is_some_and(|e| e.contains("cloud key")), "{kind}: {:?}", node.problem());
            assert_eq!(o[1], Value::Control(0.0), "{kind} asked nothing");
            weavecraft_core::network::set_off(true);
            node.process(&Cx::at(0.0, 0.02, 0), &p, &[&crate::NONE], &mut o);
            weavecraft_core::network::set_off(false);
            assert!(node.problem().is_some_and(|e| e.contains("network access is turned off")), "{kind}");
        }
    }
}
