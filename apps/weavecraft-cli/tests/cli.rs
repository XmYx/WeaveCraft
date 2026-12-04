//! The CLI end to end: create a document, edit it with a command file, read it back, and talk to
//! the MCP server over stdio.

use std::io::Write as _;
use std::process::{Command, Stdio};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_weavecraft-cli"))
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("weavecraft-cli-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn creates_edits_and_reads_a_document() {
    let d = scratch("doc");
    let file = d.join("set.weave");
    let out = cli().args(["new", file.to_str().unwrap(), "--title", "Set"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let cmds = d.join("cmds.jsonl");
    std::fs::write(
        &cmds,
        concat!(
            "# an LFO feeding a gain\n",
            r#"{"cmd":"add_node","node":{"kind":"live.lfo","name":"LFO","clock":"control","outputs":[{"name":"out","kind":"control"}]}}"#,
            "\n",
            r#"{"cmd":"add_node","node":{"kind":"live.gain","name":"Gain","clock":"audio","inputs":[{"name":"amount","kind":"control"}]}}"#,
            "\n",
            r#"{"cmd":"connect","edge":{"from":{"node":0,"port":0},"to":{"node":1,"port":0}}}"#,
            "\n",
            r#"{"cmd":"set_workspace","workspace":"foley"}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = cli().args(["run", file.to_str().unwrap(), cmds.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let out = cli().args(["info", file.to_str().unwrap()]).output().unwrap();
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["nodes"], 2);
    assert_eq!(info["wires"], 1);
    assert_eq!(info["workspace"], "foley");
    assert_eq!(info["title"], "Set");

    // a bad command names its line and leaves the file as it was
    std::fs::write(&cmds, "{\"cmd\":\"remove_node\",\"id\":42}\n").unwrap();
    let out = cli().args(["run", file.to_str().unwrap(), cmds.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 1"));
    let out = cli().args(["info", file.to_str().unwrap()]).output().unwrap();
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["nodes"], 2);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn serves_mcp_on_stdio() {
    let mut child = cli().arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"1"}}}}}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"apply\""), "{text}");
    assert!(text.contains("weavecraft"), "{text}");
}

#[test]
fn bad_arguments_fail_with_usage() {
    let out = cli().arg("bogus").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
}

#[test]
fn a_template_renders_to_wav_and_png() {
    let d = scratch("render");
    let file = d.join("synth.weave");
    let out = cli().args(["new", file.to_str().unwrap(), "--template", "synth"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let (wav, png) = (d.join("synth.wav"), d.join("synth.png"));
    let out =
        cli().args(["render", file.to_str().unwrap(), "--seconds", "1", "--wav", wav.to_str().unwrap(), "--png", png.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["rms"].as_f64().unwrap() > 0.001, "{report}");
    assert_eq!(report["samples"], 48_000);
    // a 32-bit float mono WAV: 48 000 samples after the header
    assert!(std::fs::metadata(&wav).unwrap().len() >= 48_000 * 4);
    assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
    // a bad length is refused
    let out = cli().args(["render", file.to_str().unwrap(), "--seconds", "nan"]).output().unwrap();
    assert!(!out.status.success());
    let out = cli().args(["new", d.join("x.weave").to_str().unwrap(), "--template", "nope"]).output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn a_recording_finds_foley_patches_and_fits_one() {
    let d = scratch("foley");
    let doc = d.join("f.weave");
    let wav = d.join("f.wav");
    assert!(cli().args(["new", doc.to_str().unwrap(), "--template", "foley"]).output().unwrap().status.success());
    let out = cli().args(["render", doc.to_str().unwrap(), "--seconds", "2", "--wav", wav.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = cli().args(["foley", "match", wav.to_str().unwrap(), "--top", "3"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(list.as_array().map(Vec::len), Some(3));
    let fitted = d.join("fitted.weave");
    let out = cli().args(["foley", "fit", wav.to_str().unwrap(), "--out", fitted.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(fitted.exists());
    let out = cli().args(["foley", "match", d.join("missing.wav").to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn models_are_listed_with_their_licences() {
    let d = scratch("models");
    let out = cli().env("WEAVECRAFT_MODELS", &d).arg("models").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let first = &list[0];
    assert_eq!(first["licence"], "Apache-2.0");
    assert_eq!(first["status"], "needs agreement");
    // Nothing downloads without --agree.
    let out = cli().env("WEAVECRAFT_MODELS", &d).args(["models", "get", "depth-small"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--agree"));
    assert!(!d.join("depth-small").exists());
}
