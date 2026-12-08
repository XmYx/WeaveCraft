<p align="center">
  <img src="assets/app-icon/weavecraft.svg" width="160" alt="WeaveCraft icon">
</p>

<h1 align="center">WeaveCraft</h1>

<p align="center"><b>One real-time node engine, five workspaces: Live, Spectral, Track, Foley and Splat.</b></p>

<p align="center">
WeaveCraft is an open-source app for sound and pictures, one of the Crafting Apps, written in pure
Rust. It weaves audio, video, tracking, AI and Gaussian splats into one node graph. Every node runs
on its own clock (audio, control, physics, render or AI), and every workspace edits the same
document, so a tracked shot, a cleaned-up sound and a live visual can feed one another. Every edit
is a command that the command line and AI agents can drive.
</p>

<p align="center">
  <img alt="Status: preview" src="https://img.shields.io/badge/status-preview-orange">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue">
  <img alt="Rust 1.95+" src="https://img.shields.io/badge/rust-1.95%2B-orange">
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows%20%7C%20FreeBSD-lightgrey">
</p>

![The Live workspace: an audio-reactive patch in the node editor, with the library, the inspector and the picture it makes](docs/images/weavecraft-live-dark.png)

[Install](#install) · [What it does](#what-it-does) · [Screenshots](#screenshots) ·
[Getting started](#getting-started) · [User guide](docs/user-guide.md) ·
[Command line and agents](#command-line-and-agents) · [Building](#building-from-source) ·
[Documents](#documents) · [License and credits](#license-and-credits)

## Install

Download the file for your system from the [latest release](../../releases/latest). Each release
lists its files with their SHA-256 sums in `SHA256SUMS.txt`.

| System | Files |
|---|---|
| Linux (x86_64, aarch64) | `.AppImage` (any distribution: make it executable and run it), `.deb`, `.rpm`, `.flatpak`, `.pkg.tar.zst` and a plain `.tar.gz` |
| Windows (x64, arm64) | `.msi` installer, or a portable `.zip` |
| macOS | A universal `.dmg` (Apple silicon and Intel): drag WeaveCraft to Applications. The command line is a separate `.zip` |
| FreeBSD (x86_64, aarch64) | `.tar.gz` |

A release's page lists the files it carries. **The Windows and macOS builds are unsigned**, so
the system warns the first time you open them:

- **Windows:** SmartScreen may say it protected your PC. Choose **More info**, then **Run anyway**.
- **macOS:** the app is ad-hoc signed and not notarized, so Gatekeeper refuses it at first.
  Right-click (or Control-click) WeaveCraft in Applications, choose **Open**, then **Open** again
  in the dialog. On macOS versions that show no Open button there, open System Settings ▸ Privacy
  & Security and click **Open Anyway**.

## What it does

The [user guide](docs/user-guide.md) covers each workspace in full. In short:

- **Live.** A node editor with a searchable library, an inspector, probes and per-node cost and
  error marks; a deterministic multi-rate scheduler (audio, control, physics, render and AI
  clocks); synths, sequencers, effects (every shared Craft audio effect), textures, shapes,
  feedback and data nodes; macros, a dashboard, snapshots with a 2D morph pad, bookmarks and
  favourites; live audio in and out and cameras, with a device manager that keeps the graph
  running when a device goes away.
- **Spectral.** A recording spectrogram with linear, log, ERB, mel and MIDI scales and a loudness
  meter (EBU R128, ATSC A/85, streaming and podcast targets); edit modules (gain, loudness,
  silence and breath shortening) on selections with preview and undo; note objects with pitch,
  timing, vibrato and formant edits; separation into stems, dialogue isolation, repair and a
  transcript, on signal processing or on an AI model once installed; a round trip with an
  external editor.
- **Track.** Point, planar and mesh-warp tracking through occlusion, live tracking on any texture
  and a Face Tracker; camera, object and witness solves with bundle adjustment, lens distortion
  with ST-map output, a camera sensor database, an error browser, the Marker Finder, matte layers
  with multi-layer EXR, and batch tracking from the command line.
- **Foley.** Procedural and physically modelled sound models driven by physics contacts, batch
  variations to named, tagged files, and Foley by example: match a recording to the closest model
  and fit its parameters.
- **Splat.** PLY, compressed PLY and SPZ splat scenes in a viewer with picking, selection, edits
  with undo and measuring; 4D splat clips on a timeline; photos or video to splats in the app,
  posed by structure from motion and trained on the graphics card; streamed scenes with levels of
  detail.
- **AI, with consent.** AI Depth, AI Select (promptable segmentation) and AI Image (diffusion)
  nodes run locally on the Burn engine. No weights are bundled: a model downloads only when you
  ask, and its files are checked against pinned hashes. AI Stem Separation is built in: its weights
  are for research use only, so it runs only after you accept its licence in File ▸ AI Models…;
  until then the song stems use signal processing.

0.3.0 is a preview: some features are partial and some are missing. The user guide states each
limit where it applies; the largest ones:

- Footage is read from picture sequences, camera raw files, and ProRes or Motion JPEG movies;
  H.264, HEVC and other movie codecs are not read yet.
- Sound playback in the Spectral workspace and MIDI devices were checked by tests and a loopback
  port, not by ear or with a real instrument. Spectral playback uses the system's default output.
- Trained splats are saved with one colour per splat; view-dependent colour is not learned.
- There is no system exclusive output.
- Hosting VST3 and CLAP effects, running as a plugin inside other audio editors, and exporting a
  patch as a plugin or a small runtime for games all need native plugin interfaces that the app's
  no-`unsafe` rule keeps out, so they are missing or partial.

### What works now

Counted by `cargo xtask parity` over the feature map in
[docs/target-app-parity.md](docs/target-app-parity.md) (done counts 1, partial ½):

| | 0.1.0 | 0.2.0 | 0.3.0 |
|---|---|---|---|
| Feature rows in the map | 177 | 177 | 185 |
| Done / partial / missing | 22 / 66 / 89 | 28 / 123 / 26 | 163 / 16 / 6 |
| **Row parity** | **31.1 %** | **50.6 %** | **92.4 %** |
| **Weighted parity** (area weights × size-weighted rows) | **28.7 %** | **45.1 %** | **90.4 %** |

In 0.3.0, by workspace:

| Workspace | Rows | Done | Partial | Missing | Row parity |
|---|---|---|---|---|---|
| Live | 80 | 63 | 14 | 3 | 88 % |
| Spectral | 30 | 29 | 0 | 1 | 97 % |
| Track | 27 | 27 | 0 | 0 | 100 % |
| Splat | 31 | 29 | 0 | 2 | 94 % |
| Foley | 17 | 15 | 2 | 0 | 94 % |

## Screenshots

Each workspace with its demo template, in the dark and light suite themes. The last row is the
Live workspace with the AI nodes added: on a machine without their models, the Models Needed
window asks before anything downloads.

| | Dark | Light |
|---|---|---|
| **Live** | ![Live, dark](docs/images/weavecraft-live-dark.png) | ![Live, light](docs/images/weavecraft-live-light.png) |
| **Foley** | ![Foley, dark](docs/images/weavecraft-foley-dark.png) | ![Foley, light](docs/images/weavecraft-foley-light.png) |
| **Spectral** | ![Spectral, dark](docs/images/weavecraft-spectral-dark.png) | ![Spectral, light](docs/images/weavecraft-spectral-light.png) |
| **Track** | ![Track, dark](docs/images/weavecraft-track-dark.png) | ![Track, light](docs/images/weavecraft-track-light.png) |
| **Splat** | ![Splat, dark](docs/images/weavecraft-splat-dark.png) | ![Splat, light](docs/images/weavecraft-splat-light.png) |
| **AI nodes** (in Live, with the Models Needed window) | ![AI nodes, dark](docs/images/weavecraft-ai-dark.png) | ![AI nodes, light](docs/images/weavecraft-ai-light.png) |

## Getting started

Open the app, pick a workspace with Ctrl+1 to Ctrl+5 (Live, Spectral, Track, Foley, Splat), and
start from a template:

```
weavecraft --template visuals --play          # an audio-reactive patch, playing
weavecraft --workspace spectral --template spectral --play
weavecraft --template solve                   # a camera solve in the Track workspace
weavecraft --splat scene.ply                  # open a splat scene
```

Templates: `synth`, `visuals`, `foley`, `splat`, `track`, `solve` and `spectral`
(`weavecraft-cli templates` lists them).

## Command line and agents

`weavecraft-cli` does without a window what the app does:

```
weavecraft-cli new set.weave --template visuals          # a document from a template
weavecraft-cli info set.weave                            # what is in it
weavecraft-cli render set.weave --seconds 4 --wav out.wav --png out.png
weavecraft-cli run set.weave edits.jsonl --out set.weave # apply JSON-lines commands
weavecraft-cli headless set.weave --seconds 60 --strict  # run it with JSON status and exit codes
weavecraft-cli models set.weave                          # the AI models a document needs
weavecraft-cli devices                                   # audio devices; `cameras` lists cameras
weavecraft-cli live set.weave --seconds 30               # play it on the sound card
```

`weavecraft-cli --help` lists every command, among them `track`, `spectral`, `foley`, `splat4d`
and `splat-train`.

For AI agents, `weavecraft-cli mcp --automation-read-root R --automation-write-root W [file.weave]`
serves the document over MCP on stdio: node discovery, editing, probing, profiling, rendering and
saving. It refuses to start without both roots, and its file tools refuse any path outside them.

## Building from source

```
cargo run -p weavecraft                     # the app
cargo run -p weavecraft-cli -- --help       # the command line
cargo xtask ci                              # every gate: fmt, clippy, tests, layers, assets, parity, licences
```

Rust 1.95 or later. On Linux, the sound back-end needs ALSA's development files
(`libasound2-dev` or `alsa-lib-devel`). Set `CRAFT_FONTS_DIR` to a
[craft-fonts](https://github.com/storytold/craft-fonts) checkout for the suite's interface font.
`packaging/` builds the release packages for each system.

## Documents

- [docs/user-guide.md](docs/user-guide.md): every workspace, node family, the CLI, MCP, AI models
  and live input, with their limits.
- [docs/SPEC.md](docs/SPEC.md): the engine model, the format, commands, workspaces, crates and UI.
- [docs/ROADMAP.md](docs/ROADMAP.md): phases, gates, milestones and risks.
- [docs/target-app-parity.md](docs/target-app-parity.md): the counted parity map.
- [docs/models.md](docs/models.md): the AI models and their licences.
- [CHANGELOG.md](CHANGELOG.md) and [AGENTS.md](AGENTS.md) (rules for agents and contributors).

## License and credits

MIT OR Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)); see
[NOTICE](NOTICE) and [ATTRIBUTION.md](ATTRIBUTION.md). AI model weights are not part of WeaveCraft:
each keeps its own licence, shown before it downloads.
