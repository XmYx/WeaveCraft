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
//! weavecraft-cli track <file.weave>... [--seconds S] [--max-bad N] [--strict] [--report out.json] [--exr out.exr] [--stmap out.exr]
//!                                                 track headless; exit 0 ok, 1 error, 3 bad tracks, 4 nothing tracked, 5 warnings
//! weavecraft-cli marker <id> <out.png>            write printable marker `id` (0..31) for the Marker Finder
//! weavecraft-cli mcp [file.weave]                 serve the MCP tools on stdio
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

/// The longest offline render, in seconds.
const MAX_RENDER_SECONDS: f64 = 600.0;

const USAGE: &str = "usage:
  weavecraft-cli new <file.weave> [--title T] [--template ID]
  weavecraft-cli templates
  weavecraft-cli nodes [family]
  weavecraft-cli render <file.weave> [--seconds S] [--wav out.wav] [--png out.png]
  weavecraft-cli info <file.weave>
  weavecraft-cli run <file.weave> <commands.jsonl> [--out <file.weave>]
  weavecraft-cli track <file.weave>... [--seconds S] [--max-bad N] [--strict] [--report out.json] [--exr out.exr] [--stmap out.exr]
  weavecraft-cli marker <id> <out.png>
  weavecraft-cli mcp [file.weave]
  weavecraft-cli splat4d info|render|edit|simplify|mix <clip.4dgs> ...
";

/// The longest command line `run` reads.
const MAX_COMMAND_LINE: usize = 1 << 20;
/// The most commands one `run` applies.
const MAX_COMMANDS: usize = 1_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("track") {
        return match track(&args) {
            Ok(code) => ExitCode::from(code),
            Err(e) => {
                eprintln!("weavecraft-cli: {e}");
                ExitCode::from(weavecraft_mcp::batch::EXIT_FAILED)
            }
        };
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("weavecraft-cli: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The files named after `track`: everything up to the first `--` option.
fn track_files(args: &[String]) -> Vec<PathBuf> {
    args.iter().skip(1).take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect()
}

/// `track`: runs every named document headless and returns the highest exit code.
fn track(args: &[String]) -> Result<u8, String> {
    use weavecraft_mcp::batch::{self, Options};
    let files = track_files(args);
    if files.is_empty() {
        return Err(USAGE.to_string());
    }
    let mut opts = Options::default();
    if let Some(v) = flag(args, "--seconds") {
        opts.seconds = v.parse::<f64>().map_err(|_| "--seconds takes a number".to_string())?;
    }
    if let Some(v) = flag(args, "--max-bad") {
        opts.max_bad = v.parse::<usize>().map_err(|_| "--max-bad takes a whole number".to_string())?;
    }
    opts.strict = args.iter().any(|a| a == "--strict");
    opts.exr = flag(args, "--exr").map(PathBuf::from);
    opts.stmap = flag(args, "--stmap").map(PathBuf::from);
    if (opts.exr.is_some() || opts.stmap.is_some()) && files.len() > 1 {
        return Err("--exr and --stmap write one file: give one document".into());
    }
    let mut worst = batch::EXIT_OK;
    let mut reports = Vec::new();
    for f in &files {
        // a document that cannot be read or run counts as a failure, and the batch carries on
        let result = Session::open(f).map_err(|e| e.to_string()).and_then(|s| batch::run(s.document(), &f.display().to_string(), &opts));
        match result {
            Ok(o) => {
                worst = worst.max(o.code);
                reports.push(o.summary);
            }
            Err(e) => {
                worst = worst.max(batch::EXIT_FAILED);
                reports.push(json!({"file": f.display().to_string(), "error": e, "exit": batch::EXIT_FAILED}));
            }
        }
    }
    let out = json!({"documents": reports, "exit": worst});
    println!("{out}");
    if let Some(p) = flag(args, "--report").map(PathBuf::from) {
        write_file(&p, out.to_string().as_bytes())?;
    }
    Ok(worst)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    craft_atomic::atomic_write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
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
        Some("marker") => {
            let id: usize = args
                .get(1)
                .and_then(|v| v.parse().ok())
                .filter(|v| *v < weavecraft_nodes::fiducial::MARKERS)
                .ok_or("marker: the id is a number from 0 to 31")?;
            let out = path(2)?;
            let img = weavecraft_nodes::fiducial::marker_image(id, 24);
            let mut bytes = Vec::new();
            craft_png::write_8bit(&mut bytes, img.width, img.height, craft_png::Layout::Rgba, &img.to_rgba8()).map_err(|e| e.to_string())?;
            craft_atomic::atomic_write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
            println!("wrote marker {id} to {}", out.display());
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
