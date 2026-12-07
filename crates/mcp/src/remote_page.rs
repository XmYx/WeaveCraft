//! The web remote: a page any phone or tablet browser opens at `/remote`, made of plain HTML
//! forms (no scripts), that plays the document: its Perform controls, dashboard macros, named
//! channels and cue list. Each form posts one change (`/remote/set`, `/remote/cue`), which is
//! one engine command, and the browser is sent back to the page, which shows the new values.

use weavecraft_engine::Command;
use weavecraft_graph::{Document, PerformSource};

/// Pairs read from one form body, at most this many.
pub const MAX_PAIRS: usize = 64;

/// `text` made safe inside HTML text and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// `text` percent-encoded for a path segment.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes `text` (and `+` as a space, as forms send it).
pub fn decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut k = 0;
    while let Some(&c) = b.get(k) {
        match c {
            b'+' => out.push(b' '),
            b'%' => match (b.get(k + 1).copied().and_then(hex), b.get(k + 2).copied().and_then(hex)) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    k += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        k += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The pairs of an `application/x-www-form-urlencoded` body.
pub fn form(body: &[u8]) -> Vec<(String, String)> {
    String::from_utf8_lossy(body)
        .split('&')
        .filter(|p| !p.is_empty())
        .take(MAX_PAIRS)
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn value_of<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The command a set form stands for: `path` is an OSC-style address (`/node/<id>/<key>`,
/// `/macro/<name>`, `/channel/<name>`), `value` a number and `seconds` an optional glide.
pub fn set_command(pairs: &[(String, String)]) -> Result<Command, String> {
    let path = value_of(pairs, "path").ok_or("the form has no path")?;
    let value = value_of(pairs, "value").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).ok_or("the form's value is not a number")?;
    let seconds = value_of(pairs, "seconds").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
    crate::remote::path_command(path, value, seconds)
}

/// The cue a cue form goes to: `go` is `next`, `back` or a cue number from 1.
pub fn cue_command(doc: &Document, pairs: &[(String, String)]) -> Result<Command, String> {
    let n = doc.extras.cues.len();
    let at = doc.extras.cue_at;
    let index = match value_of(pairs, "go").map(str::trim) {
        Some("next") => at.map_or(0, |i| i + 1),
        Some("back") => at.and_then(|i| i.checked_sub(1)).ok_or("there is no cue before this one")?,
        Some(k) => k.parse::<usize>().ok().and_then(|k| k.checked_sub(1)).ok_or("not a cue number")?,
        None => return Err("the form says no cue".into()),
    };
    if index >= n {
        return Err("there is no such cue".into());
    }
    Ok(Command::GoCue { index })
}

fn number(v: f64) -> String {
    if v.abs() >= 100.0 { format!("{v:.1}") } else { format!("{v:.3}") }
}

fn slider(out: &mut String, label: &str, path: &str, value: f64, min: f64, max: f64, glide: bool) {
    let step = ((max - min) / 1000.0).abs().max(1.0e-6);
    out.push_str(&format!(
        "<form method=\"post\" action=\"/remote/set\"><label>{l} <output>{v}</output><input type=\"range\" name=\"value\" min=\"{min}\" max=\"{max}\" step=\"{step}\" value=\"{value}\" aria-label=\"{l}\"></label><input type=\"hidden\" name=\"path\" value=\"{p}\">",
        l = escape(label),
        v = number(value),
        p = escape(path),
    ));
    if glide {
        out.push_str("<label>Glide (s) <input type=\"number\" name=\"seconds\" min=\"0\" max=\"600\" step=\"0.1\" value=\"0\"></label>");
    }
    out.push_str("<button type=\"submit\">Set</button></form>\n");
}

/// The web remote page for `doc`.
pub fn page(doc: &Document) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{t} remote</title><style>\
body{{font-family:system-ui,sans-serif;margin:0 auto;max-width:42rem;padding:1rem;background:#16181c;color:#eceff3}}\
h1{{font-size:1.3rem}}h2{{font-size:1.05rem;margin-top:1.5rem;border-bottom:1px solid #4a505a}}\
form{{display:flex;flex-wrap:wrap;gap:.5rem;align-items:center;margin:.6rem 0}}label{{flex:1 1 14rem;display:flex;flex-direction:column;gap:.25rem}}\
input[type=range]{{width:100%;min-height:2rem}}button{{min-height:2.6rem;min-width:4.5rem;font-size:1rem;background:#2f6fde;color:#fff;border:0;border-radius:.4rem}}\
.now{{font-weight:700}}@media (prefers-color-scheme: light){{body{{background:#f7f8fa;color:#15171a}}}}</style></head><body><h1>{t}</h1>\n",
        t = escape(&doc.title)
    ));
    let mut any = false;
    if !doc.extras.perform.is_empty() {
        any = true;
        out.push_str("<h2>Perform</h2>\n");
        for c in &doc.extras.perform {
            match &c.source {
                PerformSource::Param { node, key } => {
                    let Some(n) = doc.graph.node(*node) else { continue };
                    let def = weavecraft_nodes::def(&n.kind).and_then(|d| d.params.iter().find(|p| &p.key == key));
                    let value = n.params.get(key).copied().or(def.map(|d| d.default)).unwrap_or(0.0);
                    let (min, max) = def.map_or((0.0, 1.0), |d| (d.min, d.max));
                    let label = if c.label.is_empty() { format!("{} · {}", n.name, def.map_or(key.as_str(), |d| d.label.as_str())) } else { c.label.clone() };
                    slider(&mut out, &label, &format!("/node/{}/{}", node.0, encode(key)), value, min, max, false);
                }
                PerformSource::Macro { name } => {
                    let value = doc.extras.macros.iter().find(|m| &m.name == name).map_or(0.0, |m| m.value);
                    let label = if c.label.is_empty() { name.clone() } else { c.label.clone() };
                    slider(&mut out, &label, &format!("/macro/{}", encode(name)), value, 0.0, 1.0, false);
                }
            }
        }
    }
    if !doc.extras.macros.is_empty() {
        any = true;
        out.push_str("<h2>Macros</h2>\n");
        for m in &doc.extras.macros {
            slider(&mut out, &m.name, &format!("/macro/{}", encode(&m.name)), m.value, 0.0, 1.0, false);
        }
    }
    if !doc.extras.channels.is_empty() {
        any = true;
        out.push_str("<h2>Channels</h2>\n");
        for c in &doc.extras.channels {
            slider(&mut out, &c.name, &format!("/channel/{}", encode(&c.name)), c.value, 0.0, 1.0, true);
        }
    }
    if !doc.extras.cues.is_empty() {
        any = true;
        out.push_str("<h2>Cues</h2>\n<form method=\"post\" action=\"/remote/cue\"><button name=\"go\" value=\"back\">Back</button><button name=\"go\" value=\"next\">Go</button></form>\n<form method=\"post\" action=\"/remote/cue\">");
        for (i, c) in doc.extras.cues.iter().enumerate() {
            let now = doc.extras.cue_at == Some(i);
            out.push_str(&format!(
                "<button name=\"go\" value=\"{n}\"{cls}>{n} {name}{mark}</button>",
                n = i + 1,
                cls = if now { " class=\"now\" aria-current=\"step\"" } else { "" },
                name = escape(&c.name),
                mark = if now { " (now)" } else { "" },
            ));
        }
        out.push_str("</form>\n");
    }
    if !any {
        out.push_str("<p>Nothing to play yet: add Perform controls, macros, channels or cues to the document.</p>\n");
    }
    out.push_str("</body></html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_graph::{Channel, Cue, Macro};

    #[test]
    fn forms_decode_and_hostile_text_is_escaped() {
        let f = form(b"path=%2Fchannel%2FMy+Show&value=0.5&&x");
        assert_eq!(f[0], ("path".into(), "/channel/My Show".into()));
        assert_eq!(f[2], ("x".into(), String::new()));
        assert_eq!(decode("%zz%4"), "%zz%4", "a broken escape stays as it was");
        assert!(form(&b"a=1&".repeat(500)).len() <= MAX_PAIRS);
        assert_eq!(escape("<b onload=\"x\">&'"), "&lt;b onload=&quot;x&quot;&gt;&amp;&#39;");
    }

    #[test]
    fn the_page_shows_what_the_document_plays_and_its_forms_become_commands() {
        let mut d = Document::new("<Night>");
        d.extras.macros.push(Macro { name: "Energy".into(), value: 0.25, targets: vec![] });
        d.extras.channels.push(Channel { name: "Haze & smoke".into(), value: 0.5, from: 0.5, glide: 0.0, midi: None });
        d.extras.cues = vec![Cue { name: "Open".into(), ..Cue::default() }, Cue { name: "Drop".into(), ..Cue::default() }];
        d.extras.cue_at = Some(0);
        let p = page(&d);
        assert!(p.contains("&lt;Night&gt;") && !p.contains("<Night>"), "the title is escaped");
        assert!(p.contains("Haze &amp; smoke") && p.contains("/channel/Haze%20%26%20smoke"));
        assert!(p.contains("aria-current=\"step\"") && !p.contains("<script"));
        let set = set_command(&form(b"path=%2Fchannel%2FHaze%20%26%20smoke&value=0.8&seconds=2")).unwrap();
        assert!(matches!(set, Command::SetChannel { ref name, value, seconds } if name == "Haze & smoke" && value == 0.8 && seconds == 2.0));
        assert!(set_command(&form(b"path=%2Fmacro%2FEnergy&value=nan")).is_err());
        assert!(set_command(&form(b"path=%2Fsomewhere&value=1")).is_err());
        assert!(matches!(cue_command(&d, &form(b"go=next")), Ok(Command::GoCue { index: 1 })));
        assert!(matches!(cue_command(&d, &form(b"go=1")), Ok(Command::GoCue { index: 0 })));
        assert!(cue_command(&d, &form(b"go=back")).is_err(), "nothing before the first cue");
        assert!(cue_command(&d, &form(b"go=9")).is_err());
        assert!(page(&Document::new("Empty")).contains("Nothing to play yet"));
    }
}
