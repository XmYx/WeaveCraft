//! WeaveCraft desktop app: one real-time node engine, five workspaces.
//!
//! Usage: `weavecraft [--screenshot <file.png>] [--light] [--theme ID] [--workspace ID] [--template ID] [--play] [--backdrop] [file.weave]`;
//! `--help` prints the options.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]
#![forbid(unsafe_code)]

#[macro_use]
mod i18n;
mod actions;
mod ai_models;
mod app;
mod audio_io;
mod batch_ui;
mod bridge;
mod browse;
mod capture_panel;
mod channels;
mod clip;
mod clip_grid;
mod context_menu;
mod cue_list;
mod curve_editor;
mod debugger;
mod dialogs;
mod dock;
mod export_ui;
mod foley_panels;
#[cfg(test)]
mod foley_ui_tests;
mod footage;
mod footage_bin;
#[cfg(test)]
mod footage_bin_tests;
mod footage_handles;
mod framework;
#[cfg(test)]
mod gaps_tests;
#[cfg(test)]
mod generator_ui_tests;
mod gestures;
mod graph_edit;
#[cfg(test)]
mod graph_edit_tests;
mod graph_view;
mod hands;
mod hands_overlay;
mod hands_reader;
#[cfg(test)]
mod hands_tests;
mod keep;
mod keys;
#[cfg(test)]
mod keys_ui_tests;
mod learn;
mod library;
#[cfg(test)]
mod live_core_ui_tests;
mod live_panels;
#[cfg(test)]
mod live_ui_tests;
mod machine_sync;
mod marquee;
mod merge_ui;
mod network_ui;
mod node_search;
#[cfg(test)]
mod node_search_tests;
mod node_viewer;
mod notes_tools;
mod notes_view;
#[cfg(test)]
mod ops_ui_tests;
mod osc_learn;
mod output_window;
#[cfg(test)]
mod outputs_ui_tests;
mod palette;
mod panels;
mod param_modes;
#[cfg(test)]
mod parity_ui_tests;
mod path_editor;
mod perform;
mod poly_view;
mod radial;
mod remote_host;
#[cfg(test)]
mod render_ui_tests;
mod run_queue;
mod shortcut_overlay;
mod sound_library;
mod spectral;
mod spectral_ui;
#[cfg(test)]
mod spectral_ui_tests;
#[cfg(test)]
mod splat_ui_tests;
mod splat_view;
mod state;
mod stems_view;
mod store;
mod subgraph_ui;
#[cfg(test)]
mod subgraph_ui_tests;
mod tempo_sync;
mod theme;
mod timeline;
mod toolbar;
mod track_chain_ui;
mod track_curves;
mod track_errors;
mod track_export;
#[cfg(test)]
mod track_ui_tests;
mod tracks_view;
#[cfg(test)]
mod ui_pass_tests;
#[cfg(test)]
mod ui_tests;
mod view_options;
mod wide_ui;
mod words_ui;

use std::path::PathBuf;

/// Reverse-DNS app id: Linux `.desktop` file, hicolor icon name and Wayland app id.
pub const APP_ID: &str = "ai.storyteller.weavecraft";

const USAGE: &str = "usage: weavecraft [options] [file.weave]
  --screenshot <PNG>   render the window once to PNG and quit
  --light              light mode for this run
  --theme ID           suite theme for this run (craft.artcraft, craft.graphite, ...)
  --workspace ID       start in live, spectral, track, foley or splat
  --template ID        start from a template (synth, visuals, foley, splat, track, spectral)
  --play               start with the engine running
  --backdrop           start with the live output shown behind the node graph
  --app                open the document as a control app (its Perform controls and output)
  --panel ID           bring a panel to the front (perform, console, ...)
  --splat <FILE>       open a .ply, .compressed.ply, .spz or .glb scene in the Splat workspace
  --clip <FILE>        open an audio file as the Spectral workspace's clip
  --edit <FILE>        open an audio file in the Spectral workspace (for a host)
  --at <SECONDS>       where to open it (with --edit)
  --notify <ADDR>      tell a host on this loopback address (127.0.0.1:PORT) when the file is up and when the result is sent back
  --result <FILE>      where Send Back writes the result (beside the file when not given)
  --version            print the version and quit
  --help               this text
";

