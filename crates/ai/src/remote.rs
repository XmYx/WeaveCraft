//! Models behind a web API: a local image server on this machine, and optional cloud models.
//!
//! Both speak the widely implemented JSON API for image generation (`POST …/v1/images/generations`,
//! the picture returned as base64 in `data[0].b64_json`) and for text (`POST …/v1/chat/completions`,
//! the answer in `choices[0].message.content`), which many local servers and hosted services
//! accept. A local server needs no key; every cloud node shares one endpoint and one key
//! ([`set_cloud`], or the [`CLOUD_KEY_ENV`] and [`CLOUD_URL_ENV`] environment variables). The key
//! lives in memory only: it is never written to a document, a log or a settings file.
//!
//! Every call honours the network switch ([`weavecraft_core::network`]), caps the size of the
//! answer and gives up after a time, so a slow or hostile server costs a bounded amount.

use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

/// The environment variable the cloud key is read from when none was entered in the app.
pub const CLOUD_KEY_ENV: &str = "WEAVECRAFT_CLOUD_KEY";
/// The environment variable the cloud endpoint is read from when none was entered in the app.
pub const CLOUD_URL_ENV: &str = "WEAVECRAFT_CLOUD_URL";
/// The largest answer read, in bytes.
pub const MAX_ANSWER: u64 = 64 << 20;
/// How long one call may take, end to end.
pub const TIMEOUT: Duration = Duration::from_secs(300);
/// The longest prompt sent, in characters.
pub const MAX_PROMPT: usize = 4000;
/// The largest picture side asked for.
pub const MAX_SIDE: u32 = 2048;

/// Where cloud nodes send their work, and the key they send with it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Cloud {
    pub endpoint: String,
    pub key: String,
}

impl std::fmt::Debug for Cloud {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // never the key itself
        f.debug_struct("Cloud").field("endpoint", &self.endpoint).field("key_set", &!self.key.is_empty()).finish()
    }
}

static CLOUD: Mutex<Option<Cloud>> = Mutex::new(None);

/// Sets the one cloud endpoint and key every cloud node uses (`None` forgets them, so the
/// environment variables apply again).
pub fn set_cloud(cloud: Option<Cloud>) {
    let cloud = cloud.map(|c| Cloud { endpoint: c.endpoint.trim().to_string(), key: c.key.trim().to_string() });
    if let Ok(mut g) = CLOUD.lock() {
        *g = cloud;
    }
}

/// The cloud endpoint and key: the ones set in the app, else the environment's; an error in words
/// for the user when there is no key.
pub fn cloud() -> Result<Cloud, String> {
    let set = CLOUD.lock().ok().and_then(|g| g.clone());
    let key = set.as_ref().map(|c| c.key.clone()).filter(|k| !k.is_empty()).or_else(|| std::env::var(CLOUD_KEY_ENV).ok().map(|k| k.trim().to_string()));
    let endpoint =
        set.as_ref().map(|c| c.endpoint.clone()).filter(|e| !e.is_empty()).or_else(|| std::env::var(CLOUD_URL_ENV).ok().map(|e| e.trim().to_string()));
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        return Err(format!("no cloud key: enter one under Cloud models in the settings, or set {CLOUD_KEY_ENV}"));
    };
    let Some(endpoint) = endpoint.filter(|e| !e.is_empty()) else {
        return Err(format!("no cloud endpoint: enter one under Cloud models in the settings, or set {CLOUD_URL_ENV}"));
    };
    if !endpoint.starts_with("https://") {
        return Err("the cloud endpoint must start with https://, so the key is never sent in the clear".into());
    }
    Ok(Cloud { endpoint: endpoint.trim_end_matches('/').to_string(), key })
}

/// Whether a cloud key and endpoint are known (set in the app or in the environment).
pub fn cloud_ready() -> bool {
    cloud().is_ok()
}

/// The base URL for what the user typed: a bare port is this computer's loopback interface, a
/// host or `host:port` gets `http://`, a URL is taken as written (without a trailing slash).
pub fn base_url(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches('/');
    if t.is_empty() || t.len() > 512 || t.chars().any(char::is_whitespace) {
        return None;
    }
    if let Ok(port) = t.parse::<u16>() {
        return Some(format!("http://127.0.0.1:{port}"));
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        return Some(t.to_string());
    }
    Some(format!("http://{t}"))
}

/// `path` (such as `images/generations`) under the API's version root: added after `/v1` when
/// the base already ends with it, else after `/v1/`.
fn api(base: &str, path: &str) -> String {
    if base.ends_with("/v1") { format!("{base}/{path}") } else { format!("{base}/v1/{path}") }
}

fn post(url: &str, key: Option<&str>, body: &Value, what: &str) -> Result<Value, String> {
    weavecraft_core::network::allowed(what)?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).http_status_as_error(false).build().into();
    let mut req = agent.post(url).header("Content-Type", "application/json");
    if let Some(k) = key {
        req = req.header("Authorization", &format!("Bearer {k}"));
    }
    let mut resp = req.send(body.to_string()).map_err(|e| format!("{what}: could not reach {url}: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(MAX_ANSWER).read_to_string().map_err(|e| format!("{what}: could not read the answer: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("{what}: the server's answer (status {status}) is not JSON"))?;
    if !(200..300).contains(&status) {
        let msg = v.pointer("/error/message").and_then(Value::as_str).or_else(|| v.get("error").and_then(Value::as_str)).unwrap_or("no reason given");
        let msg: String = msg.chars().take(300).collect();
        return Err(format!("{what}: the server refused (status {status}): {msg}"));
    }
    Ok(v)
}

