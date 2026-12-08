//! Exports that take a graph out of the app to other hosts:
//!
//! - **Embed kit**: the document, every parameter a host can turn (`params.json`) and how to run
//!   it from another program: the `weavecraft-runtime` crate's `Player` from Rust, or the JSON-lines
//!   protocol of `weavecraft-cli host` from any language (a game engine, a media server).
//! - **Device bundle**: the document and its media unpacked side by side with a launcher and a
//!   systemd user unit, for a small Linux machine (a single-board computer behind a screen or a
//!   speaker) that runs the show headless with `weavecraft-cli live`.
//! - **Web page**: a page with no script that plays a rendered loop of the graph (its sound and
//!   its last picture), for sharing; the graph itself does not run in the browser.
//!
//! A plug-in (VST3, CLAP, AU) would need a C interface, which needs `unsafe` code this workspace
//! forbids (AGENTS.md §0.3), so there is no plug-in export.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use weavecraft_graph::Document;

/// A file name made from a title.
fn stem(title: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() { "show".into() } else { s }
}

fn write(path: &Path, bytes: &[u8], written: &mut Vec<PathBuf>) -> Result<(), String> {
    craft_atomic::atomic_write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    written.push(path.to_path_buf());
    Ok(())
}

/// Every parameter of every node a host can set, by node name.
pub fn params(doc: &Document) -> Value {
    let list: Vec<Value> = doc
        .graph
        .all_nodes()
        .into_iter()
        .filter_map(|n| weavecraft_nodes::def(&n.kind).map(|d| (n, d)))
        .flat_map(|(n, d)| {
            d.params.iter().map(move |p| json!({"node": n.name, "param": p.key, "label": p.label, "min": p.min, "max": p.max, "value": n.params.get(&p.key).copied().unwrap_or(p.default)}))
        })
        .collect();
    json!({"title": doc.title, "sample_rate": doc.transport.sample_rate, "params": list})
}

const EMBED_README: &str = "This kit runs a WeaveCraft graph inside another program.

