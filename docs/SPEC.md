# WeaveCraft specification

> **Last updated:** 2026-12-04 · **Change:** minor (engine core, first pass) · **Stage:** phase 2 (engine core)

WeaveCraft is a clean-room Rust app in the Craft suite: **one real-time, multi-rate node engine
and five workspaces on it** — Live, Spectral, Track, Foley and Splat. This file says what the app
is and how it is built; [ROADMAP.md](ROADMAP.md) says in what order, and
[target-app-parity.md](target-app-parity.md) counts how far it has come. The source design is the
"PulseCraft — real-time media engine" doc (PulseCraft was the working name).

Status words used below: **built** (in the tree and tested), **phase N** (planned for that roadmap
phase), **open** (a decision still to make).

## Contents

1. Product and name
2. Engine model: clocks and crossings
3. Document format
4. Commands and undo
5. Workspaces and node families
6. Architecture: crates and layers
7. Layer rules
8. AI and model policy
9. Plugin hosting
10. UI
11. Agents, CLI and automation
12. Quality, safety and performance budgets

## 1. Product and name

- **One app, one document.** The five workspaces are views over one document: the same graph,
  timeline, transport and undo history. A node made in one workspace can be used in any other,
  which is the point of building them together.
- **Two flows prove it early:**
  - *Track → Splat → Live*: a filmed shot is solved in Track, trained into splats from the solved
    cameras, and projection-mapped live.
  - *Live → Foley → Spectral*: a physics event drives a Foley model, whose sound is cleaned and
    placed in Spectral.
- **Name.** The user chose *WeaveCraft* from the design doc's candidates ("weaving audio, video, AI
  and geometry into one graph"). **Known clash:** Cornell's 2020 3D-weaving research tool is also
  called Weavecraft. It is an academic tool in another field; the name is kept by decision, and a formal
  trademark search is still due before any release (AGENTS.md §3).

## 2. Engine model: clocks and crossings

The engine is a typed graph in which every node declares the clock it runs on. A scheduler runs
each clock on its own thread and moves values between clocks through buffered, typed crossings.

### 2.1 Clocks (built: `weavecraft_core::Clock`)

| Clock | Rate | Thread | Typical nodes |
|---|---|---|---|
| Audio | document sample rate (8–384 kHz; default 48 kHz), in blocks of 32–1024 samples | real-time audio callback | oscillators, filters, repair chains, Foley synths |
| Control | 1 kHz | control thread | LFOs, envelopes, MIDI and OSC handling, parameter smoothing |
| Physics | fixed 120 Hz | simulation thread | rigid bodies, contacts, particles feeding Foley |
| Render | display rate (default 60 fps) | render thread (wgpu) | shaders, compositing, splat rendering, outputs |
| AI | its own: results arrive when ready; AI nodes tick once per displayed frame and never wait | one worker thread per model (`weavecraft-ai`) | diffusion, segmentation, depth, separation |
| Event | none: runs when an input changes | caller's thread | file loaders, parameters, triggers |

### 2.2 Crossings (phase 2)

A wire between nodes on different clocks becomes a crossing whose behaviour depends on the kinds
and the direction:

| From → to | Crossing |
|---|---|
| Audio → Render | the latest complete block plus an FFT summary (bands, RMS, peak), double-buffered |
| Render → Audio | a lock-free single-producer, single-consumer ring buffer; the audio side never blocks |
| Control → Audio | per-block parameter ramps (linear by default; sample-accurate events for triggers) |
| Audio → Control | block summaries (RMS, peak, onset flags) at 1 kHz |
| Physics → anything | contact and state events, timestamped in transport ticks |
| AI → anything | timestamped frames, held until the next one arrives (sample-and-hold) |
| Event → anything | the new value, applied at the receiving clock's next tick |

Rules the scheduler keeps:

- The audio thread never allocates, locks, does I/O or waits on another clock. Graph changes
  reach it as a new compiled plan swapped in at a block boundary.
- Every crossing is bounded: a slow consumer drops the oldest data and counts it; nothing grows
  without limit.
- Each clock's sub-graph is compiled into a flat, topologically sorted plan; cycles are allowed
  only through an explicit one-tick delay node.
- Nodes recompute only when an input changes or their clock ticks. Heavy offline work
  (separation, solves, splat training) runs as craft-host background jobs and lands as cached
  assets that nodes read.

