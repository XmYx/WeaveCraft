//! WeaveCraft without a window: create, inspect and edit documents, and serve the MCP tools.
//!
//! ```text
//! weavecraft-cli new <file.weave> [--title T] [--template ID]
//!                                                 create an empty document, or one from a template
//! weavecraft-cli templates                        list the templates as JSON
//! weavecraft-cli nodes [family]                   list the node types as JSON
//! weavecraft-cli render <file.weave> [--seconds S] [--wav out.wav] [--png out.png]
//!                        [--frames <stem or out.mov> --format png|exr|prores --fps N]
//!                                                 run the graph offline; write its sound and last frame
//!                                                 (both carry the graph; --no-graph leaves it out)
//! weavecraft-cli info <file.weave>                print the document summary as JSON
//! weavecraft-cli extract <render.png|wav> <out.weave>
//! weavecraft-cli merge <base.weave> <ours.weave> <theirs.weave> [--out file.weave]
//!                                                 three-way merge node by node (a git merge driver:
//!                                                 `merge %O %A %B`); exit 1 names the conflicts
//!                                                 restore the graph a render carries
//! weavecraft-cli variations <file.weave> --dir D [--count N] [--seconds S] [--seed N] [--spread X]
//!                           [--name N] [--plain] [--category C --subcategory S] [--creator C]
//!                           [--source S] [--peak P]   batch-render named, tagged variations
//! weavecraft-cli package <file.weave> <out.zip>   a project and its media in one zip
//! weavecraft-cli unpackage <package.zip> <dir>    unpack a package; prints the project path
//! weavecraft-cli check-models <file.weave>        which models the document needs and lacks
//! weavecraft-cli headless <file.weave> [--seconds S] [--realtime] [--status-every S] [--strict]
//!                           [--reload] [--stop-file F] [--wav out.wav] [--png out.png]
//!                                                 run with no window; JSON status lines; exit
//!                                                 codes 0 ok, 2 bad input, 3 problems, 4 overrun
//! weavecraft-cli run <file.weave> <commands.jsonl> [--out <file.weave>]
//!                                                 apply engine commands (one JSON object per line), then save
//! weavecraft-cli track <file.weave>... [--seconds S] [--max-bad N] [--strict] [--report out.json] [--exr out.exr] [--stmap out.exr]
//!                                                 track headless; exit 0 ok, 1 error, 3 bad tracks, 4 nothing tracked, 5 warnings
//! weavecraft-cli footage <file.weave> list|add|remove|move|camera|chain …
//!                                                 the Track footage bin and chain (`footage help`)
//! weavecraft-cli marker <id> <out.png>            write printable marker `id` (0..31) for the Marker Finder
//! weavecraft-cli mcp --automation-read-root R --automation-write-root W [file.weave | --connect http://host:port]
//!                                                 serve the MCP tools on stdio; file tools stay
//!                                                 inside the two folders
//! weavecraft-cli serve --automation-read-root R --automation-write-root W [file.weave] [--port P]
//!                           [--osc-port P] [--stop-file F] [--out file.weave] [--lan] [--announce]
//!                                                 remote control: HTTP (OSCQuery-style parameter
//!                                                 tree, web remote at /remote, commands, tools)
//!                                                 and OSC on loopback, or the network with --lan;
//!                                                 --announce makes it discoverable (DNS-SD)
//! weavecraft-cli projector <host[:port]> power on|off|status | input <code> | name | errors
//!                                                 PJLink projector control (password from
//!                                                 WEAVECRAFT_PJLINK_PASSWORD)
//! weavecraft-cli lens choose <pairs.txt>          fit every lens model to point pairs (lines of
//!                                                 ideal x y, observed x y, normalized) and pick one
//! weavecraft-cli track <frames-dir> --out <dir> [--fov DEG] [--features N] [--distortion] [--max-error PX] [--fps N]
//!                                                 track and solve a shot; write a COLMAP text model and
//!                                                 an animated USD camera (shot.usda)
//! weavecraft-cli audio info <file>                channels, rate, markers and metadata of an audio file
//! weavecraft-cli audio mark <in> <out.wav> --at S[:NAME]...
//!                                                 rewrite a file (any channel count and rate) with markers
//! weavecraft-cli queue <file.weave>... --dir D [--count N] [--seconds S] [--free-models] [--watch --stop-file F]
//!                                                 run queue of offline renders; a stop file cancels;
//!                                                 --watch renders a document again when it is saved
//! weavecraft-cli --no-network …                   all network access off (also WEAVECRAFT_NO_NETWORK=1)
//! weavecraft-cli devices [--midi]                 list the audio devices (or MIDI ports) as JSON
//! weavecraft-cli cameras [--modes]                list the cameras (and their modes) as JSON
//! weavecraft-cli live <file.weave> [--seconds S] [--output DEV] [--input DEV] [--inputs N]
//!                           [--buffer N] [--latency-blocks N] [--midi-in PORT] [--midi-out PORT]
//!                                                 play on the audio devices with live input; JSON
//!                                                 status lines; exit code 4 when the device ran dry
//! weavecraft-cli live-bench [--block N] [--seconds S]
//!                                                 cost of every audio node on live input, against
//!                                                 the block's time
//! weavecraft-cli models [file.weave]              list the AI models (or the ones a document needs) as JSON
//! weavecraft-cli models get <id> --agree          agree to a model's licence and download it
//! weavecraft-cli models remove <id>               delete a model's files and withdraw the agreement
//! weavecraft-cli foley match <recording> [--top N] the Foley patches that sound most like a recording, as JSON
//! weavecraft-cli foley fit <recording> [--start NAME] [--out file.weave]
//!                                                 find a Foley model's parameters from a recording
//! weavecraft-cli spectral <tool> …                the Spectral workspace's clip tools (`spectral help`)
//! weavecraft-cli splat4d info|render|edit|simplify|mix <clip.4dgs> …
//!                                                 4D splat clips: inspect, render a time, bake edits,
//!                                                 simplify with similarity checks, mix spatial audio
//! weavecraft-cli splat-train <folder> [--video] [--preset fast|balanced|accurate] [--iterations N] …
//!                                                 pose photos or video frames and train splats on them
//! ```
//!
//! AI models live in `$WEAVECRAFT_MODELS` or the data folder's `WeaveCraft/models`; nothing
//! downloads without `--agree` (docs/SPEC.md §8).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod files;
mod footage;
mod live;
mod splat4d;

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::json;
use weavecraft_engine::{Command, Session};
use weavecraft_nodes::demos::{TEMPLATES, template};