From Rust: add the weavecraft-runtime crate and
    let mut player = weavecraft_runtime::Player::open(Path::new(\"PATCH\"))?;
    player.set(\"<node name>\", \"<param>\", 0.5)?;
    player.render(&mut buffer); // mono samples at player.sample_rate()

From any other language (a game engine, a media server, a script): start
    weavecraft-cli host PATCH
as a child process and write one JSON request a line to its standard input; it answers one
line each on its standard output:
    {\"render\": 512}                                      -> {\"frames\", \"sample_rate\", \"audio\": base64 of little-endian f32}
    {\"set\": {\"node\": \"...\", \"param\": \"...\", \"value\": 0.5}} -> {\"ok\": true}
    {\"params\": true}                                     -> every parameter with its range
    {\"restart\": true}, {\"time\": true}

params.json lists every node and parameter the host can turn, with its range.
";

/// Writes an embed kit for `doc` into the folder `dir`; returns the files written.
pub fn embed_kit(doc: &Document, dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut written = Vec::new();
    let name = format!("{}.weave", stem(&doc.title));
    write(&dir.join(&name), &weavecraft_format::to_bytes(doc).map_err(|e| e.to_string())?, &mut written)?;
    let params = serde_json::to_vec_pretty(&params(doc)).map_err(|e| e.to_string())?;
    write(&dir.join("params.json"), &params, &mut written)?;
    write(&dir.join("README.txt"), EMBED_README.replace("PATCH", &name).as_bytes(), &mut written)?;
    Ok(written)
}

/// Writes a device bundle for `doc` (media paths relative to `base`) into the folder `dir`: the
/// document as `project.weave` with its media under `media/`, `run.sh` and
/// `weavecraft-show.service`; returns the files written.
pub fn device_bundle(doc: &Document, base: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // the package writer gathers the media and makes their paths relative; unpacked here
    let zip = dir.join(".bundle.zip");
    let report = crate::package::package(doc, base, &zip)?;
    let unpacked = crate::package::unpackage(&zip, dir);
    let _ = std::fs::remove_file(&zip);
    let project = unpacked?;
    let mut written = vec![project];
    let run = "#!/bin/sh\n# Runs the show headless on this machine's default audio output; stop it with Ctrl+C.\ncd \"$(dirname \"$0\")\"\nexec weavecraft-cli live project.weave \"$@\"\n";
    write(&dir.join("run.sh"), run.as_bytes(), &mut written)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755));
    }
    let unit = format!(
        "[Unit]\nDescription=WeaveCraft show: {}\nAfter=sound.target\n\n[Service]\nWorkingDirectory={}\nExecStart=/bin/sh {}\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n",
        doc.title.replace(['\n', '\r'], " "),
        dir.display(),
        dir.join("run.sh").display()
    );
    write(&dir.join("weavecraft-show.service"), unit.as_bytes(), &mut written)?;
    let missing = if report.missing.is_empty() { String::new() } else { format!("\nMedia not found when bundling: {}\n", report.missing.join(", ")) };
    let readme = format!(
        "Copy this folder to the device (with weavecraft-cli on its PATH) and run ./run.sh.\nTo start it with the machine: copy weavecraft-show.service to ~/.config/systemd/user/ (fix the paths if the folder moved),\nthen systemctl --user enable --now weavecraft-show.\n{missing}"
    );
    write(&dir.join("README.txt"), readme.as_bytes(), &mut written)?;
    Ok(written)
}

/// Writes a web page that plays `seconds` of `doc` rendered (its sound, looping, and its last
/// picture) into the folder `dir`; returns the files written.
pub fn web_page(doc: &Document, dir: &Path, seconds: f64) -> Result<Vec<PathBuf>, String> {
    let seconds = if seconds.is_finite() { seconds.clamp(0.5, 120.0) } else { 8.0 };
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let r = weavecraft_sched::render(doc, seconds);
    let mut written = Vec::new();
    write(&dir.join("loop.wav"), &crate::render::wav_bytes(&r.audio, r.sample_rate, None, None)?, &mut written)?;
    let picture = if r.frame.is_some() {
        write(&dir.join("picture.png"), &crate::render::png_bytes(&r, None)?, &mut written)?;
        "<img src=\"picture.png\" alt=\"The last picture of the render\">"
    } else {
        ""
    };
    let title: String = doc
        .title
        .chars()
        .map(|c| match c {
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '&' => "&amp;".to_string(),
            '"' => "&quot;".to_string(),
            c => c.to_string(),
        })
        .collect();
    let page = format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title>\n<style>body{{font-family:sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem;background:#111;color:#eee}}img{{max-width:100%}}</style></head>\n<body><h1>{title}</h1>\n{picture}\n<p><audio controls loop src=\"loop.wav\">The sound: loop.wav</audio></p>\n<p>{seconds} seconds rendered with WeaveCraft.</p></body></html>\n"
    );
    write(&dir.join("index.html"), page.as_bytes(), &mut written)?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-export-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn each_export_writes_what_its_host_needs() {
        let doc = weavecraft_nodes::demos::template("visuals").unwrap();
        let d = dir("embed");
        let w = embed_kit(&doc, &d).unwrap();
        assert_eq!(w.len(), 3);
        let params: Value = serde_json::from_slice(&std::fs::read(d.join("params.json")).unwrap()).unwrap();
        assert!(params["params"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(weavecraft_format::load(&w[0]).is_ok(), "the document reads back");
        let d = dir("device");
        device_bundle(&doc, Path::new("."), &d).unwrap();
        assert!(d.join("project.weave").is_file() && d.join("run.sh").is_file() && d.join("weavecraft-show.service").is_file());
        assert!(!d.join(".bundle.zip").exists(), "the working zip is gone");
        let d = dir("web");
        web_page(&doc, &d, 1.0).unwrap();
        let page = std::fs::read_to_string(d.join("index.html")).unwrap();
        assert!(page.contains("loop.wav") && !page.contains("<script"), "a page with no script");
        assert!(d.join("loop.wav").is_file());
        for t in ["embed", "device", "web"] {
            let _ = std::fs::remove_dir_all(dir(t));
        }
    }
}