### 2.3 Time

One transport, counted in craft-time ticks (254,016,000,000 per second), so a sample, a frame and
a MIDI event share one exact timeline with rational frame rates and SMPTE. The transport also
carries tempo (BPM) and tempo-sync for Link-style clocks.

### 2.4 Data kinds (built: `weavecraft_core::DataKind`)

`audio`, `control`, `midi`, `texture`, `geometry`, `splat`, `events`, `track` (tracks, mattes,
cameras), `spectrum`, `data` (strings and tables) and `any`. An output feeds an input when the kinds
match or one side is `any`. An input takes one wire; an output feeds many.

## 3. Document format (built: `weavecraft-format`)

- One file, `.weave`: UTF-8 JSON, `{"format": "weavecraft", "version": 1, "document": {…}}`.
- Version 2 adds subgraphs: a node of type `graph.subgraph` carries `subgraph: {graph, inputs,
  outputs}`, its own graph and the ids of the `graph.inputs` and `graph.outputs` nodes inside it.
  Node ids are unique across the whole document. A document with no subgraph is still written as
  version 1. Reading refuses subgraphs nested more than `limits::MAX_SUBGRAPH_DEPTH` deep and an
  id used twice at any depth.
- `document` holds `title`, `transport` (`sample_rate`, `frame_rate`, `bpm`), `workspace` (the one
  last shown) and `graph` (`nodes` by id, `edges`, `next_id`). A node holds `id`, `kind`
  (`<family>.<name>`), `name`, `clock`, `inputs`, `outputs`, `params` (finite numbers by name),
  `texts` (text parameters such as prompts, by name; at most 64 of up to 16,384 characters each,
  control characters other than line breaks and tabs dropped; left out when empty) and `pos`.
- Beside the graph a document keeps **extras** (`weavecraft_graph::Extras`, omitted from the file when
  empty): dashboard macros (one 0..1 control driving many parameters), editor bookmarks, parameter
  snapshots with the 2D morph pad's four corners and point, favourite node types and media
  references (files, or folders of numbered pictures). Every part is bounded and sanitized like
  the graph.
- **Reading is hostile-input safe.** At most 256 MiB is read. Every node, wire and value goes
  through the same checks as an edit (`Document::sanitized`), and the bounds live in
  `weavecraft_core::limits`. Property tests feed random and mutated bytes.
- **Saving is atomic** (craft-atomic), so a failed save leaves the previous file whole.
- **Versioning.** A file newer than this build is refused with a message; older versions are
  upgraded on read. Once the format grows a second version, the craft-format version registry
  takes over.
- **Phase 2 and later:**
  - Media, models and caches move to a document bundle (craft-document-bundle over craft-zip), with
    the graph JSON as its main entry and large assets stored beside it.
  - Each workspace's panel layout is saved with the document.
  - Undo history is not saved.

## 4. Commands and undo (built: `weavecraft-engine`)

- **Every document change is a `Command`.** The GUI, `weavecraft-cli run` (JSON lines), scripts
  and MCP tools all apply the same commands to a `Session`. Each applied command is one undo step,
  labelled for Edit ▸ Undo and the History panel.
- **Phase-1 commands:**
  - `add_node` and `remove_node` (a removal takes its wires along, and undo puts them back);
  - `connect` and `disconnect`;
  - `set_param`, `set_text` and `move_node`;
  - `rename`, `set_transport` and `set_workspace`.
- **A refused command changes nothing.** Undo and redo are exact: tests walk every command back and
  forward again and compare whole documents. Node ids are never reused, so a redone `add_node` gets
  its old id and later steps that name it still apply.
- **History** holds 1,000 steps. The dirty flag follows the saved point through undo and redo.
- **Extras commands** (built): `set_macro`, `set_macro_value`, `remove_macro`, `add_bookmark`,
  `remove_bookmark`, `save_snapshot`, `recall_snapshot`, `remove_snapshot`, `set_morph_corner`,
  `set_morph_point`, `toggle_favourite`, `add_media` and `remove_media`. Moving a macro, recalling
  a snapshot or moving the morph point sets many parameters as one undo step; a macro or snapshot
  skips a node that has since been deleted.
- **Phase 2:**
  - grouped commands (one undo step for a gesture or a script);
  - parameter drags merged into one step;
  - live parameter changes from MIDI or OSC kept out of the history unless recorded.