mod spectral;
mod splat;
mod track;

/// The longest offline render, in seconds.
const MAX_RENDER_SECONDS: f64 = 600.0;

const USAGE: &str = "usage:
  weavecraft-cli --version
  weavecraft-cli new <file.weave> [--title T] [--template ID]
  weavecraft-cli templates
  weavecraft-cli nodes [family]
  weavecraft-cli render <file.weave> [--seconds S] [--wav out.wav] [--png out.png] [--no-graph]
                        [--frames <stem or out.mov> --format png|exr|prores --fps N]
  weavecraft-cli info <file.weave>
  weavecraft-cli extract <render.png|wav> <out.weave>
  weavecraft-cli merge <base.weave> <ours.weave> <theirs.weave> [--out file.weave]
  weavecraft-cli merge-setup [repo]               set a git working copy up to merge .weave files with `merge`
  weavecraft-cli host <file.weave>                 the engine for a host in any language (JSON lines on stdin/stdout)
  weavecraft-cli export embed|device|web <file.weave> <folder> [--seconds S]
  weavecraft-cli variations <file.weave> --dir D [--count N] [--seconds S] [--seed N] [--spread X] [--name N] [--plain]
                            [--category C --subcategory S] [--creator C] [--source S] [--peak P]
  weavecraft-cli package <file.weave> <out.zip>
  weavecraft-cli unpackage <package.zip> <dir>
  weavecraft-cli check-models <file.weave>
  weavecraft-cli headless <file.weave> [--seconds S] [--realtime] [--status-every S] [--strict] [--reload]
                            [--stop-file F] [--wav out.wav] [--png out.png]
  weavecraft-cli run <file.weave> <commands.jsonl> [--out <file.weave>]
  weavecraft-cli track <file.weave>... [--seconds S] [--max-bad N] [--strict] [--report out.json] [--exr out.exr] [--stmap out.exr]
  weavecraft-cli footage <file.weave> list|add|remove|move|camera|chain …   (footage help)
  weavecraft-cli marker <id> <out.png>
  weavecraft-cli mcp --automation-read-root R --automation-write-root W [file.weave | --connect http://host:port]
  weavecraft-cli serve --automation-read-root R --automation-write-root W [file.weave] [--port P] [--osc-port P]
                            [--stop-file F] [--out file.weave] [--lan] [--announce]
  weavecraft-cli projector <host[:port]> power on|off|status | input <code> | name | errors
  weavecraft-cli lens choose <pairs.txt>
  weavecraft-cli audio info <file> | audio mark <in> <out.wav> --at SECONDS[:NAME] [--bits 16|24|32|float]
  weavecraft-cli queue <file.weave>... --dir D [--count N] [--seconds S] [--free-models] [--watch --stop-file F]
  weavecraft-cli variations ... --manifest      also write a CSV and JSON manifest for game audio tools
  weavecraft-cli --no-network <command> ...     turn off all network access (or set WEAVECRAFT_NO_NETWORK=1)
  weavecraft-cli track <frames-dir> --out <dir> [--fov DEG] [--features N] [--distortion] [--max-error PX] [--fps N]
  weavecraft-cli devices [--midi]
  weavecraft-cli cameras [--modes]
  weavecraft-cli live <file.weave> [--seconds S] [--output DEV] [--input DEV] [--inputs N] [--outputs N] [--buffer N] [--latency-blocks N] [--midi-in PORT] [--midi-out PORT]
  weavecraft-cli live-bench [--block N] [--seconds S]
  weavecraft-cli transcode <movie>... --to hap|hap-alpha|hap-q|hap-q-alpha [--dir D]
                            (each movie becomes <name>.<kind>.mov beside it or in D)
  weavecraft-cli models [file.weave]
  weavecraft-cli models get <id> --agree
  weavecraft-cli models remove <id>
  weavecraft-cli foley match <recording> [--top N]
  weavecraft-cli foley fit <recording> [--start NAME] [--out file.weave]
  weavecraft-cli spectral <tool> ... (see `weavecraft-cli spectral help`)
  weavecraft-cli splat4d info|render|edit|simplify|mix <clip.4dgs> ...
  weavecraft-cli splat-train <folder> [--video] [--preset fast|balanced|accurate] [--iterations N]
      [--budget N] [--strategy adaptive|relocate] [--background black|white|learned|sky]
      [--exposure] [--vignette] [--max-side N] [--cpu] [--png check.png]
      [--out splats.ply|.compressed.ply|.spz]
";

/// The longest command line `run` reads.
const MAX_COMMAND_LINE: usize = 1 << 20;
/// The most commands one `run` applies.
const MAX_COMMANDS: usize = 1_000_000;

fn main() -> ExitCode {
    // One switch turns off all network access: the environment variable or `--no-network`
    // anywhere on the command line.
    weavecraft_core::network::from_env();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--no-network") {
        weavecraft_core::network::set_off(true);
        args.retain(|a| a != "--no-network");
    }
    // `track` takes documents (batch run) or a folder of frames (solve); a folder goes to `run`
    let batch = args.first().map(String::as_str) == Some("track") && !args.get(1).is_some_and(|a| Path::new(a).is_dir());
    if batch {
        // the documents' AI trackers need the engines and the model folder like any other run
        start_ai();
        return match track(&args) {
            Ok(code) => ExitCode::from(code),
            Err(e) => {
                eprintln!("weavecraft-cli: {e}");
                ExitCode::from(weavecraft_mcp::batch::EXIT_FAILED)
            }
        };
    }
    start_ai();
    match run(&args) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(code),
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
    // a headless tracking run waits for each AI tracker's result, as an offline render does
    weavecraft_ai::runtime().set_offline(true);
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

fn run(args: &[String]) -> Result<u8, String> {
    let path = |i: usize| args.get(i).map(PathBuf::from).ok_or_else(|| USAGE.to_string());
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("weavecraft-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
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
            Ok(0)
        }
        Some("templates") => {
            let list: Vec<_> = TEMPLATES.iter().map(|t| json!({"id": t.id, "title": t.title, "workspace": t.workspace.id(), "about": t.about})).collect();
            println!("{}", json!(list));
            Ok(0)
        }
        Some("nodes") => {
            let family = args.get(1).map(String::as_str);
            println!("{}", weavecraft_mcp::node_types(family));
            Ok(0)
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
            // An offline render waits for each AI result, so the output is complete.
            weavecraft_ai::runtime().set_offline(true);
            let embed = !args.iter().any(|a| a == "--no-graph");
            let report = match flag(args, "--frames") {
                Some(frames) => {
                    use weavecraft_media::sequence::{PictureFormat, SequenceOptions, render_sequence};
                    let format = match flag(args, "--format") {
                        Some(f) => PictureFormat::from_id(&f).ok_or("--format takes png, exr or prores")?,
                        None => PictureFormat::Png,
                    };
                    let fps = match flag(args, "--fps") {
                        Some(v) => {
                            v.parse::<f64>().ok().filter(|v| v.is_finite() && (1.0..=240.0).contains(v)).ok_or("--fps takes 1 to 240 frames a second")?
                        }
                        None => s.document().transport.frame_rate.clamp(1.0, 240.0),
                    };
                    let opts = SequenceOptions { seconds, fps, pictures: Some((PathBuf::from(frames), format)), wav, embed };
                    let (done, cancel) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicBool::new(false));
                    render_sequence(s.document(), &opts, &done, &cancel)?
                }
                None => weavecraft_media::render::render_files(s.document(), seconds, wav.as_deref(), png.as_deref(), embed)?,
            };
            println!("{report}");
            Ok(0)
        }
        Some("info") => {
            let s = Session::open(&path(1)?).map_err(|e| e.to_string())?;
            println!("{}", summary(&s));
            Ok(0)
        }
        Some("run") => {
            let file = path(1)?;
            let cmds = path(2)?;
            let mut s = Session::open(&file).map_err(|e| e.to_string())?;
            let n = apply_file(&mut s, &cmds)?;
            let out = flag(args, "--out").map(PathBuf::from).unwrap_or(file);
            s.save(Some(&out)).map_err(|e| e.to_string())?;
            println!("applied {n} commands, saved {}", out.display());
            Ok(0)
        }
        Some("merge") => {
            // a version-control merge driver: `weavecraft-cli merge %O %A %B` writes over %A
            let load = |i: usize| -> Result<weavecraft_graph::Document, String> {
                let p = path(i)?;
                weavecraft_format::load(&p).map_err(|e| format!("{}: {e}", p.display()))
            };
            let (base, ours, theirs) = (load(1)?, load(2)?, load(3)?);
            let m = weavecraft_format::merge::merge(&base, &ours, &theirs);
            let out = flag(args, "--out").map_or(path(2)?, PathBuf::from);
            weavecraft_format::save(&m.doc, &out).map_err(|e| e.to_string())?;
            println!("{}", json!({"out": out.display().to_string(), "nodes": m.doc.graph.node_count(), "conflicts": m.conflicts}));
            Ok(if m.conflicts.is_empty() { 0 } else { 1 })
        }
        Some("host") => {
            // the engine for a host in any language: JSON lines on stdin and stdout
            let mut player = weavecraft_runtime::Player::open(&path(1)?).map_err(|e| e.to_string())?;
            weavecraft_runtime::host::serve(&mut player, std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())?;
            Ok(0)
        }
        Some("export") => {
            // embed kit, device bundle or web page for a document
            let kind = args.get(1).cloned().unwrap_or_default();
            let doc = weavecraft_format::load(&path(2)?).map_err(|e| e.to_string())?;
            let out = path(3)?;
            let base = path(2)?.parent().map(Path::to_path_buf).unwrap_or_default();
            let seconds = flag(args, "--seconds").and_then(|v| v.parse::<f64>().ok()).unwrap_or(8.0);
            let written = match kind.as_str() {
                "embed" => weavecraft_media::export::embed_kit(&doc, &out)?,
                "device" => weavecraft_media::export::device_bundle(&doc, &base, &out)?,
                "web" => weavecraft_media::export::web_page(&doc, &out, seconds)?,
                _ => return Err("export takes embed, device or web".into()),
            };
            println!("{}", json!({"written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()}));
            Ok(0)
        }
        Some("merge-setup") => {
            // `.gitattributes` and the driver in `.git/config`, so git merges .weave files node by node
            let repo = args.get(1).map_or_else(|| PathBuf::from("."), PathBuf::from);
            let exe = std::env::current_exe().map_or_else(|_| "weavecraft-cli".to_string(), |p| p.display().to_string());
            let written = weavecraft_format::merge::install_driver(&repo, &format!("{exe} merge %O %A %B"))?;
            println!("{}", json!({"written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()}));
            Ok(0)
        }
        Some("extract") => {
            let bytes = std::fs::read(path(1)?).map_err(|e| e.to_string())?;
            let doc = weavecraft_media::carry::extract_document(&bytes).map_err(|e| e.to_string())?;
            let out = path(2)?;
            weavecraft_format::save(&doc, &out).map_err(|e| e.to_string())?;
            println!("restored {} nodes to {}", doc.graph.node_count(), out.display());
            Ok(0)
        }
        Some("variations") => {
            let s = Session::open(&path(1)?).map_err(|e| e.to_string())?;
            let dir = flag(args, "--dir").map(PathBuf::from).ok_or("variations needs --dir <folder>")?;
            let num = |name: &str| -> Result<Option<f64>, String> {
                flag(args, name).map(|v| v.parse::<f64>().map_err(|_| format!("{name} takes a number"))).transpose()
            };
            let mut plan = weavecraft_media::variations::Plan::default();
            if let Some(v) = num("--count")? {
                plan.count = v as usize;
            }
            if let Some(v) = num("--seconds")? {
                plan.seconds = v;
            }
            if let Some(v) = num("--seed")? {
                plan.seed = v as u64;
            }
            if let Some(v) = num("--spread")? {
                plan.spread = v;
            }
            if let Some(v) = num("--peak")? {
                plan.peak_limit = v as f32;
            }
            plan.name = flag(args, "--name").unwrap_or_else(|| s.document().title.clone());
            plan.ucs = !args.iter().any(|a| a == "--plain");
            if let Some(c) = flag(args, "--creator") {
                plan.creator = c;
            }
            if let Some(c) = flag(args, "--source") {
                plan.source = c;
            }
            if let Some(c) = flag(args, "--category") {
                plan.category = Some(weavecraft_media::sfx::Category::new(&c, &flag(args, "--subcategory").unwrap_or_default()));
            }
            plan.manifest = args.iter().any(|a| a == "--manifest");
            let takes = weavecraft_media::variations::render_batch(s.document(), &plan, &dir)?;
            println!("{}", weavecraft_media::variations::takes_json(&takes));
            Ok(0)
        }
        Some("package") => {
            let file = path(1)?;
            let s = Session::open(&file).map_err(|e| e.to_string())?;
            let base = file.parent().map(Path::to_path_buf).unwrap_or_default();
            let report = weavecraft_media::package::package(s.document(), &base, &path(2)?)?;
            println!("{}", json!({"files": report.files, "bytes": report.bytes, "missing_media": report.missing}));
            Ok(0)
        }
        Some("unpackage") => {
            let project = weavecraft_media::package::unpackage(&path(1)?, &path(2)?)?;
            println!("{}", project.display());
            Ok(0)
        }
        Some("check-models") => {
            let s = Session::open(&path(1)?).map_err(|e| e.to_string())?;

            println!("{}", weavecraft_media::models::report(s.document()));
            Ok(0)
        }
        Some("headless") => {
            let file = path(1)?;
            let opt = headless_options(args)?;
            let code = weavecraft_media::headless::run(&file, &opt, |line| println!("{line}"));
            Ok(u8::try_from(code).unwrap_or(1))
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
            Ok(0)
        }
        Some("mcp") => {
            // House rule 18: an agent entry point names the folders it may read and write.
            let (Some(read), Some(write)) = (flag(args, "--automation-read-root"), flag(args, "--automation-write-root")) else {
                return Err("mcp needs --automation-read-root <folder> and --automation-write-root <folder>; file tools stay inside them".into());
            };
            let roots = weavecraft_mcp::Roots::new(Path::new(&read), Path::new(&write))?;
            // an open window's agent tools: this process only passes the messages on
            if let Some(url) = flag(args, "--connect") {
                return weavecraft_mcp::remote::bridge(&url, std::io::stdin().lock(), std::io::stdout().lock()).map(|()| 0);
            }
            // The document is the one argument that is neither a flag nor a flag's value.
            let mut file = None;
            let mut rest = args.iter().skip(1);
            while let Some(a) = rest.next() {
                if a.starts_with("--") {
                    rest.next();
                } else if file.is_none() {
                    file = Some(a.clone());
                }
            }
            let session = match file {
                Some(p) => Session::open(&roots.readable(Path::new(&p))?).map_err(|e| e.to_string())?,
                None => Session::new("Untitled"),
            };
            let mut server = weavecraft_mcp::server(session, roots);
            server.serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string()).map(|()| 0)
        }
        Some("serve") => serve(args),
        Some("lens") => lens(args),
        Some("footage") => footage::run(args),
        Some("audio") => files::audio(args),
        Some("queue") => files::queue(args),
        Some("projector") => projector(args),
        Some("track") => {
            let num = |name: &str| flag(args, name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
            let o = track::Options {
                frames: path(1)?,
                out: flag(args, "--out").map(PathBuf::from).ok_or_else(|| USAGE.to_string())?,
                fov: num("--fov"),
                features: num("--features").map_or(300, |v| v.clamp(8.0, 5000.0) as usize),
                distortion: args.iter().any(|a| a == "--distortion"),
                max_error: num("--max-error").map_or(3.0, |v| v.clamp(0.3, 50.0)),
                fps: num("--fps").map_or(24.0, |v| v.clamp(1.0, 1000.0)),
            };
            // an unsolved shot is an error above; reaching here means the camera solved
            let summary = track::run(&o)?;
            println!("{summary}");
            Ok(0)
        }
        Some("devices") => {
            println!("{}", live::devices(args));
            Ok(0)
        }
        Some("cameras") => {
            println!("{}", live::cameras(args));
            Ok(0)
        }
        Some("live") => live::run(&path(1)?, args),
        Some("live-bench") => live::bench(args),
        Some("transcode") => transcode(&args[1..]),
        Some("models") => models(&args[1..]).map(|()| 0),
        Some("foley") => foley(&args[1..]).map(|()| 0),
        Some("spectral") => match args.get(1).map(String::as_str) {
            None | Some("help" | "--help") => {
                print!("{}", spectral::USAGE);
                Ok(0)
            }
            _ => spectral::run(args.get(1..).unwrap_or_default()).map(|()| 0),
        },
        Some("splat4d") => splat4d::run(args.get(1..).unwrap_or(&[])).map(|()| 0),
        Some("splat-train") => splat::train(args.get(1..).unwrap_or(&[])).map(|()| 0),
        Some("--help" | "-h" | "help") => {
            print!("{USAGE}");
            Ok(0)
        }
        _ => Err(USAGE.to_string()),
    }
}

/// Registers the model engines and the model folder with the runtime. Failing to register is
/// reported, never fatal: AI nodes then say what is missing.
fn start_ai() {
    let rt = weavecraft_ai::runtime();
    if let Err(e) = weavecraft_ai_burn::install(rt) {
        eprintln!("weavecraft-cli: {e}");
    }
    if let Some(dir) = weavecraft_ai::ModelStore::default_dir() {
        rt.set_store(weavecraft_ai::ModelStore::new(dir));
    }
}

fn status_json(status: &weavecraft_ai::ModelStatus) -> serde_json::Value {
    use weavecraft_ai::ModelStatus as S;
    match status {
        S::Ready => json!("ready"),
        S::Missing { consented: false } => json!("needs agreement"),
        S::Missing { consented: true } => json!("not downloaded"),
        S::NeedsLicence => json!("licence not accepted"),
        S::NoStore => json!("no model folder"),
        S::NoEngine => json!("no engine in this build"),
        S::Refused(why) => json!({ "refused": why }),
    }
}

fn card_json(card: &weavecraft_ai::ModelCard, status: &weavecraft_ai::ModelStatus) -> serde_json::Value {
    json!({
        "id": card.id,
        "label": card.label,
        "capability": card.capability,
        "family": card.family.label(),
        "licence": card.licence,
        "licence_url": card.licence_url,
        "restricted": card.restricted(),
        "restrictions": card.restrictions,
        "megabytes": card.megabytes(),
        "source": card.source,
        "credit": card.credit,
        "status": status_json(status),
    })
}

/// A recording as mono samples (channels averaged).
fn recording(path: &Path) -> Result<weavecraft_foley_match::Recording, String> {
    weavecraft_foley_match::read_recording(path)
}

fn match_json(m: &weavecraft_foley_match::Match) -> serde_json::Value {
    json!({ "name": m.patch.name, "kind": m.patch.kind, "distance": m.distance, "params": m.patch.params })
}

/// `foley match <recording> [--top N]`, `foley fit <recording> [--start NAME] [--out file]`.
fn foley(args: &[String]) -> Result<(), String> {
    let file = args.get(1).map(PathBuf::from).ok_or_else(|| USAGE.to_string())?;
    let rec = recording(&file)?;
    let library = weavecraft_foley_match::library();
    match args.first().map(String::as_str) {
        Some("match") => {
            let top = flag(args, "--top").and_then(|v| v.parse::<usize>().ok()).unwrap_or(5).clamp(1, 100);
            let ranked = weavecraft_foley_match::rank(&rec, &library);
            let list: Vec<_> = ranked.iter().take(top).map(match_json).collect();
            println!("{}", json!(list));
            Ok(())
        }
        Some("fit") => {
            let start = match flag(args, "--start") {
                Some(name) => library.iter().find(|p| p.name == name).cloned().ok_or_else(|| format!("no patch `{name}`; see `weavecraft-cli foley match`"))?,
                None => weavecraft_foley_match::rank(&rec, &library).into_iter().next().map(|m| m.patch).ok_or("the library is empty")?,
            };
            let fitted = weavecraft_foley_match::fit(&rec, &start, 24);
            if let Some(out) = flag(args, "--out").map(PathBuf::from) {
                let title = format!("{} (fitted)", fitted.patch.name);
                let doc = weavecraft_foley_match::document(&fitted.patch, &title).ok_or("the patch could not be made into a document")?;
                let mut s = Session::from_document(doc).map_err(|e| e.to_string())?;
                s.save(Some(&out)).map_err(|e| e.to_string())?;
            }
            println!("{}", match_json(&fitted));
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

/// `models [file]`, `models get <id> --agree`, `models remove <id>`.
fn models(args: &[String]) -> Result<(), String> {
    let rt = weavecraft_ai::runtime();
    let card = |i: usize| {
        let id = args.get(i).ok_or_else(|| USAGE.to_string())?;
        weavecraft_ai::card::card(id).ok_or_else(|| format!("no model `{id}`; see `weavecraft-cli models`"))
    };
    let store = || rt.store().ok_or_else(|| format!("no model folder; set {}", weavecraft_ai::store::STORE_ENV));
    match args.first().map(String::as_str) {
        Some("get") => {
            let card = card(1)?;
            let store = store()?;
            // The CLI never accepts a licence for the user: a restricted model downloads here only
            // after it was accepted in the app.
            if !store.licences().allows(card) {
                return Err(format!(
                    "{} has a restricted licence ({}: {}, {}). Accept it in the app's AI Models first; the command line never accepts a licence for you.",
                    card.label,
                    card.licence_label(),
                    card.restrictions,
                    card.licence_url
                ));
            }
            if store.needs_consent(card) {
                if !args.iter().any(|a| a == "--agree") {
                    return Err(format!(
                        "{} is {} MB under {} ({}). Run again with --agree to accept its licence and download it.",
                        card.label,
                        card.megabytes(),
                        card.licence,
                        card.source
                    ));
                }
                store.agree(card).map_err(|e| e.to_string())?;
            }
            let on = |d: weavecraft_ai::Download| {
                if let weavecraft_ai::Download::Progress { done, total, .. } = d
                    && total > 0
                    && done % (16 << 20) < (256 << 10)
                {
                    eprintln!("{}: {} of {} MB", card.label, done >> 20, total >> 20);
                }
            };
            store.download(card, &on, &|| true).map_err(|e| e.to_string())?;
            rt.refresh();
            println!("{}", card_json(card, &rt.status(card)));
            Ok(())
        }
        Some("remove") => {
            let card = card(1)?;
            let store = store()?;
            store.remove(card).map_err(|e| e.to_string())?;
            store.withdraw(card).map_err(|e| e.to_string())?;
            rt.refresh();
            println!("removed {}", card.id);
            Ok(())
        }
        Some(file) => {
            let s = Session::open(Path::new(file)).map_err(|e| e.to_string())?;
            let needs: Vec<_> =
                weavecraft_ai::document::needs(s.document(), rt).iter().map(|n| json!({ "node": n.node.0, "model": card_json(n.card, &n.status) })).collect();
            println!("{}", json!(needs));
            Ok(())
        }
        None => {
            let list: Vec<_> = weavecraft_ai::card::catalog().iter().map(|c| card_json(c, &rt.status(c))).collect();
            println!("{}", json!(list));
            Ok(())
        }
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

fn headless_options(args: &[String]) -> Result<weavecraft_media::headless::Options, String> {
    let has = |name: &str| args.iter().any(|a| a == name);
    let num =
        |name: &str| -> Result<Option<f64>, String> { flag(args, name).map(|v| v.parse::<f64>().map_err(|_| format!("{name} takes a number"))).transpose() };
    let mut opt = weavecraft_media::headless::Options { seconds: None, ..Default::default() };
    opt.seconds = num("--seconds")?;
    if opt.seconds.is_none() && flag(args, "--stop-file").is_none() && !has("--realtime") {
        opt.seconds = Some(10.0);
    }
    opt.realtime = has("--realtime");
    if let Some(v) = num("--status-every")? {
        opt.status_every = v;
    }
    opt.strict = has("--strict");
    opt.reload = has("--reload");
    opt.stop_file = flag(args, "--stop-file").map(PathBuf::from);
    opt.wav = flag(args, "--wav").map(PathBuf::from);
    opt.png = flag(args, "--png").map(PathBuf::from);
    Ok(opt)
}

/// `serve`: the remote-control server (HTTP and OSC on loopback) over one session.
fn serve(args: &[String]) -> Result<u8, String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (Some(read), Some(write)) = (flag(args, "--automation-read-root"), flag(args, "--automation-write-root")) else {
        return Err("serve needs --automation-read-root <folder> and --automation-write-root <folder>; file tools stay inside them".into());
    };
    let roots = weavecraft_mcp::Roots::new(Path::new(&read), Path::new(&write))?;
    weavecraft_core::network::allowed("the remote control server")?;
    let port = |name: &str, default: u16| -> Result<u16, String> {
        flag(args, name).map_or(Ok(default), |v| v.parse::<u16>().map_err(|_| format!("{name} takes a port number")))
    };
    let (http_port, osc_port) = (port("--port", 7700)?, port("--osc-port", 7701)?);
    let switch = |name: &str| args.iter().any(|a| a == name);
    let (lan, announce) = (switch("--lan"), switch("--announce"));
    let mut file = None;
    let mut rest = args.iter().skip(1);
    while let Some(a) = rest.next() {
        if a == "--lan" || a == "--announce" {
            continue;
        }
        if a.starts_with("--") {
            rest.next();
        } else if file.is_none() {
            file = Some(a.clone());
        }
    }
    let session = match file {
        Some(p) => Session::open(&roots.readable(Path::new(&p))?).map_err(|e| e.to_string())?,
        None => Session::new("Untitled"),
    };
    let out = flag(args, "--out").map(|o| roots.writable(Path::new(&o))).transpose()?;
    let title = session.document().title.clone();
    let mut server = weavecraft_mcp::server(session, roots);
    // loopback unless asked to take requests from other machines on the network
    let host = if lan { "0.0.0.0" } else { "127.0.0.1" };
    let http = std::net::TcpListener::bind((host, http_port)).map_err(|e| format!("cannot listen on port {http_port}: {e}"))?;
    let osc = std::net::UdpSocket::bind((host, osc_port)).map_err(|e| format!("cannot listen for OSC on port {osc_port}: {e}"))?;
    let _announced = if announce {
        let address = weavecraft_mcp::dnssd::local_address().filter(|_| lan).ok_or("--announce needs --lan and a network to announce on")?;
        let port = http.local_addr().map(|a| a.port()).unwrap_or(http_port);
        let a = weavecraft_mcp::dnssd::Announce { instance: format!("WeaveCraft {title}"), host: "weavecraft".into(), port, address };
        Some(weavecraft_mcp::dnssd::Responder::start(a)?)
    } else {
        None
    };
    let addr = |a: std::io::Result<std::net::SocketAddr>| a.map(|a| a.to_string()).unwrap_or_default();
    println!("{}", json!({"http": addr(http.local_addr()), "osc": addr(osc.local_addr())}));
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(f) = flag(args, "--stop-file").map(PathBuf::from) {
        let s = stop.clone();
        std::thread::spawn(move || {
            while !f.exists() {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            s.store(true, Ordering::Relaxed);
        });
    }
    weavecraft_mcp::remote::serve(&mut server, &http, Some(&osc), &stop).map_err(|e| e.to_string())?;
    if let Some(out) = out {
        server.tools().session.save(Some(out.as_path())).map_err(|e| e.to_string())?;
    }
    Ok(0)
}

/// `projector`: one PJLink request.
fn projector(args: &[String]) -> Result<u8, String> {
    use weavecraft_nodes::proto::pjlink;
    let host = args.get(1).ok_or(USAGE)?;
    let addr = weavecraft_nodes::proto::parse_addr(host, pjlink::PORT).ok_or_else(|| format!("`{host}` is not an address"))?;
    let words: Vec<&str> = args.iter().skip(2).map(String::as_str).collect();
    let (cmd, param) = match words.as_slice() {
        ["power", "on"] => ("POWR", "1".to_string()),
        ["power", "off"] => ("POWR", "0".to_string()),
        ["power"] | ["power", "status"] | ["status"] => ("POWR", "?".to_string()),
        ["input", code] => ("INPT", (*code).to_string()),
        ["input"] => ("INPT", "?".to_string()),
        ["name"] => ("NAME", "?".to_string()),
        ["errors"] => ("ERST", "?".to_string()),
        _ => return Err(USAGE.to_string()),
    };
    let password = std::env::var("WEAVECRAFT_PJLINK_PASSWORD").ok();
    let answer = pjlink::request(addr, password.as_deref(), cmd, &param, std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    println!("{}", json!({"command": cmd, "answer": answer}));
    Ok(0)
}

/// `lens choose`: the lens model a set of point pairs supports best.
fn lens(args: &[String]) -> Result<u8, String> {
    let (Some("choose"), Some(file)) = (args.get(1).map(String::as_str), args.get(2)) else {
        return Err(USAGE.to_string());
    };
    let len = std::fs::metadata(file).map_err(|e| format!("{file}: {e}"))?.len();
    if len > 64 << 20 {
        return Err(format!("{file} is larger than 64 MB"));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let pairs: Vec<([f64; 2], [f64; 2])> = text
        .lines()
        .filter_map(|l| {
            let v: Vec<f64> = l.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map_while(|s| s.parse().ok()).collect();
            (v.len() >= 4).then(|| ([v[0], v[1]], [v[2], v[3]]))
        })
        .collect();
    let c = weavecraft_core::lens_auto::choose(&pairs).ok_or("need at least six readable point pairs (ideal x y, observed x y per line)")?;
    let lens = |l: &weavecraft_core::lens::Lens| json!({"model": weavecraft_core::lens::Model::NAMES[usize::from(l.model == weavecraft_core::lens::Model::Division)], "k1": l.k1, "k2": l.k2, "k3": l.k3, "p1": l.p1, "p2": l.p2});
    let all: Vec<_> = c.all.iter().map(|k| json!({"name": k.name, "rms": k.rms, "score": k.score, "lens": lens(&k.lens)})).collect();
    println!("{}", json!({"best": c.best.name, "lens": lens(&c.best.lens), "rms": c.best.rms, "pairs": pairs.len(), "candidates": all}));
    Ok(0)
}

/// `transcode`: every named movie to a Hap movie; reports each and fails if any failed.
fn transcode(args: &[String]) -> Result<u8, String> {
    use weavecraft_nodes::movie::{HapKind, transcode_to_hap};
    let to = flag(args, "--to").ok_or("transcode needs --to hap|hap-alpha|hap-q|hap-q-alpha")?;
    let kind = HapKind::ALL.into_iter().find(|k| k.key() == to).ok_or_else(|| format!("`{to}` is not one of hap, hap-alpha, hap-q, hap-q-alpha"))?;
    let dir = flag(args, "--dir").map(PathBuf::from);
    let mut skip = false;
    let files: Vec<PathBuf> = args
        .iter()
        .filter(|a| {
            let take = !skip && !a.starts_with("--");
            skip = a.as_str() == "--to" || a.as_str() == "--dir";
            take
        })
        .map(PathBuf::from)
        .collect();
    if files.is_empty() {
        return Err("transcode needs at least one movie".into());
    }
    let mut failed = 0u8;
    for src in &files {
        let name = format!("{}.{}.mov", src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "movie".into()), kind.key());
        let dst = dir.as_ref().map_or_else(|| src.with_file_name(&name), |d| d.join(&name));
        match transcode_to_hap(src, &dst, kind, &mut |_, _| true) {
            Ok(n) => println!("{}", json!({"from": src.display().to_string(), "to": dst.display().to_string(), "frames": n})),
            Err(e) => {
                eprintln!("weavecraft-cli: {}: {e}", src.display());
                failed = 1;
            }
        }
    }
    Ok(failed)
}
