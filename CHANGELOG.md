# Changelog

All notable changes to WeaveCraft. Versions follow [Semantic Versioning](https://semver.org/);
while the major version is 0, any minor release may change the document format or the CLI.
`docs/progress.d/` holds the per-change record this file is drawn from.

## [0.1.0] - 2026-12-05

The first release: a preview. Much works; some features are partial and some are missing. The
[user guide](docs/user-guide.md) states each limit where it applies, and
[docs/target-app-parity.md](docs/target-app-parity.md) counts, feature by feature, what is done,
partial and missing.

### Engine and documents

- One real-time node engine shared by five workspaces (Live, Spectral, Track, Foley, Splat): a
  node registry in every family (audio, effects, control, events, MIDI, texture, geometry,
  spectral, track, physics, Foley, data, splat and AI), with every shared Craft audio effect as a
  node.
- A deterministic multi-rate scheduler with audio, control, physics, render and AI clocks and
  bounded queues between them; per-node cook times, a block-time monitor, output probes and
  per-node problem marks.
- `.weave` documents (JSON, bounded and sanitised on every read, saved atomically) edited through
  commands with undo and redo; text parameters (prompts, labels) as undoable commands.
- Document extras as commands: macros, bookmarks, snapshots with a 2D morph pad, favourites and
  media. Seven templates: Step Synth, Audio-Reactive Visuals, Bouncing Ball, Splat Orbit, Tracked
  Pitch, Camera Solve and Spectral Clean-up.
- Renders carry the graph that made them (PNG and WAV) and open again; project packages with
  their media.

### The app

- The suite look (craft.artcraft theme, dark and light), a docking shell and a workspace switcher
  (Ctrl+1–5); the node editor with zoom, fit, minimap, bookmarks, hidden wires, a searchable
  library with favourites, an inspector, probes with a value console, per-node error marks, the
  cost monitor, the dashboard of macros and the morph pad.
- Accessibility: every control has a role and a name, and the shell works from the keyboard.

### Live input

- A real-time audio host: output and input devices, channels and buffer size in the Devices pane,
  with latency, dropouts, overruns, late blocks, load and level meters; the Live Audio In node.
- Cameras (webcams and USB cameras on Video4Linux, Media Foundation and AVFoundation) and the
  Live Camera In node.
- A device manager: hot-plugged devices appear, and when a device goes away the graph keeps
  running and the device reopens when it is back.

### Spectral

- A recording spectrogram (linear, log, ERB, mel and MIDI scales) and a loudness meter (EBU R128,
  ATSC A/85, streaming and podcast targets).
- Edit modules (gain, loudness normalise, silence and breath shortening) on selections with
  preview, bypass, listening to what is removed, undo and presets; a Delta node.
- Note objects with pitch, drift, vibrato, formant, level, timing and sibilant edits, polyphonic
  notes, scales and MIDI export; stem separation, dialogue isolation, repair assistance and a
  transcript, on signal processing or on an installed AI model; an external-editor round trip
  (`weavecraft --edit FILE --at SECONDS`).
- AI Stem Separation (vocals, drums, bass, other) on the Burn engine. **Research use only**, as
  its weights' licence is unclear; 0.1.0 has no place in the app to accept a restricted licence,
  so it stays off and the song preset uses signal processing.

### Track

- Pyramidal point tracking through occlusion, planar and mesh-warp tracking, live tracking on any
  texture within a frame budget, and a Face Tracker.
- Camera, object and witness solves with bundle adjustment and survey constraints, lens-aware
  export, stabilising and clean plates, mattes to shapes, head and articulated solves.
- The Track Error Browser, the Lens Distortion node with ST-map output, a camera sensor database,
  Tracking Prep, Carry Through Occlusion, the Marker Finder, Matte Layers with multi-layer EXR, and
  batch tracking with `weavecraft-cli track`.

### Foley

- Procedural and physically modelled sound models driven by physics contacts; batch variations to
  named, tagged files with sound-effect categories and WAV metadata.
- Foley by example: `weavecraft-cli foley match` ranks the models by how close they sound to a
  recording, and `foley fit` fits the closest one's parameters.

### Splat

- PLY, compressed PLY and SPZ splat files, read and written bounded and sanitised.
- A splat viewer with picking, box selection, hide, lock, split, duplicate, delete and transform
  with undo, measuring, and overlays; a GPU renderer with a stable radix sort and a sort-free
  transparency mode.
- 4D splat clips on a timeline with time-aware edits; streamed scenes with levels of detail.
- Photos or video to splats: structure from motion, then training on the graphics card, in the
  Capture panel and with `weavecraft-cli splat-train`.

### AI

- AI Depth, AI Select (promptable segmentation) and AI Image (diffusion) nodes on the Burn engine.
- A model catalogue in which every model names its family, licence and restrictions. No weights
  are bundled: a model downloads only when you ask, and its files are checked against pinned
  hashes. Models whose licence restricts use need a per-model acceptance, which 0.1.0 cannot yet
  record from the app, so they stay off. The Models Needed window and `weavecraft-cli models` list
  what a document needs.

### Command line and agents

- `weavecraft-cli`: `new`, `templates`, `nodes`, `info`, `render`, `run` (JSON-lines commands),
  `headless` (JSON status and exit codes), `extract`, `variations`, `package`, `unpackage`,
  `check-models`, `models`, `track`, `marker`, `devices`, `cameras`, `live`, `live-bench`,
  `foley`, `spectral`, `splat4d`, `splat-train` and `--version`.
- `weavecraft-cli mcp` serves the document to AI agents over MCP; it refuses to start without
  `--automation-read-root` and `--automation-write-root` and refuses file access outside them.

### Known limits

- Save writes only documents that already have a file (`weavecraft-cli new` makes one); closing
  does not ask about unsaved changes.
- Track works on graph-made pictures and live cameras; footage files cannot be loaded in the app.
- Spectral previews and rendered edits are not heard or written; the recording stops at two
  minutes.
- Trained splats are previewed, not saved; Splat View draws on the processor.
- No MIDI device I/O or OSC; the Perform pane is a placeholder; panel arrangements are not kept
  between launches.
- `spectral transcript` needs a speech model the catalogue does not have yet.

### Packaging

- Packages for Linux (AppImage, deb, rpm, Flatpak, tar.gz), Windows (MSI and portable zip), macOS
  (universal dmg and a CLI zip) and FreeBSD, and a draft app icon. The Windows and macOS builds
  are unsigned.

[0.1.0]: https://github.com/XmYx/WeaveCraft/releases/tag/v0.1.0