- **Not undo steps:** switching workspaces in the UI, which is view state. The document stores
  which workspace was shown last only when a `set_workspace` command sets it.

## 5. Workspaces and node families

| Workspace | Main view | Its own panel | Core node families | Ties into the engine by |
|---|---|---|---|---|
| **Live** (the engine's home) | Graph (node editor) | Output | Audio, Video, Image, Geometry, Control (MIDI, OSC, DMX), AI, Events, Hardware, Simulation | being the engine's direct view: patch, perform, map outputs |
| **Spectral** | Spectrogram | Layers | spectrogram layers, note objects, separation, repair modules | notes and stems become graph sources; repair chains run live as Audio nodes |
| **Track** | Footage | Tracks | point and planar trackers, segmentation, camera solve, depth, clean plate | tracks, mattes and cameras feed Live and Splat as Control and Geometry streams |
| **Foley** | Sound Models | Variations | Material, Object, Interaction and Environment nodes; modal, friction and impact synths | physics events from Simulation nodes drive sounds; renders go to Spectral for clean-up |
| **Splat** | Splat View | Selection | splat layers, selection, crop, colour, relight, mesh ↔ splat | Track's solved cameras train splats; splats render as Geometry inside Live |

All five share the Browser, Inspector, History and Timeline panels. The Graph is the Live main
view and a bottom tab in the other four, so the graph is always one click away.

Node type ids are `<family>.<name>`, for example `audio.osc`, `spectral.gate`, `track.follow`,
`foley.impact` or `splat.crop`. A family is a Rust module of `weavecraft-nodes` that registers
its node types (`NodeDef`): ports, clock, parameters with ranges and choices, and a `Processor`
that the scheduler calls on the node's clock. A `NodeSpec` with an unknown `kind` still loads,
shows as a placeholder, keeps its parameters and does nothing (the runner reports it), so a file
from a newer build loses nothing.

### 5.1 Node families (built: `weavecraft-nodes`, 2026-12-04)

| Family | Clock | Node types |
|---|---|---|
| Audio | audio | oscillator, noise, gain, mixer, filter, echo, level follower, audio out |
| Effects | audio | every mono-usable craft-audio-dsp effect as `fx.<id>`: EQs, dynamics, delays, reverbs, modulation, pitch, and the restoration set (de-noise, de-hum, de-click, de-reverb, de-ess); restoration and pitch list under Spectral |
| Control | control | value, LFO (tempo-sync), envelope, map range, math, smooth, note to Hz |
| Events | control | metronome (tempo-synced), counter, random, eight-step sequencer |
| MIDI | control, audio | trigger to notes; eight-voice poly synth |
| Texture | render | solid, gradient, fractal noise, circle, blend (five modes), transform, levels and hue, feedback, scope, spectrum view, texture out |
| Geometry | render | grid, sphere, 3D transform, noise displace, point renderer |
| Splat | render | splat cloud, points to splats, transform (turns each Gaussian), crop box, floater removal, EWA renderer with depth sort |
| Spectral | audio | analyse (spectrum and centroid), spectral gate, spectral freeze, YIN pitch detect, delta (what a process removed) |
| Track | render | Harris features, template point tracker, track overlay; Auto Track (pyramidal KLT through occlusion), Plane Tracker (layered), Mesh Warp Tracker, Corner Pin, Camera Solve (background solve, overlay, dense depth, COLMAP model), Matte to Shapes, Prompted Cut-out, Stabilise, Clean Plate, Head Tracker, Face Tracker; every tracker runs within a frame budget at a working resolution and exposes control values, for live input |
| Physics | physics | bouncing ball with contact events, particle emitter |
| Foley | audio | modal impact (four materials), footsteps (four surfaces), wind, rain |
| Data | control | value to text |

Every processor is tested alone, and one test feeds every node type wrong-kind, NaN and extreme
inputs and parameters; nothing may panic and audio stays finite. Six templates
(`weavecraft_nodes::demos`) wire the families together and run end to end in the scheduler's
tests: a step synth, audio-reactive visuals, a bouncing ball striking metal, a splat orbit, a
tracked point playing pitch, and a spectral clean-up.

Texture, geometry and splat rendering is on the CPU in this pass so every node is testable
headless; the wgpu path (craft-gpu) replaces the pixel loops behind the same node types, and the
CPU splat renderer stays as the reference the GPU one must match.

**Algorithm sources** (clean room, from papers):

- **Spectral:** phase-vocoder and STFT analysis/resynthesis; pitch tracking (YIN, pYIN); NMF and
  learned separation, through models (§8).
- **Track:** KLT and pyramidal Lucas–Kanade tracking; homography-based planar tracking; bundle
  adjustment (Triggs et al.); lens models (Brown–Conrady, division model).
- **Splat:** 3D Gaussian Splatting (Kerbl et al. 2023) and its compression and 4D follow-ups.
- **Foley:** modal synthesis, physically based contact and friction models (published DSP
  literature).

## 6. Architecture: crates and layers

| Layer | Crate | Holds | Status |
|---|---|---|---|
| L0 | `weavecraft-core` | clocks, data kinds, workspaces, limits, name cleaning | built |
| L1 | `weavecraft-graph` | `Document`, `Graph`, `Node`, `Port`, `Edge`, `Transport`, checked edits | built |
| L2 | `weavecraft-format` | `.weave` read/write, bounded and atomic | built |
| L3 | `weavecraft-vision` | tracking, planar and mesh warps, camera model on the shared lens, bundle adjustment, camera solve, COLMAP text, depth, stabilise, roto shapes, head and chain solves (nalgebra) | built (first pass) |
| L2 | `weavecraft-ai` | model cards and licence checks, consent and downloads, lanes, timestamped frames, missing-model check ([models.md](models.md)) | built (first pass) |
| L2 | `weavecraft-ai-burn` | model architectures on Burn (wgpu, processor fallback); registered by the apps only | built (AI Depth) |
| L3 | `weavecraft-nodes` | node registry, values on wires, processors, templates | built (first families) |
| L4 | `weavecraft-sched` | per-clock plan compiler, runner, cross-clock queues, offline render | built (deterministic runner); clock threads with slice 3 |
| L4 | `weavecraft-media` | renders that carry their graph (PNG `iTXt`, WAV `wvcf` chunk), sound-effect names and metadata (UCS-shaped names, `LIST`/`INFO`, BWF `bext`), batch variations, project packages (craft-zip), the model check and the headless runner | built |
| L5 | `weavecraft-engine` | `Command`, `Session`, undo history | built (editing side) |
| L4 | `weavecraft-rt-io` | audio and MIDI devices (cpal and a lock-free ring); the named `unsafe`-containing dependency boundary (AGENTS.md §0, approved): device listing, output and input streams, the audio clock thread with plan swaps at block boundaries, paced clock threads, xrun counters; `cargo xtask layers` keeps cpal and rtrb inside it | built (audio; MIDI later) |
| L3 | `weavecraft-gpu` | texture pipeline and render clock on craft-gpu / wgpu | phase 2 |
| L6 | `weavecraft-mcp` | MCP tools over a `Session` (craft-mcp-server): document, describe, node types, add, set, connect, move, remove, apply, commands, templates, render, probe, profile, variations, package, check_models, open_file | built |
| L7 | `apps/weavecraft` | egui shell: theme, docking, workspaces; node editor, library, inspector, live preview | built (first editor) |
| L7 | `apps/weavecraft-cli` | headless: `new [--template]`, `info`, `run`, `nodes`, `templates`, `render`, `extract`, `variations`, `package`, `unpackage`, `check-models`, `headless`, `mcp` | built |
| — | `xtask` | `ci`, `layers`, `parity`, `assets`, `progress`, `licenses` | built |

### 6.1 craft-libs crates used

The pin is `storytold/craft-libs` rev `092a2c6b…`, egui fork rev `861d60a6…` and winit fork rev
`0dfcec0e…`, the same as ToonCraft. The XmYx fork of craft-libs is behind upstream and lacks the
theme, GPU and host crates, so upstream is pinned.

| Need | Crates | Status |
|---|---|---|
| Theme and tokens | craft-theme, craft-theme-store | used (`apps/weavecraft/src/theme.rs`) |
| Shell UI | craft-ui (docking, patterns), craft-behavior (dock model), craft-host, craft-window | used |
| Saving, language | craft-atomic, craft-i18n, craft-fonts-build | used |
| Agents | craft-mcp-server | used |
| Images | craft-image-codecs (screenshots now; image I/O later) | used |
| Settings, menus, keys, dialogs | craft-settings, craft-menu, craft-keymap, craft-dialogs, craft-quit | phase 2 |
| GPU | craft-gpu, craft-gpu-wgpu | phase 2 |
| Time | craft-time, craft-timeline (OTIO) | phase 2 |
| Audio | craft-audio-dsp (oscillators, biquads and every effect as a node), craft-audio (WAV export), craft-png (frames) | used |
| Audio, later | craft-audio decoders, craft-midi | phases 2–4 |
| Video and images | craft-media, craft-video, craft-frame, craft-exr, craft-dpx, craft-cms | phases 3–5 |
| 3D | craft-mesh, craft-usd, craft-materialx | phases 5–6 |
| AI | craft-ai-core (connections, jobs, consent) | phase 3 |
| Control | craft-control, craft-ipc | phase 2 |
| Repo gates | craft-xtask (the xtask moves onto its runner and layer policy once the layer table settles) | phase 2 |

**WeaveCraft owns** what craft-libs lacks:

- real-time audio and MIDI I/O;
- the graph runtime and scheduler;
- VST3, CLAP and ARA hosting;
- a Gaussian-splat format and renderer;
- point tracking and camera solving;
- model execution.

Reusable pieces, for example a `craft-splat` format crate or the clock-crossing queues, are
proposed back to craft-libs under house rule 16.

## 7. Layer rules

`cargo xtask layers` (built) checks, for every engine crate:

- it has no dependency on egui, eframe, egui-winit, winit, rfd, egui-wgpu or egui_glow;
- it depends only on WeaveCraft crates in the layers below it.

GPU work below the UI layer goes through craft-gpu (wgpu), never egui-wgpu. The node families
depend on core and graph only; the scheduler on the node families; neither knows the engine's
`Session` or the apps. The layer order is core → graph → format → vision → nodes → sched → engine →
mcp → apps.

## 8. AI and model policy

- **No weights in the repo or the installers.** A model is downloaded on demand, after the user's
  consent through craft-ai-core's consent ledger (one agreement per model), from a source pinned by
  URL and SHA-256, with craft-ai's resumable fetch.
- **Licences are checked per model** against the house-rules allowlist plus the model's own terms
  (for example research-only or non-commercial).
  - **Restricted weights (approved by the maintainer on 2026-12-04: restricted weight licences
    downloadable after per-model acceptance).** A model whose weight licence is outside the
    allowlist or restricts use (OpenRAIL, non-commercial, research-only, community or custom
    terms) is listed with a clear licence label, the licence link and its key restrictions. It
    downloads only after the user accepts that licence for that model in the app. The
    acceptance (model, licence and pinned revision, who, when) is kept in the app's settings
    (`model-licences.json`), never in documents; a changed licence or revision asks again.
  - Nothing accepts a licence on the user's behalf. The CLI and MCP may list restricted models
    but refuse to download one whose licence was not accepted in the app. Weights are never
    bundled or downloaded automatically. Gated weights (the host requires an account) are not
    offered. Our own code and dependencies stay on the allowlist. The model list lives in [models.md](models.md), one row per model with its
  licence, source and hash; a test keeps it in step with the compiled catalog.
- **Execution** (built: `weavecraft-ai`, `weavecraft-ai-burn`; the choice and its reasons are in
  [models.md](models.md)).
  - Local first: architectures written from their papers on Burn, on any graphics card through wgpu
    and on the processor when none answers, reading the publishers' `.safetensors` files by key.
  - Jobs run on one worker thread per model; a node submits and returns, a newer request replaces
    one still waiting, and each result is a frame stamped with its input's transport time. Offline
    renders wait for each result, so they are complete.
  - Optional CUDA or ROCm providers through craft-gpu-providers for training-heavy jobs (splats,
    separation).
  - A local ComfyUI server can serve diffusion nodes through craft-ai's ComfyUI provider when the
    user points WeaveCraft at one.
  - No hosted provider is called without the user's explicit connection.
- **No silent substitution.**
  - A role (`image.generate`, `audio.separate`, `video.segment`, `video.depth`) names its model in
    the node.
  - A missing model is an error state on the node, never a quiet fallback.
- **Labels.** AI features are called "AI …" and never carry vendor or model names as labels.

## 9. Plugin hosting (phase 8, after the P1 pass)

- **VST3** (MIT since 3.8) and **CLAP** (MIT) instruments and effects run as Audio-clock nodes:
  - out of process by default, with a crash in a plugin reported on its node, not in the app;
  - in process only for plugins the user marks trusted.
- **ARA** (Apache-2.0) gives Spectral its DAW link in both directions:
  - WeaveCraft's Spectral editor runs as an ARA plugin inside DAWs (P2);
  - WeaveCraft hosts ARA plugins on its own audio.
- **Plugin scanning** runs in a separate process with a time limit per plugin. Results are cached.
- **Graph export to plugins, web pages or small devices** (a P2 parity row) comes after hosting
  and reuses the per-clock plan compiler.

## 10. UI

- **Theme.**
  - The app starts from the suite selection: craft-theme-store reads the theme and mode the user
    chose in any ArtCraft app.
  - Behind it are WeaveCraft's defaults: `craft.artcraft`, dark (live and grading tools expect
    dark) and the Compact size.
  - Every colour comes from resolved tokens: surfaces, text, accent (the active workspace and the
    selection) and the categorical `data.series` for clock colours on ports and wires, moved to
    3:1 against the panel.
  - Screenshots and tests ignore the machine's selection and show the defaults.
