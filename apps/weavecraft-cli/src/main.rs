//! WeaveCraft without a window: create, inspect and edit documents, and serve the MCP tools.
//!
//! ```text
//! weavecraft-cli new <file.weave> [--title T] [--template ID]
//!                                                 create an empty document, or one from a template
//! weavecraft-cli templates                        list the templates as JSON
//! weavecraft-cli nodes [family]                   list the node types as JSON
//! weavecraft-cli render <file.weave> [--seconds S] [--wav out.wav] [--png out.png]
//!                                                 run the graph offline; write its sound and last frame
//! weavecraft-cli info <file.weave>                print the document summary as JSON
//! weavecraft-cli run <file.weave> <commands.jsonl> [--out <file.weave>]
//!                                                 apply engine commands (one JSON object per line), then save
//! weavecraft-cli mcp [file.weave]                 serve the MCP tools on stdio
//! weavecraft-cli track <frames-dir> --out <dir> [--fov DEG] [--features N] [--distortion] [--max-error PX]
//!                                                 track and solve a shot; write a COLMAP text model
//! weavecraft-cli spectral <tool> …                the Spectral workspace's clip tools (`spectral help`)
//! weavecraft-cli splat4d info|render|edit|simplify|mix <clip.4dgs> …
//!                                                 4D splat clips: inspect, render a time, bake edits,
//!                                                 simplify with similarity checks, mix spatial audio
//! ```
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod splat4d;

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::json;
use weavecraft_engine::{Command, Session};
use weavecraft_nodes::demos::{TEMPLATES, template};

mod track;
mod spectral;

/// The longest offline render, in seconds.
const MAX_RENDER_SECONDS: f64 = 600.0;

const USAGE: &str = "usage:
  weavecraft-cli new <file.weave> [--title T] [--template ID]
  weavecraft-cli templates
  weavecraft-cli nodes [family]
  weavecraft-cli render <file.weave> [--seconds S] [--wav out.wav] [--png out.png]
  weavecraft-cli info <file.weave>
  weavecraft-cli run <file.weave> <commands.jsonl> [--out <file.weave>]
  weavecraft-cli mcp [file.weave]
  weavecraft-cli track <frames-dir> --out <dir> [--fov DEG] [--features N] [--distortion] [--max-error PX]
  weavecraft-cli spectral <tool> ... (see `weavecraft-cli spectral help`)
  weavecraft-cli splat4d info|render|edit|simplify|mix <clip.4dgs> ...
";