/// What the command line asked for.
#[derive(Clone, Debug, Default)]
pub struct Cli {
    pub file: Option<PathBuf>,
    pub screenshot: Option<PathBuf>,
    pub light: bool,
    pub theme: Option<String>,
    pub workspace: Option<weavecraft_core::Workspace>,
    /// Start from this template instead of an empty document.
    pub template: Option<String>,
    /// Start with the engine running.
    pub play: bool,
    /// Start with the output backdrop on in the node editor.
    pub backdrop: bool,
    /// Open the document as a control app.
    pub app: bool,
    /// A panel to bring to the front.
    pub panel: Option<dock::Pane>,
    /// A splat scene to open in the Splat workspace.
    pub splat: Option<PathBuf>,
    /// An audio file for the Spectral workspace.
    pub clip: Option<PathBuf>,
    /// Open this audio file for a host (`--edit`).
    pub edit: Option<bridge::Request>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Option<Cli>, String> {
    let mut cli = Cli::default();
    let mut it = args;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => return Ok(None),
            "--screenshot" => cli.screenshot = Some(PathBuf::from(it.next().ok_or("--screenshot needs a file")?)),
            "--light" => cli.light = true,
            "--theme" => cli.theme = Some(it.next().ok_or("--theme needs a theme id")?.chars().take(64).collect()),
            "--workspace" => {
                let id = it.next().ok_or("--workspace needs an id")?;
                cli.workspace = Some(weavecraft_core::Workspace::from_id(&id).ok_or_else(|| format!("no workspace {id:?}"))?);
            }
            "--template" => cli.template = Some(it.next().ok_or("--template needs a template id")?.chars().take(64).collect()),
            "--play" => cli.play = true,
            "--backdrop" => cli.backdrop = true,
            "--app" => cli.app = true,
            "--panel" => {
                let id = it.next().ok_or("--panel needs a panel id")?;
                cli.panel = Some(dock::Pane::from_id(&id).ok_or_else(|| format!("no panel {id:?}"))?);
            }
            "--splat" => cli.splat = Some(PathBuf::from(it.next().ok_or("--splat needs a file")?)),
            "--clip" => cli.clip = Some(PathBuf::from(it.next().ok_or("--clip needs a file")?)),
            "--edit" => cli.edit = Some(bridge::Request { file: PathBuf::from(it.next().ok_or("--edit needs a file")?), ..Default::default() }),
            "--at" => {
                let at: f64 = it.next().ok_or("--at needs seconds")?.parse().map_err(|_| "--at needs a number of seconds")?;
                edit_of(&mut cli)?.at = if at.is_finite() { at.max(0.0) } else { 0.0 };
            }
            "--notify" => edit_of(&mut cli)?.notify = Some(it.next().ok_or("--notify needs an address")?.chars().take(64).collect()),
            "--result" => edit_of(&mut cli)?.result = Some(PathBuf::from(it.next().ok_or("--result needs a file")?)),
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => cli.file = Some(PathBuf::from(a)),
        }
    }
    Ok(Some(cli))
}

/// The `--edit` request an option belongs to.
fn edit_of(cli: &mut Cli) -> Result<&mut bridge::Request, String> {
    cli.edit.as_mut().ok_or_else(|| "--at, --notify and --result come after --edit <file>".to_string())
}

fn main() -> eframe::Result {
    // the one switch that turns off all network access
    weavecraft_core::network::from_env();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("weavecraft {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let cli = match parse(std::env::args().skip(1)) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            print!("{USAGE}");
            return Ok(());
        }
        Err(e) => {
            eprintln!("weavecraft: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    // Model engines and the model folder; AI nodes say what is missing when either is absent.
    let rt = weavecraft_ai::runtime();
    if let Err(e) = weavecraft_ai_burn::install(rt) {
        log::warn!("AI engines: {e}");
    }
    if let Some(dir) = weavecraft_ai::ModelStore::default_dir() {
        rt.set_store(weavecraft_ai::ModelStore::new(dir));
    }
    let size = if cli.screenshot.is_some() { [1600.0, 1000.0] } else { [1500.0, 940.0] };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("WeaveCraft").with_app_id(APP_ID).with_inner_size(size).with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("WeaveCraft", options, Box::new(move |cc| Ok(Box::new(app::WeaveApp::new(cc, cli)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> impl Iterator<Item = String> {
        s.iter().map(|a| a.to_string()).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn parses_the_options() {
        let cli = parse(args(&["--light", "--workspace", "splat", "--screenshot", "a.png", "x.weave"])).unwrap().unwrap();
        assert!(cli.light);
        assert_eq!(cli.workspace, Some(weavecraft_core::Workspace::Splat));
        assert_eq!(cli.file, Some(PathBuf::from("x.weave")));
        assert_eq!(parse(args(&["--splat", "a.spz"])).unwrap().unwrap().splat, Some(PathBuf::from("a.spz")));
        assert!(parse(args(&["--splat"])).is_err());
        assert!(parse(args(&["--workspace", "nope"])).is_err());
        assert!(parse(args(&["--bogus"])).is_err());
        assert!(parse(args(&["--help"])).unwrap().is_none());
        assert!(parse(args(&["--backdrop"])).unwrap().unwrap().backdrop);
        assert_eq!(parse(args(&["--panel", "Perform"])).unwrap().unwrap().panel, Some(dock::Pane::Perform));
        assert!(parse(args(&["--panel", "nowhere"])).is_err());
    }

    #[test]
    fn a_host_opens_a_file_at_a_position_with_a_socket_to_tell() {
        let cli = parse(args(&["--edit", "take.wav", "--at", "12.5", "--notify", "127.0.0.1:7777", "--result", "out.wav"])).unwrap().unwrap();
        let r = cli.edit.unwrap();
        assert_eq!((r.file, r.at, r.notify.as_deref(), r.result), (PathBuf::from("take.wav"), 12.5, Some("127.0.0.1:7777"), Some(PathBuf::from("out.wav"))));
        assert!(parse(args(&["--at", "3"])).is_err(), "--at needs a file first");
        assert!(parse(args(&["--edit", "a.wav", "--at", "soon"])).is_err());
        assert_eq!(parse(args(&["--edit", "a.wav", "--at", "-4"])).unwrap().unwrap().edit.unwrap().at, 0.0);
    }
}