- **Shell.**
  - A 32 px top bar: the app mark, the File, Edit, View and Workspace menus, the workspace
    switcher (Live · Spectral · Track · Foley · Splat; Ctrl+1–5; each segment a radio button for
    assistive technology), and Undo and Redo.
  - Below it, the craft-ui dock of the current workspace, then a status bar with the last message,
    the theme, the engine state, the transport and the saved state.
  - Each workspace keeps its own arrangement.
  - The main view is protected: it stays docked and open, and other panels may split it.
- **Node editor** (phase 2, ours):
  - ports typed and coloured by data kind and clock, and wires that show their rate;
  - live thumbnails and meters on nodes;
  - group nodes as reusable components;
  - a command search for creating nodes.
- **Canvases** (ours, GPU):
  - the spectrogram with zoomable note objects (phase 4);
  - the footage viewer with tracks, mattes and a 3D overlay (phase 5);
  - the splat viewport (phase 6);
  - the clip grid and output-mapping stage (phase 3).
- **Shared panels.**
  - The inspector is built from craft-ui sections.
  - The timeline runs on craft-time ticks.
  - The browser lists media, models and presets.
  - The shortcut editor comes from craft-keymap.
- **Accessibility.**
  - Every control is named for AccessKit and everything works from the keyboard.
  - Errors show in the status bar, never as a crash.
  - Kittest tests press keys and run with the accessibility check on.

