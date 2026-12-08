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
fn the_footage_bin_and_chain_are_edited_from_the_command_line() {
    let d = scratch("footage");
    let shots = d.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let mut png = Vec::new();
    craft_png::write_8bit(&mut png, 8, 4, craft_png::Layout::Rgba, &[90u8; 8 * 4 * 4]).unwrap();
    for k in 1..=4 {
        std::fs::write(shots.join(format!("plate_{k:04}.png")), &png).unwrap();
    }
    let file = d.join("shot.weave");
    assert!(cli().args(["new", file.to_str().unwrap()]).output().unwrap().status.success());
    let run = |args: &[&str]| {
        let out = cli().arg("footage").arg(&file).args(args).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
    };
    let pattern = shots.join("plate_####.png");
    let (ok, text) = run(&["add", pattern.to_str().unwrap(), "--name", "plate", "--chain"]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["add", shots.to_str().unwrap(), "--name", "plate", "--camera", "2"]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["chain", "plate:2-3", "plate 2", "plate:1-1+"]);
    assert!(ok && text.contains(r#""frames":7"#), "{text}");
    let (ok, text) = run(&["list"]);
    assert!(ok && text.contains(r#""camera":1"#) && text.contains("plate 2"), "{text}");
    // a bad entry or unreadable footage changes nothing and says why
    let (ok, text) = run(&["chain", "nope"]);
    assert!(!ok && text.contains("nope"), "{text}");
    let (ok, _) = run(&["add", "/no/such/footage"]);
    assert!(!ok);
    let (_, text) = run(&["list"]);
    assert!(text.contains(r#""frames":7"#), "{text}");
    let _ = std::fs::remove_dir_all(&d);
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
fn mcp_refuses_to_start_without_its_roots() {
    let out = cli().arg("mcp").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--automation-read-root"));
    let d = scratch("mcp-roots");
    let out =
        cli().args(["mcp", "--automation-read-root", d.to_str().unwrap(), "--automation-write-root", d.join("missing").to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success(), "a write root that does not exist is refused");
    let elsewhere = scratch("mcp-elsewhere").join("x.weave");
    cli().args(["new", elsewhere.to_str().unwrap()]).output().unwrap();
    let out = cli()
        .args(["mcp", "--automation-read-root", d.to_str().unwrap(), "--automation-write-root", d.to_str().unwrap(), elsewhere.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "a document outside the read root is not opened");
}

#[test]
fn serves_mcp_on_stdio() {
    let d = scratch("mcp");
    let root = d.to_str().unwrap();
    let mut child =
        cli().args(["mcp", "--automation-read-root", root, "--automation-write-root", root]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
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
fn a_render_carries_its_graph_and_extract_restores_it() {
    let d = scratch("carry");
    let file = d.join("v.weave");
    assert!(cli().args(["new", file.to_str().unwrap(), "--template", "visuals"]).output().unwrap().status.success());
    let (wav, png) = (d.join("v.wav"), d.join("v.png"));
    let out =
        cli().args(["render", file.to_str().unwrap(), "--seconds", "0.3", "--wav", wav.to_str().unwrap(), "--png", png.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    for f in [&wav, &png] {
        let back = d.join("back.weave");
        let out = cli().args(["extract", f.to_str().unwrap(), back.to_str().unwrap()]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let a: serde_json::Value = serde_json::from_slice(&cli().args(["info", file.to_str().unwrap()]).output().unwrap().stdout).unwrap();
        let b: serde_json::Value = serde_json::from_slice(&cli().args(["info", back.to_str().unwrap()]).output().unwrap().stdout).unwrap();
        assert_eq!(a, b);
    }
    let plain = d.join("plain.wav");
    assert!(
        cli().args(["render", file.to_str().unwrap(), "--seconds", "0.1", "--wav", plain.to_str().unwrap(), "--no-graph"]).output().unwrap().status.success()
    );
    assert!(!cli().args(["extract", plain.to_str().unwrap(), d.join("x.weave").to_str().unwrap()]).output().unwrap().status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn variations_are_named_tagged_files() {
    let d = scratch("var");
    let file = d.join("hit.weave");
    assert!(cli().args(["new", file.to_str().unwrap(), "--template", "foley"]).output().unwrap().status.success());
    let out = d.join("takes");
    let o = cli()
        .args([
            "variations",
            file.to_str().unwrap(),
            "--dir",
            out.to_str().unwrap(),
            "--count",
            "3",
            "--seconds",
            "0.3",
            "--name",
            "steel hit",
            "--creator",
            "Me",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let takes: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(takes.as_array().map(Vec::len), Some(3));
    let mut names: Vec<String> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names.len(), 3);
    assert!(names[0].ends_with("_SteelHit01_Me_Patch.wav"), "{names:?}");
    let bad = cli().args(["variations", file.to_str().unwrap(), "--dir", out.to_str().unwrap(), "--count", "0"]).output().unwrap();
    assert!(!bad.status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_project_packages_and_unpackages() {
    let d = scratch("pkg");
    let file = d.join("p.weave");
    assert!(cli().args(["new", file.to_str().unwrap(), "--template", "synth"]).output().unwrap().status.success());
    std::fs::write(d.join("cmds.jsonl"), "{\"cmd\":\"add_media\",\"media\":{\"name\":\"hit\",\"path\":\"hit.wav\",\"kind\":\"file\"}}\n").unwrap();
    std::fs::write(d.join("hit.wav"), b"RIFFxxxx").unwrap();
    assert!(cli().args(["run", file.to_str().unwrap(), d.join("cmds.jsonl").to_str().unwrap()]).output().unwrap().status.success());
    let zip = d.join("p.zip");
    let o = cli().args(["package", file.to_str().unwrap(), zip.to_str().unwrap()]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let rep: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(rep["missing_media"].as_array().map(Vec::len), Some(0));
    let into = d.join("there");
    let o = cli().args(["unpackage", zip.to_str().unwrap(), into.to_str().unwrap()]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(into.join("media/hit/hit.wav").is_file());
    assert!(cli().args(["info", into.join("project.weave").to_str().unwrap()]).output().unwrap().status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn headless_runs_report_and_use_exit_codes() {
    let d = scratch("headless");
    let file = d.join("s.weave");
    assert!(cli().args(["new", file.to_str().unwrap(), "--template", "synth"]).output().unwrap().status.success());
    let o = cli().args(["headless", file.to_str().unwrap(), "--seconds", "1", "--status-every", "0.5"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout);
    let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["status"], "finished");
    assert!(text.lines().count() >= 2, "{text}");
    let o = cli().args(["headless", d.join("missing.weave").to_str().unwrap(), "--seconds", "1"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = cli().args(["headless", file.to_str().unwrap(), "--seconds", "nan"]).output().unwrap();
    assert!(!o.status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_batch_track_run_has_the_ai_engines_and_says_what_its_ai_trackers_lack() {
    let d = scratch("track-ai");
    let file = d.join("faces.weave");
    assert!(cli().args(["new", file.to_str().unwrap()]).output().unwrap().status.success());
    let cmds = d.join("cmds.jsonl");
    std::fs::write(
        &cmds,
        concat!(
            r#"{"cmd":"add_node","node":{"kind":"texture.solid","name":"Picture","clock":"render","outputs":[{"name":"out","kind":"texture"}]}}"#,
            "\n",
            r#"{"cmd":"add_node","node":{"kind":"track.ai_faces","name":"AI Faces","clock":"ai","inputs":[{"name":"in","kind":"texture"}],"outputs":[{"name":"faces","kind":"track"},{"name":"landmarks","kind":"track"},{"name":"surface","kind":"geometry"},{"name":"count","kind":"control"},{"name":"x","kind":"control"},{"name":"y","kind":"control"},{"name":"size","kind":"control"},{"name":"roll","kind":"control"}]}}"#,
            "\n",
            r#"{"cmd":"add_node","node":{"kind":"track.errors","name":"Errors","clock":"render","inputs":[{"name":"tracks","kind":"track"}],"outputs":[{"name":"tracks","kind":"track"},{"name":"report","kind":"data"},{"name":"worst","kind":"control"}]}}"#,
            "\n",
            r#"{"cmd":"connect","edge":{"from":{"node":0,"port":0},"to":{"node":1,"port":0}}}"#,
            "\n",
            r#"{"cmd":"connect","edge":{"from":{"node":1,"port":1},"to":{"node":2,"port":0}}}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = cli().args(["run", file.to_str().unwrap(), cmds.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // an empty model folder: the face model is known to the engines but not downloaded
    let models = d.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let o = cli().env("WEAVECRAFT_MODELS", &models).args(["track", file.to_str().unwrap(), "--seconds", "0.2"]).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout);
    let report: serde_json::Value = serde_json::from_str(text.lines().last().unwrap_or("{}")).unwrap();
    let problems = report["documents"][0]["problems"].to_string();
    assert!(problems.contains("AI Face Tracking") && !problems.contains("no engine"), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_model_check_lists_what_a_document_needs() {
    let d = scratch("models");
    let file = d.join("m.weave");
    assert!(cli().args(["new", file.to_str().unwrap(), "--template", "synth"]).output().unwrap().status.success());
    let o = cli().args(["check-models", file.to_str().unwrap()]).output().unwrap();
    assert!(o.status.success());
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["missing"].as_array().map(Vec::len), Some(0));
    let _ = std::fs::remove_dir_all(&d);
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

#[test]
fn audio_files_take_markers_and_the_queue_renders_and_cancels() {
    let d = scratch("audioq");
    let doc = d.join("synth.weave");
    assert!(cli().args(["new", doc.to_str().unwrap(), "--template", "synth"]).output().unwrap().status.success());
    let wav = d.join("synth.wav");
    let out = cli().args(["render", doc.to_str().unwrap(), "--seconds", "0.5", "--wav", wav.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let marked = d.join("marked.wav");
    let out = cli().args(["audio", "mark", wav.to_str().unwrap(), marked.to_str().unwrap(), "--at", "0.1:Hit", "--at", "0.3"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = cli().args(["audio", "info", marked.to_str().unwrap()]).output().unwrap();
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["markers"].as_array().map(Vec::len), Some(2));
    assert_eq!(info["markers"][0]["name"], "Hit");
    assert!(info["seconds"].as_f64().unwrap() >= 0.5);

    // select audio by its words: a subtitle file names what is said and when
    let srt = d.join("speech.srt");
    std::fs::write(&srt, "1\n00:00:00,100 --> 00:00:00,300\nhello there\n\n2\n00:00:00,350 --> 00:00:00,450\nfriend\n").unwrap();
    let cut = d.join("cut.wav");
    let out = cli()
        .args(["spectral", "words", srt.to_str().unwrap(), "there friend", "--audio", wav.to_str().unwrap(), "--out", cut.to_str().unwrap(), "--pad", "0"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let found: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(found["hits"].as_array().map(Vec::len), Some(1));
    assert_eq!(found["hits"][0]["text"], "there friend");
    let out = cli().args(["audio", "info", cut.to_str().unwrap()]).output().unwrap();
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let secs = info["seconds"].as_f64().unwrap();
    assert!(secs > 0.2 && secs < 0.3, "the cut covers the phrase: {secs}");

    let renders = d.join("queue");
    let out = cli().args(["queue", doc.to_str().unwrap(), "--dir", renders.to_str().unwrap(), "--count", "2", "--seconds", "0.2"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(renders.join("synth_001.wav").exists() && renders.join("synth_002.wav").exists());
    // a stop file that is already there cancels the queue: exit 3, nothing more written
    let stop = d.join("stop");
    std::fs::write(&stop, b"").unwrap();
    let again = d.join("queue2");
    let out = cli()
        .args(["queue", doc.to_str().unwrap(), "--dir", again.to_str().unwrap(), "--count", "50", "--seconds", "30", "--stop-file", stop.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!again.join("synth_050.wav").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_network_switch_stops_the_server_the_projector_and_downloads() {
    let d = scratch("nonet");
    let roots = ["--automation-read-root", d.to_str().unwrap(), "--automation-write-root", d.to_str().unwrap()];
    let off = |args: &[&str], by_env: bool| {
        let mut c = cli();
        c.env("WEAVECRAFT_MODELS", &d);
        if by_env {
            c.env("WEAVECRAFT_NO_NETWORK", "1");
        } else {
            c.arg("--no-network");
        }
        let out = c.args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?} ran with the network off");
        let e = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(e.contains("network access is turned off"), "{args:?}: {e}");
    };
    let mut serve = vec!["serve", "--port", "0", "--osc-port", "0"];
    serve.extend(roots);
    off(&serve, true);
    off(&serve, false);
    off(&["projector", "127.0.0.1:9", "power", "status"], true);
    off(&["models", "get", "depth-small", "--agree"], true);
    let _ = std::fs::remove_dir_all(&d);
}