/// The longest command line `run` reads.
const MAX_COMMAND_LINE: usize = 1 << 20;
/// The most commands one `run` applies.
const MAX_COMMANDS: usize = 1_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("weavecraft-cli: {e}");
            ExitCode::FAILURE
        }
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn run(args: &[String]) -> Result<(), String> {
    let path = |i: usize| args.get(i).map(PathBuf::from).ok_or_else(|| USAGE.to_string());
    match args.first().map(String::as_str) {
        Some("new") => {
            let p = path(1)?;
            let title = flag(args, "--title").unwrap_or_else(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into()));
            let mut s = match flag(args, "--template") {
                Some(id) => {
                    let mut doc = template(&id).ok_or_else(|| format!("no template `{id}`; see `weavecraft-cli templates`"))?;
                    if flag(args, "--title").is_some() {
                        doc.title = title;
                    }
                    Session::from_document(doc).map_err(|e| e.to_string())?
                }
                None => Session::new(&title),
            };
            s.save(Some(&p)).map_err(|e| e.to_string())?;
            println!("created {}", p.display());
            Ok(())
        }
        Some("templates") => {
            let list: Vec<_> = TEMPLATES.iter().map(|t| json!({"id": t.id, "title": t.title, "workspace": t.workspace.id(), "about": t.about})).collect();
            println!("{}", json!(list));
            Ok(())
        }
        Some("nodes") => {
            let family = args.get(1).map(String::as_str);
            println!("{}", weavecraft_mcp::node_types(family));
            Ok(())
        }
        Some("render") => {
            let s = Session::open(&path(1)?).map_err(|e| e.to_string())?;
            let seconds = match flag(args, "--seconds") {
                Some(v) => v
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v > 0.0 && *v <= MAX_RENDER_SECONDS)
                    .ok_or_else(|| format!("--seconds takes a number of seconds up to {MAX_RENDER_SECONDS}"))?,
                None => 4.0,
            };
            let wav = flag(args, "--wav").map(PathBuf::from);
            let png = flag(args, "--png").map(PathBuf::from);
            let report = weavecraft_mcp::render_to(s.document(), seconds, wav.as_deref(), png.as_deref())?;
            println!("{report}");
            Ok(())
        }
        Some("info") => {
            let s = Session::open(&path(1)?).map_err(|e| e.to_string())?;
            println!("{}", summary(&s));
            Ok(())
        }
        Some("run") => {
            let file = path(1)?;
            let cmds = path(2)?;
            let mut s = Session::open(&file).map_err(|e| e.to_string())?;
            let n = apply_file(&mut s, &cmds)?;
            let out = flag(args, "--out").map(PathBuf::from).unwrap_or(file);
            s.save(Some(&out)).map_err(|e| e.to_string())?;
            println!("applied {n} commands, saved {}", out.display());
            Ok(())
        }
        Some("mcp") => {
            let session = match args.get(1) {
                Some(p) => Session::open(Path::new(p)).map_err(|e| e.to_string())?,
                None => Session::new("Untitled"),
            };
            let mut server = weavecraft_mcp::server(session);
            server.serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())
        }
        Some("track") => {
            let num = |name: &str| flag(args, name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
            let o = track::Options {
                frames: path(1)?,
                out: flag(args, "--out").map(PathBuf::from).ok_or_else(|| USAGE.to_string())?,
                fov: num("--fov"),
                features: num("--features").map_or(300, |v| v.clamp(8.0, 5000.0) as usize),
                distortion: args.iter().any(|a| a == "--distortion"),
                max_error: num("--max-error").map_or(3.0, |v| v.clamp(0.3, 50.0)),
            };
            let summary = track::run(&o)?;
            println!("{summary}");
            Ok(())
        }
        Some("spectral") => match args.get(1).map(String::as_str) {
            None | Some("help" | "--help") => {
                print!("{}", spectral::USAGE);
                Ok(())
            }
            _ => spectral::run(args.get(1..).unwrap_or_default()),
        },
        Some("splat4d") => splat4d::run(args.get(1..).unwrap_or(&[])),
        Some("--help" | "-h" | "help") => {
            print!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

fn summary(s: &Session) -> serde_json::Value {
    let d = s.document();
    json!({
        "title": d.title,
        "workspace": d.workspace.id(),
        "sample_rate": d.transport.sample_rate,
        "frame_rate": d.transport.frame_rate,
        "bpm": d.transport.bpm,
        "nodes": d.graph.node_count(),
        "wires": d.graph.edges().len(),
    })
}

/// Applies a JSON-lines command file; blank lines and lines starting with `#` are skipped. The
/// first refused command stops the run, names its line, and nothing is saved.
fn apply_file(s: &mut Session, path: &Path) -> Result<usize, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::new(f);
    let mut n = 0;
    let mut line_no = 0;
    let mut line = String::new();
    loop {
        line.clear();
        let read = (&mut reader).take(MAX_COMMAND_LINE as u64 + 1).read_line(&mut line).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        line_no += 1;
        if read > MAX_COMMAND_LINE {
            return Err(format!("line {line_no}: longer than {MAX_COMMAND_LINE} bytes"));
        }
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if n >= MAX_COMMANDS {
            return Err(format!("more than {MAX_COMMANDS} commands"));
        }
        let cmd: Command = serde_json::from_str(text).map_err(|e| format!("line {line_no}: not a command: {e}"))?;
        s.apply(cmd).map_err(|e| format!("line {line_no}: {e}"))?;
        n += 1;
    }
    Ok(n)
}