## 11. Agents, CLI and automation

- **`weavecraft-cli`** (built):
  - `new <file> [--title]` creates a document;
  - `info <file>` prints its summary as JSON;
  - `run <file> <commands.jsonl> [--out]` applies commands, stops at the first refused one with
    its line number, and saves nothing then;
  - `mcp --automation-read-root R --automation-write-root W [file]` serves the MCP tools on
    stdio; it refuses to start without both folders, and every file tool (open, save, render,
    variations, package) refuses paths outside them, after resolving `..` and links (house rule 18).
  - `track <frames-dir> --out <dir>` tracks and solves a folder of frames and writes the
    cameras as a COLMAP text model (exit code 0 when the camera solved).
- **MCP** (built, stub): the `document`, `apply`, `undo`, `redo`, `history` and `save` tools over
  craft-mcp-server; edits go through the same commands and history as the GUI. Phase 2 adds:
  - node-family discovery;
  - transport control;
  - a render-to-PNG tool for the Render clock;
  - a running-graph session shared with an open window, through craft-control.
- **Scripting** (phase 3): Rhai, sandboxed as in ToonCraft, inside a Script node and as a console.

## 12. Quality, safety and performance budgets

- **Gates.** `cargo xtask ci` runs fmt, clippy `-D warnings`, tests, layers, assets, progress
  fragments, the parity table and licences.
- **Never crash and clean room** as in AGENTS.md §0 and §2.
- **Phase-2 budgets** are measured and recorded in `docs/performance.md`, never claimed:
  - Audio: no xrun in 30 minutes at a 128-sample block at 48 kHz, with the render and control
    clocks loaded. The phase-2 gate is a 48 kHz synth, a 60 fps shader and a 1 kHz LFO in one
    graph.
  - UI: 60 fps for an idle shell and 30 fps or better with a 500-node graph shown.
  - Load: a 10,000-node document opens in under 1 s.
