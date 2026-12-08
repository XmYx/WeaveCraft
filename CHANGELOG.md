# Changelog

All notable changes to WeaveCraft. Versions follow [Semantic Versioning](https://semver.org/);
while the major version is 0, any minor release may change the document format or the CLI.
`docs/progress.d/` holds the per-change record this file is drawn from.

## [0.3.0] - 2026-12-08

Two parity passes and a second usability pass. Most rows of the feature map are now done end to
end in the running app. Still a preview: the [user guide](docs/user-guide.md) states each limit
where it applies. Of the 185 rows in [docs/target-app-parity.md](docs/target-app-parity.md),
163 are done, 16 partial and 6 missing (28 / 123 / 26 in 0.2.0).

### The app

- Subgraphs: Collapse to Subgraph (Ctrl+E) moves a selection into a node of its own, opened by a
  double click, with its exposed inputs and outputs. Components are subgraphs saved with their
  panel and inserted from a package palette.
- The node editor: a selection box, node resizing, align and distribute, groups, node renaming,
  node types dragged in from the Browser and Command Search, a wire dropped on empty space to
  add a fitting node, an icon for every node type, and live viewers under the nodes (V).
- Every action has a shortcut that listens in its scope, and the shortcut editor in the F1
  overlay changes and saves them.
- Every path field has a Browse… button with the system's file panel. Panel layouts are kept
  between launches. The timeline seeks.
- Saving a document also keeps the Spectral recording and its layers, the Notes clip with its
  edits and the splat scene beside it, and Package Project carries them; a Splat File node brings
  a scene into the graph.
- File ▸ AI Models… lists every model, accepts or withdraws a restricted licence and downloads one
  model at a time.
- Perform controls come as fader, knob, button, toggle or XY pad.
- Hands mode: control the app with your hands in front of a camera, with AI Hand Tracking
  downloaded on consent; the cursor follows the hand in every pose.
- The status bar slides a message too long for it.

### Live

- Generators: Shape (circle, rectangle, ring, polygon, star), gradients and patterns, five kinds of
  noise, Particles with emitter shapes, forces and bursts, Text in the suite's fonts, Test Card and
  Test Signal, LFOs with random and sample-and-hold waves, and audio generators (Synth Voice and
  more).
- An operator library: texture operators (Curves, Blur and more), value and event operators,
  audio operators (Pan, Audio Math, Crossfade and more), point attributes with GPU point operators,
  an Audio Expression that keeps state, and a Shader node running typed WGSL on the graphics card.
- Performing: clip transitions, follow actions and cue points; a Cue List with timed snapshot
  recalls; parameter modes (constant, expression, channel) and a Channels panel; a Clip Grid
  with a live tempo that follows and sends MIDI clock and is shared between machines.
- Edits while playing are swapped in between audio blocks, so the sound never stops.
- Outputs and projection mapping: up to 16 outputs, each a slice of the picture with a corner pin
  or mesh warp and soft edges. A Fulldome Master node and output channel routing up to 64
  channels.
- Recording and rendering to picture sequences and movies; network video out (Video Stream Out)
  and in (Video Stream In).
- Control: OSC learn, a Remote panel that serves the document to a browser, a control app and
  OSC, with discovery on the network; machine sync; Pixel Map Out over many universes; DMX to USB
  widgets; Laser Out over the ILDA Digital Network.
- Scene File reads glTF, FBX, Alembic and USD; colour goes through OpenColorIO configs.
- Live audio input and low-latency processing of any audio node chain.
- AI Image Server asks an image server you run for text-prompted pictures; AI Cloud Image and AI
  Cloud Text share one endpoint and key, behind the switch that turns off all network access.
- Agents: with Agent tools on in the Remote panel, an MCP client edits the open window's document
  over HTTP or a WebSocket, with file tools held to the folders set there.
- Dataflow debugging: watchpoints saved with the document, and only what is seen is evaluated.

### Spectral

- Spectral layers: regions drawn by box, lasso, brush, a followed note with its overtones, or
  onsets, each edited on its own layer.
- The Notes pane: chords, scales and tunings, tempo, takes beside the clip, and words from a
  transcript.
- Wide files: up to 64 channels at up to 384 kHz.
- Batch repair over files and folders with a loudness target. Repair modules past fifty with a
  Repair Assistant, and Learned Rebuild, which rebuilds up to 8 s of missing sound from the clip
  itself.

### Track

- The solve in the app: refine, lens models and a starting field of view, markers in the solve,
  and Stabilise over the whole shot.
- 360° and stereo footage, witness cameras tied into the solve, and articulated objects.
- AI Motion (optical flow) and AI Face Tracking, downloaded on consent.
- Editing trackers on the footage; a footage browser that holds several clips.
- Export Shot: a COLMAP text model, a Blender script, FBX and Alembic cameras and points, a Maya
  ASCII camera and an After Effects script.

### Splat

- The Splat View on the graphics card draws whole scenes of up to 32M splats.
- Selection tools (box, lasso, polygon, brush, sphere, similar colour) and a data panel; objects
  renamed, merged and added; colour editing and cameras.
- Renders: a still, a 360° picture, a picture sequence or a movie.
- Exports for engines and the web, including binary glTF with Gaussian splats.
- 4D splat clips in the app, and a collider for Splat Dissolve.

### Foley

- Sound Library: every Foley model, voice rack presets and saved patches.
- New Foley models on the audio clock, variations for games with a manifest, movies in the Picture
  panel, render to markers, and curves drawn in a value range or read from BVH and glTF.
- Past 130 Foley modules.

### Fixes

- The FreeBSD build compiles again: MIDI ports are used only where the MIDI library has a backend.
- Port fields keep a port already set instead of snapping it into range.

## [0.2.0] - 2026-12-05

A usability pass over the whole app, the five largest limits of 0.1.0 closed, and many missing
features brought to working, partial form. Still a preview: the
[user guide](docs/user-guide.md) states each limit where it applies. Of the 177 rows in
[docs/target-app-parity.md](docs/target-app-parity.md), 28 are done, 123 partial and 26 missing
(22 / 66 / 89 in 0.1.0).

### The app

- A toolbar of icon buttons under the menu bar, context menus on nodes, the graph background and
  the views (right click, the Menu key or Shift+F10), Command Search (Ctrl+K) and a shortcut list
  (F1), all fed by one table of actions.
- The node editor: a node search that drops the node at the pointer, drag-to-wire with fitting
  inputs ringed, middle-drag panning, snapping, Frame Selected, Duplicate, Disconnect All Wires,
  and the live output as a backdrop behind the graph.
- The Output panel chooses fit, fill or actual pixels, the background, framing guides and picture
  facts; the output can go full screen on a chosen display.
- A Timeline panel: transport, time as time, bars or frames, tempo, and lanes of level, engine
  load and dropouts.
- The Perform panel of large controls saved with the document, Control App View (F11,
  `weavecraft --app`), a Learn panel (tips, example documents, node help), watchpoints with Step
  One Block, and a Curve Editor that turns a drawn gesture into a curve.
- File ▸ Save As (Ctrl+Shift+S), and a question before unsaved work would be lost on close, New,
  Open or a template.
- View ▸ Panels reopens a closed panel.

### Live

- MIDI devices: input and output ports in the Devices pane (saved with the document), MIDI In and
  MIDI Out nodes on the audio clock, MIDI time code out, and Link to MIDI controller on any
  parameter.
- OSC In and OSC Out, DMX Out over Art-Net and E1.31 with pixel mapping, Touch In (TUIO), linear
  time code written and read as audio, a WebSocket node, PJLink projector control, and remote
  control over HTTP and OSC (`weavecraft-cli serve`). One network switch turns every socket off.
- Parameter links and expressions (Expression and Audio Expression nodes), named channels with
  glides and presets, curves with imported curves and cues, Beat Looper, Crossfader, Colour LUT,
  Projection Warp, Panorama View, Stereo Split and Join, Clip Deck, glTF points and instances.
- Footage: the Movie File node plays ProRes and Motion JPEG movies; the Image Sequence node plays
  numbered pictures and develops camera raw frames.

### Spectral

- The recording, the selection, a module's preview (with Bypass, Listen to removed and Loop), a
  clip, its rendered note edits, the stem mix and single stems are played, with a playhead on the
  heard position, and exported to WAV.
- Batch chains, tempo maps, Cross Synthesis, search by words in subtitles, wide WAV files with
  markers, and four voice nodes: De-plosive, Mouth De-click, Breath Control and Creature Voice.

### Track

- The Track page is reworked: the footage zooms and pans, shows track numbers and trails, hides
  layers and picks a track; the Tracks panel lists layers, the solve and a sortable error list.
- Footage File ▸ Open Footage brings a movie or a picture sequence into the graph and wires it to
  the output and the trackers.
- Automatic lens model choice, a lens that follows zoom and focus, the solve as an animated USD
  camera, and camera import from a photogrammetry model.

### Splat

- The Capture panel and `splat-train --out` save trained splats (`.ply`, `.compressed.ply`,
  `.spz`) and open them in the Splat View; both take a movie file as well as a folder of photos.
- Histograms, range selection, colour adjustment and merging; dissolve and cross-dissolve
  effects; 360°, depth-of-field, motion-blur and frame-range renders.

### Foley and data

- A manifest for game audio tools beside exported variations, a run queue for offline renders
  (`weavecraft-cli queue`), 2D paths, records on Data wires, a three-way `.weave` merge, and the
  `weavecraft-runtime` crate for running a document inside another program.

### Known limits

- Dialogs take typed paths; there is no file browser. Panel arrangements are not kept between
  launches.
- Spectral playback and MIDI devices were checked by tests and a loopback port, not by ear or
  with a real instrument. Spectral playback uses the system's default output device.
- Movies in H.264, HEVC and other codecs are not read. Camera raw frames are developed plainly,
  with no tone curve or lens correction.
- No OSC learn, no MIDI clock and no system exclusive output. The FreeBSD build has no MIDI
  ports.
- Trained splats carry one colour per splat. The Splat View draws on the processor.
- AI Stem Separation still cannot be enabled: there is no place in the app to accept a restricted
  licence. `spectral transcript` needs a speech model the catalogue does not have.
- The Windows and macOS builds are unsigned.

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

[0.3.0]: https://github.com/XmYx/WeaveCraft/releases/tag/v0.3.0
[0.2.0]: https://github.com/XmYx/WeaveCraft/releases/tag/v0.2.0
[0.1.0]: https://github.com/XmYx/WeaveCraft/releases/tag/v0.1.0