fn prompt_text(prompt: &str) -> Result<String, String> {
    let p: String = prompt.trim().chars().filter(|c| !c.is_control() || *c == '\n').take(MAX_PROMPT).collect();
    if p.is_empty() { Err("the prompt is empty".into()) } else { Ok(p) }
}

/// What to ask an image server for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageAsk {
    /// The model's name on the server; left out when empty.
    pub model: String,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    /// Passed for servers that take one.
    pub seed: u64,
}

/// Asks the server at `base` for the picture `ask` describes and returns the image file's bytes
/// (usually PNG). `what` names the asking node in errors.
pub fn image(base: &str, key: Option<&str>, ask: &ImageAsk, what: &str) -> Result<Vec<u8>, String> {
    let prompt = prompt_text(&ask.prompt)?;
    let (w, h) = (ask.width.clamp(64, MAX_SIDE), ask.height.clamp(64, MAX_SIDE));
    let mut body = json!({ "prompt": prompt, "n": 1, "size": format!("{w}x{h}"), "response_format": "b64_json", "seed": ask.seed });
    if !ask.model.trim().is_empty() {
        body["model"] = Value::String(ask.model.trim().to_string());
    }
    let v = post(&api(base, "images/generations"), key, &body, what)?;
    let b64 = v.pointer("/data/0/b64_json").and_then(Value::as_str).ok_or_else(|| format!("{what}: the answer holds no picture (no data[0].b64_json)"))?;
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| format!("{what}: the picture in the answer is not valid base64"))
}

/// Asks the server at `base` to answer `prompt` (after `instructions`, when given) with `model`
/// (left out when empty) and returns the answer's text.
pub fn text(base: &str, key: Option<&str>, model: &str, instructions: &str, prompt: &str, what: &str) -> Result<String, String> {
    let prompt = prompt_text(prompt)?;
    let mut messages = Vec::new();
    if !instructions.trim().is_empty() {
        messages.push(json!({ "role": "system", "content": instructions.trim().chars().take(MAX_PROMPT).collect::<String>() }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    let mut body = json!({ "messages": messages });
    if !model.trim().is_empty() {
        body["model"] = Value::String(model.trim().to_string());
    }
    let v = post(&api(base, "chat/completions"), key, &body, what)?;
    v.pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(1 << 20).collect())
        .ok_or_else(|| format!("{what}: the answer holds no text (no choices[0].message.content)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// A one-request server on the loopback interface that answers `body` with `status` and hands
    /// back what it was sent (head and body).
    pub(crate) fn serve_once(status: u16, body: String) -> (String, std::thread::JoinHandle<(String, String)>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut b = vec![0; len];
            r.read_exact(&mut b).unwrap();
            let mut s = s;
            write!(s, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            (head, String::from_utf8(b).unwrap())
        });
        (at, h)
    }

    fn ask(prompt: &str, width: u32) -> ImageAsk {
        ImageAsk { model: String::new(), prompt: prompt.into(), width, height: 32, seed: 7 }
    }

    #[test]
    fn an_image_server_answer_is_decoded_and_the_key_goes_only_where_given() {
        let picture = b"\x89PNG not really".to_vec();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&picture);
        let (at, h) = serve_once(200, format!(r#"{{"data":[{{"b64_json":"{b64}"}}]}}"#));
        let got = image(&at, None, &ask("a red kite", 9000), "AI Image Server").unwrap();
        assert_eq!(got, picture);
        let (head, body) = h.join().unwrap();
        assert!(head.starts_with("POST /v1/images/generations"), "{head}");
        assert!(!head.to_ascii_lowercase().contains("authorization"), "a local server gets no key");
        let sent: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["prompt"], "a red kite");
        assert_eq!(sent["size"], "2048x64", "sizes are held to the range");
        assert!(sent.get("model").is_none());

        let (at, h) = serve_once(200, r#"{"choices":[{"message":{"content":"blue"}}]}"#.into());
        assert_eq!(text(&format!("{at}/v1"), Some("k-123"), "m", "Be brief.", "sky?", "AI Cloud Text").unwrap(), "blue");
        let (head, body) = h.join().unwrap();
        assert!(head.starts_with("POST /v1/chat/completions") && head.contains("Bearer k-123"), "{head}");
        assert!(body.contains("Be brief.") && body.contains("\"model\":\"m\""));
    }

    #[test]
    fn refusals_and_odd_answers_are_errors_in_words() {
        let (at, h) = serve_once(401, r#"{"error":{"message":"bad key"}}"#.into());
        let e = image(&at, Some("x"), &ask("p", 64), "AI Cloud Image").unwrap_err();
        assert!(e.contains("401") && e.contains("bad key"), "{e}");
        h.join().unwrap();
        let (at, h) = serve_once(200, r#"{"data":[]}"#.into());
        assert!(image(&at, None, &ask("p", 64), "x").unwrap_err().contains("no picture"));
        h.join().unwrap();
        assert!(image("http://127.0.0.1:9", None, &ask("  ", 64), "x").unwrap_err().contains("empty"));
    }

    #[test]
    fn the_cloud_needs_a_key_and_https_and_never_shows_the_key() {
        set_cloud(Some(Cloud { endpoint: "http://plain.example".into(), key: "secret-1".into() }));
        assert!(cloud().unwrap_err().contains("https"));
        set_cloud(Some(Cloud { endpoint: "https://api.example/v1/".into(), key: " secret-1 ".into() }));
        let c = cloud().unwrap();
        assert_eq!((c.key.as_str(), c.endpoint.as_str()), ("secret-1", "https://api.example/v1"));
        assert!(!format!("{c:?}").contains("secret"));
        set_cloud(None);
        assert_eq!(base_url("8080").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(base_url("box:7860/").as_deref(), Some("http://box:7860"));
        assert!(base_url("a b").is_none() && base_url("").is_none());
    }
}
