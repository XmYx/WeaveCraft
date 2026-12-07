# WeaveCraft vs its target apps: parity assessment

> **Last reviewed:** 2026-12-03 · **Last updated:** 2026-12-04 · **Change:** minor (v0.3: engine core, first pass) · **Target:** each area's leader as of December 2026 (below)

This is the only file in the repository that names the reference products (AGENTS.md §2). Every row
starts as **M** (missing): v0 is the map, not a claim. Rows come from the vendors' public feature
lists, manuals and reviews, written in our own words; nothing here comes from the products' code,
files or assets.

## Headline

<!-- parity:start -->
| | Value | Kind |
|---|---|---|
| In-scope feature rows | 177 | counted |
| Done / exceeds / partial / missing | 28 / 0 / 123 / 26 | counted |
| Out of scope (not in any denominator) | 0 | counted |
| **Row parity**, (D + X + ½·P) / rows | **50.6 %** | counted |
| **Weighted parity**, area weights × size-weighted rows | **45.1 %** | counted |
| Size-weighted parity over all rows, no area weights | 43.8 % | counted |

| Area | Weight | Rows | D | X | P | M | Out | Row parity | Effort parity |
|---|---|---|---|---|---|---|---|---|---|
| Live | 30 (30 %) | 72 | 9 | 0 | 44 | 19 | 0 | 43 % | 35 % |
| Spectral | 25 (25 %) | 30 | 8 | 0 | 19 | 3 | 0 | 58 % | 46 % |
| Track | 20 (20 %) | 27 | 1 | 0 | 25 | 1 | 0 | 50 % | 50 % |
| Splat | 15 (15 %) | 31 | 7 | 0 | 22 | 2 | 0 | 58 % | 54 % |
| Foley | 10 (10 %) | 17 | 3 | 0 | 13 | 1 | 0 | 56 % | 51 % |
<!-- parity:end -->

Scored by `cargo xtask parity` (`--write` refreshes the block above). Status: `D` done, `X`
exceeds (both count 1), `P` partial (½), `M` missing (0), `O` out of scope (left out of every
denominator; the notes give the reason). Size is the effort to reach parity on the row: `S` = 1,
`M` = 2, `L` = 4, `XL` = 8. Weighted parity averages the areas' size-weighted parity with the
area weights. Priority (in the notes): **P0** needed for a first usable release, **P1** needed for
parity, **P2** beyond parity.

## Target and how it was measured

| Code | Product (version checked) | Area |
|---|---|---|
| TD | TouchDesigner 2025 (build 2025.33500, checked 2026-12-04) | Live |
| MAX | Max 9.2 with RNBO | Live |
| RES | Resolume Arena 7.29 | Live |
| VV | vvvv gamma 7.4 | Live |
| CUI | ComfyUI 0.47.1 | Live (AI nodes) |
| MEL | Melodyne 5 Studio | Spectral |
| SL | SpectraLayers Pro 13 | Spectral |
| RX | iZotope RX 12 Advanced | Spectral |
| SA | VocAlign 7 Pro / Revoice Pro 5 | Spectral |
| MO | Mocha Pro 2026 | Track |
| SE | SynthEyes 2027 | Track |
| PF | PFTrack 26.11 | Track (high end) |
| 3DE | 3DEqualizer4 R8 | Track (high end) |
| SS | SuperSplat Editor 3.10.1 (web; 2.32.5 observed running on 2026-12-04) | Splat |
| PS | Postshot 1.x | Splat |
| SPT | Splattic Public Beta 4.1.0 (browser 4D-splat editor; found 2026-12-04, see docs/ROADMAP.md) | Splat (4D) |
| GS | GameSynth | Foley |

Rows are measured by running WeaveCraft, never by reading its code alone: a row turns **D** only
when the feature is reachable in the running app and works end to end; headless-only or partial
features are **P** with a note. Which target apps can be run on the team's machines to observe
behaviour is recorded in docs/ROADMAP.md §"Observation plan".

## Live

Weight: 30

The engine's home: patch, perform and map outputs.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Operator families for audio, image, geometry, control and data, with live viewers on every node | TD, MAX | P | XL | P0; P: first families in every data kind run in the app; values show in the inspector and the output preview, not yet a viewer on every node (2026-12-04) |
| GPU point and geometry operators with custom attributes | TD, MAX | M | L | P1 |
| Per-sample audio DSP authored inside a node | MAX | P | L | P1; P: the Audio Expression node runs a typed expression once per sample (input, its own last output for feedback, time, sample rate, two control inputs), compiled once and allocation-free on the audio clock; no state beyond one sample of feedback and no code editor yet (2026-12-05) |
| Clip grid, layers, blend modes, BPM and Link-style tempo sync | RES | P | L | P0; P: the Clip Deck node holds four clips on a layer and starts a launched one on the next beat or bar at the document's tempo, fading in over set beats; decks stacked through Blend are layers with blend modes; no clip grid pane and no tempo sync with other programs (2026-12-05) |
| Projection mapping: slices, warps, soft-edge blending, multiple outputs | RES | P | L | P1; P: the Projection Warp node takes a slice of a texture, pins its four corners with a perspective warp and fades its edges with a blend curve; one output per node, no mesh warp or output manager yet (2026-12-05) |
| Video I/O: network video, shared GPU textures, capture cards, SMPTE timecode | RES, TD | P | L | P1; P: only the timecode part: the Timecode Signal and Timecode Reader nodes write and read SMPTE linear time code as audio at 24, 25, 29.97 drop-frame and 30 frames a second; no network video, shared textures or capture cards (2026-12-05) |
| MIDI and OSC learn, DMX, Art-Net, sACN, lasers | TD, RES | P | L | P1; P: MIDI In and MIDI Out nodes on the ports picked in the Devices pane (saved with the document, on the audio clock when audio is on), and MIDI learn: Link to MIDI controller in a parameter's menu links it to the next knob moved, as one undo step; OSC In and OSC Out nodes and DMX Out over Art-Net and E1.31, each checked on a loopback socket; MIDI tested with synthetic messages and a loopback port, never a real instrument; no OSC learn, no lasers (2026-12-05) |
| Perform mode: custom control panels over a running graph | TD, MAX | D | M | P0; D: the Perform panel shows chosen parameters and macros as large faders over the running graph (drag is heard at once, release or key is one undo step; arrows, Page Up/Down, Home, End), added from Add Control or the Inspector's Add to Perform, reordered and removed from their menus, saved with the document through `add_perform_control`, `remove_perform_control` and `move_perform_control`; faders only, one panel per document (2026-12-05) |
| Diffusion, segmentation and depth nodes on local models | CUI, RES | P | L | P1; P: AI Depth, AI Select (clicks or tracked points to a soft mask and cut-out) and AI Image (diffusion from noise or repainting a texture) run on local models through the Burn engine, after a consented, hash-checked download; text-prompted diffusion through a local image server is next (2026-12-04) |
| Export a graph to a plugin, a web page or a small device | MAX | M | XL | P2 |
| Scripting inside the graph | TD, MAX | P | M | P1 (Rhai, as ToonCraft); P: an expression language of our own (maths, comparisons, functions, `if`) in the Expression node over four inputs, time, beat and tempo, and in parameter links; bad expressions mark the node and fall back; no statements, variables or loops yet (2026-12-05) |
| Agent control over MCP | RES | P | S | P0 (craft-mcp-server; phase-1 stub exists, not counted until it edits a running graph); P: typed tools to set, connect, move and remove, describe, probe, profile, variations, package, open_file and a command catalogue, over one undo history; control of an open window is next (2026-12-04) |
| Edit the graph while it runs, with no stop or recompile pause | VV, MAX | P | L | P0 (research row); P: edits recompile the plan and keep running nodes' state; the real-time thread comes with the audio host (2026-12-04) |
| Shader node with live-compiled WGSL and exposed uniforms | TD, VV | M | M | P1 (research row) |
| Audio analysis nodes: spectrum bands, onsets, envelope follower, beat | RES, TD | P | M | P0 (research row); P: level follower, spectrum and centroid; no onsets or beat yet (2026-12-04) |
| Cue lists and parameter timelines over a running graph | TD, RES | P | M | P1 (research row); P: the Curve node plays timed keys (linear, smooth or hold, looped or once) against the transport or a time input and fires a numbered cue as the playhead passes each key; its value drives any parameter by wire or link; no cue list panel yet (2026-12-05) |
| Fullscreen performance outputs on several displays | TD, RES | P | M | P0 (research row); P: View ▸ Output Window opens the live output in its own window and Full Screen Output fills a display chosen by number (borderless, through the windowing layer's monitor index); one output window, displays offered by number not name, no frame lock (2026-12-05) |
| Reusable components: group nodes into a module with its own panel | TD, MAX, VV | P | M | P1 (research row); P: subgraphs: any nodes collapse into a subgraph node with exposed inputs and outputs (wires that crossed the selection go through them), nest up to 16 deep, run on every clock as the nodes inside them, expand back, save and load, as one-undo-step commands shared by `weavecraft-cli run` and the MCP `apply` tool; no editor view of the inside, no own panel and no reuse as a library component yet (2026-12-07) |
| Parameter links: tie any parameter to the BPM, an LFO, an envelope or an audio band from the parameter itself | RES, MAX | P | M | P0 (UI capture, 2026-12-04); P: any parameter links to an LFO, the beat, an envelope struck every N beats, the output level, another node's control output or an expression, with depth or replace, as one-undo-step commands (`set_link`, `remove_link`) shared by `weavecraft-cli run` and the MCP `apply` tool, worked out by the scheduler before each tick; no per-band audio source and no link control on the parameter in the app yet (2026-12-05) |
| Presets with interpolation, and snapshots of a graph's parameter state | MAX, RES | P | M | P0 (UI capture, 2026-12-04); P: named snapshots of every parameter are saved and recalled from the Live panel and the `save_snapshot`/`recall_snapshot` commands, and the morph pad interpolates between up to four; no timed transitions between presets yet (2026-12-05) |
| Graph navigation: node search by category with favourites, minimap, bookmarks, fit view, hide wires | CUI, MAX | D | S | P0 (UI capture, 2026-12-04); D: the library searches by name, family and description and keeps starred favourites; the editor zooms, fits (F), shows a minimap, keeps named bookmarks and hides wires (2026-12-04) |
| Signal probes, a value console and per-node error marks while patching | MAX, CUI | D | S | P0 (UI capture, 2026-12-04); D: right-click an output to probe it; the Console lists every output's value with sparklines; nodes the engine cannot run wear a mark that names the problem (2026-12-04) |
| Missing-model check per document, with a one-step consented download | CUI | D | S | P0 (with craft-ai-core consent) (UI capture, 2026-12-04); D: opening a document that needs models lists each one with its size, licence and source, and downloads and checks the files through the model runtime only after the Download button, with cancel; the command line and agent tools report the same list and never download (2026-12-04) |
| A/B crossfader and clip transitions with transition effects | RES | P | M | P1 (UI capture, 2026-12-04); P: the Crossfader node fades texture A to B by a mix, two wipes, a dissolve, through black or an iris, with soft edges, its position on a control input; no clip deck yet (2026-12-05) |
| Clip follow actions (autopilot), cue points and a beat looper | RES | P | M | P1 (UI capture, 2026-12-04); P: the Beat Looper node records, plays and overdubs a loop a set number of beats long, locked to the transport, its mode switchable by a control; cue points from the Curve node; no clips, so no follow actions yet (2026-12-05) |
| Dashboard: a few macro controls, each driving many parameters | RES | D | S | P1 (UI capture, 2026-12-04); D: the Dashboard panel makes macros, adds parameters from the selected node, and moves them live with one undo step per gesture (2026-12-04) |
| Pixel mapping: LED grids and DMX fixtures fed from video slices | RES | P | L | P1 (UI capture, 2026-12-04); P: DMX Out samples a grid of up to 170 colour fixtures from a picture, row by row or snaking, in RGB, GRB or BGR order, into one universe; no fixture patch editor or several universes per node (2026-12-05) |
| Colour management: .cube LUTs and OpenColorIO | RES, TD | P | M | P1 (UI capture, 2026-12-04); P: the Colour LUT node grades through 1D and 3D .cube files (domain, trilinear, amount, picture or linear values) and marks a file it cannot read; no OpenColorIO configs (2026-12-05) |
| 3D scene import: glTF, FBX, USD and Alembic | TD | P | L | P1 (UI capture, 2026-12-04); P: the Scene File node reads glTF and GLB meshes' points and colours placed by the node hierarchy (embedded, beside-the-file or GLB buffers, refusing paths outside the scene's folder); no faces, materials or animation, and no FBX, USD or Alembic (2026-12-05) |
| Depth cameras, skeleton tracking and multitouch (TUIO) input | TD, VV | P | L | P1 (UI capture, 2026-12-04); P: Touch In reads TUIO 1.1 fingers and tagged objects as points and controls; no depth cameras or skeleton tracking (2026-12-05) |
| Multichannel wires and voice polyphony | MAX | P | L | P1 (UI capture, 2026-12-04); P: the Poly Synth plays up to eight voices at once with oldest-voice stealing; wires stay one channel (2026-12-05) |
| Host VST3 and CLAP effects on audio nodes | TD, RES | M | L | P1 (out of process, phase 8) (UI capture, 2026-12-04) |
| Remote control: OSCQuery parameter discovery and an HTTP API with a web remote | VV, RES | P | M | P1 (UI capture, 2026-12-04); P: `weavecraft-cli serve` describes every parameter and macro as an OSCQuery-style tree over HTTP and takes OSC `/node/<id>/<key>` and `/macro/<name>` on loopback, each one undo step; no web remote page and no discovery announcement (2026-12-05) |
| Offline render of a graph to files, faster or slower than real time | MAX | P | M | P1 (UI capture, 2026-12-04); P: CLI and MCP render to WAV and PNG; not yet from the app (2026-12-04) |
| Run queue: batch count, re-run on change, cancel, free model memory | CUI | P | M | P1 (UI capture, 2026-12-04); P: `weavecraft-cli queue` (`weavecraft_media::queue`) runs offline renders one after another with a batch count, cancels between audio blocks from a stop file, renders a document again when its file is saved, and lets the AI models go after each job; command line only, no queue panel in the app (2026-12-05) |
| App mode: publish a graph as a simple control app showing only its exposed inputs and outputs | CUI | P | M | P1 (UI capture, 2026-12-04); P: Control App View (F11, `set_app_mode`, `weavecraft --app`) shows only the document's Perform controls beside its output, with Play and Rewind, and is saved so the document opens that way; it is the same app window, not a separate exported program, and the exposed outputs are the one output picture (2026-12-05) |
| Network and hardware data: WebSocket, Redis, serial and microcontroller boards | VV | P | M | P2 (UI capture, 2026-12-04); P: the WebSocket node (RFC 6455 client on its own thread, plain `ws://`, loopback by default) sends its text and number inputs and gives the latest message and a number or JSON field from it; no `wss://`, Redis, serial or microcontroller boards (2026-12-05) |
| DAW link: sync and control with a DAW, and run patches as DAW devices | TD, MAX | M | L | P2 (UI capture, 2026-12-04) |
| VR headset and fulldome outputs | TD | M | L | P2 (UI capture, 2026-12-04) |
| Package manager and a component palette for shared modules | MAX, TD | M | M | P2 (UI capture, 2026-12-04) |
| Package a project with its media for another machine | TD | D | S | P2 (UI capture, 2026-12-04); D: File ▸ Package Project writes the zip; File ▸ Open File unpacks one (2026-12-04) |
| Built-in learning: a help browser with tutorial videos, example patches, per-node help and start-up tips | VV, TD, MAX | P | M | P1 (UI capture, 2026-12-04); P: the Learn panel has start-up tips, opens each template as an example document, and holds a searchable help page for every node type (what it does, ports and kinds, parameter ranges); the Inspector's Node Help opens the selected node's page; no tutorial videos ship, and the pages come from the node library rather than written guides (2026-12-05) |
| Define new data types by patching: records with properties and nested elements | VV | P | L | P2 (UI capture, 2026-12-04); P: Make Record builds JSON records with named properties and a nested record on a Data wire, Read Field reads any property by dotted path, bounded in size and depth; four properties a node, no type declarations (2026-12-05) |
| Per-node cook time and a frame-time monitor showing which nodes cost the most | TD | D | S | P0 (online research, 2026-12-04); D: the Monitor panel shows block load against the time budget, its history, the window's frame time and every node's cost and share; the inspector shows the node's own cost (2026-12-04) |
| Lazy pull evaluation: only nodes feeding a visible viewer or an output compute; unchanged results are cached and only changed branches re-run | TD, CUI | M | L | P0 (online research, 2026-12-04) |
| Parameter modes: a value can be a constant, an expression, an export from another node or a two-way bind | TD, MAX | P | M | P0 (online research, 2026-12-04); P: a parameter is its constant, or a replacing link to an expression or to another node's control output (an export), from the same link commands; no two-way bind and no mode switch in the inspector yet (2026-12-05) |
| Dataflow debugging: animate events along wires, step through them, set watchpoints on a wire | MAX, VV | P | M | P1 (online research, 2026-12-04); P: Stop at on a watched output in the Console stops the running engine when the value on its wires reaches a limit (or more, or less) and says where; Step One Block (F8) runs the stopped engine one audio block; wires do not animate values or events yet and watchpoints are not saved (2026-12-05) |
| Global named parameter channels with presets and timed transitions, bindable to UI, OSC and MIDI | VV | P | M | P1 (online research, 2026-12-04); P: named channels saved with the document, read by parameter links (`source: channel`), set with a glide in seconds and saved and recalled as presets by one-undo-step commands (`set_channel`, `save_channel_preset`, `recall_channel_preset`), and set over OSC by `serve` (`/channel/<name>`); no panel in the app and no MIDI binding (2026-12-05) |
| Outputs carry the graph that made them: dropping a rendered file back on the canvas restores that graph | CUI | D | S | P1 (online research, 2026-12-04); D: a rendered PNG or WAV dropped on the window, or opened from File, restores its graph as a new document (2026-12-04) |
| Text-based, merge-friendly document format with a merge helper for version control | VV | P | M | P1 (online research, 2026-12-04); P: `.weave` is indented JSON; `weavecraft-cli merge base ours theirs` merges node by node and wire by wire, renumbers nodes both sides added, names clashes and exits 1 on them, usable as a git merge driver; node order in the file is by id, not yet line-stable for every field (2026-12-05) |
| Run a document headless (no window) from the command line or as a service, for installs and CI | VV, CUI, GS | D | S | P1 (online research, 2026-12-04); D: `weavecraft-cli headless` runs a document with JSON status lines, a time limit or stop file, live reload, strict exit codes and files out; sound goes to files until the audio device lands (2026-12-04) |
| Remote graph building over HTTP or WebSocket: create, connect and delete nodes and stream progress, beside MCP | RES, CUI | P | M | P1 (online research, 2026-12-04); P: `weavecraft-cli serve` takes engine commands (`POST /command`), any MCP tool (`POST /tool/<name>`) and JSON-RPC (`POST /mcp`) over HTTP on the session's undo history; no WebSocket and no streamed progress (2026-12-05) |
| GPU-decoded intra-frame video codec with alpha for many simultaneous layers, plus a batch transcoder | RES | M | L | P0 (online research, 2026-12-04) |
| Instancing: draw many copies of a geometry or 2D path driven by point attributes | TD, RES | P | M | P1 (online research, 2026-12-04); P: the Instance node copies a shape to every point of another geometry, coloured by either; on the CPU, with no per-point scale or turn yet (2026-12-05) |
| 2D vector paths and polygons as a data type for mapping and generative visuals | RES | P | M | P1 (online research, 2026-12-04); P: paths travel on geometry wires as ordered points: Shape Path (polygon, star, circle, spiral, line), Path Resample (even spacing, trim, point along) and Draw Path (stroke and even-odd fill); no Béziers, boolean operations or path editor (2026-12-05) |
| HDR and 10-bit output with a scene working colour space | RES, TD | M | M | P1 (online research, 2026-12-04) |
| Third-party node packages run sandboxed, with declared permissions and pinned dependency versions | CUI | M | L | P1 (online research, 2026-12-04) |
| Multi-machine sync: one graph across several computers with frame-locked outputs and replicated edits | TD, VV | M | XL | P2 (online research, 2026-12-04) |
| Embed the engine in other hosts (game engines, media servers) as a library or plugin | TD | M | L | P2 (online research, 2026-12-04) |
| Web page rendered as a live texture source | MAX, VV | M | M | P2 (online research, 2026-12-04) |
| Optional cloud-model nodes behind one key, plus a single switch that turns off all network access | CUI | P | M | P2 (online research, 2026-12-04); P: one switch (`WEAVECRAFT_NO_NETWORK=1`, or `--no-network` on the CLI) turns off all network access: the OSC, DMX, touch and WebSocket nodes close their sockets, `serve` and `projector` refuse, the editor bridge stays quiet and models do not download; no switch in the app's settings and no cloud-model nodes (2026-12-05) |
| Live audio input from interfaces and microphones: device and channel choice, input monitoring, latency readout | RES, TD, MAX | P | M | P0 (user request, 2026-12-04); P: the Devices pane picks devices, input channels and buffer size and shows latency, dropouts and meters; a Live Audio In node takes a channel, a pair or a mix, with gain and monitoring; also `weavecraft-cli live`; not yet checked across interfaces (2026-12-04) |
| Live audio processing: any audio node chain runs on live input at low latency (effects, repair, analysis) | MAX, RX | P | L | P0 (user request, 2026-12-04); P: every audio node runs on live input on the audio clock thread, a ring of two blocks ahead of the device; `weavecraft-cli live-bench` measures each node against its block time (docs/performance.md) (2026-12-04) |
| Live video input from webcams and USB (UVC) cameras: device, format, resolution and frame-rate choice | TD, RES, VV | P | M | P0 (user request, 2026-12-04); P: the Devices pane picks a camera and its size, rate and format for each of eight live video sources; a Live Camera In node shows the newest frame on the render clock; MJPEG, YUYV, NV12, grey and RGB decode; not yet checked across cameras and platforms (2026-12-04) |
| Capture-card input (SDI and HDMI) with embedded audio and timecode | TD, RES | M | L | P1 (user request, 2026-12-04) |
| Stream sources: network video over open protocols (SRT, RTSP, WebRTC and an open network-video standard), screen and window capture, and files played as live sources | TD, RES, VV | M | L | P1 (user request, 2026-12-04) |
| Device manager: hot-plug, reconnect without stopping the show, per-device settings saved with the set | RES, TD | P | M | P0 (user request, 2026-12-04); P: a device watch lists audio devices and cameras every two seconds; a lost audio device or camera is reopened when it returns while the graph keeps running; output, input, channels, buffer and each camera source's mode are saved with the document (`SetDevices`); not yet checked with real unplugging across platforms (2026-12-04) |
| Multi-display output: many outputs on one or several GPUs, spanned or per display, with frame lock and swap-group sync | TD, RES | M | L | P2 (user request: later stage, 2026-12-04) |
| GPU-to-GPU texture sharing over NVLink and peer-to-peer copies, so one graph renders across several GPUs | TD | M | L | P2 (user request: later stage, 2026-12-04) |
| DMX output: Art-Net 4, sACN (E1.31) and USB DMX interfaces, with a fixture patch, GDTF fixture library and RDM discovery | TD, RES | P | L | P2 (user request: later stage, 2026-12-04); P: DMX Out sends ArtDmx and E1.31 data packets (layouts checked against the specifications, received on loopback); no USB interfaces, fixture patch, GDTF library or RDM (2026-12-05) |
| Show-control and lighting protocols: MIDI Show Control, MIDI timecode and LTC, PosiStageNet tracking data, KiNET, and MVR scene import | TD, RES | P | L | P2 (user request: later stage, 2026-12-04); P: LTC written and read by the timecode nodes; MIDI time code quarter frames sent to a MIDI port by MIDI Out (Send time code at 24, 25, 29.97 drop or 30); full-frame time code and show-control cue messages encoded and decoded in the library but not sent (no system exclusive out); no PosiStageNet, KiNET or MVR (2026-12-05) |
| Projector and display control (PJLink) and video-over-IP outputs (SMPTE ST 2110 and an open network-video standard) | TD, RES | P | L | P2 (user request: later stage, 2026-12-04); P: `weavecraft-cli projector` sends PJLink class 1 power, input, name and error requests with the password exchange, checked against a loopback projector; no video over IP (2026-12-05) |

## Spectral

Weight: 25

Spectrogram layers, note objects, separation and repair.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Note objects: pitch, drift, vibrato, formant, amplitude, timing and sibilants per note | MEL | P | XL | P0 (monophonic), P1 (polyphonic); P: pYIN detection, notes with pitch centre, drift, vibrato, formant, level, timing and sibilants, phase-locked vocoder render, Notes pane; Play Clip and Play Edit with Compare with original, and Export Edit writes the render; one voice at a time, no polyphonic notes (2026-12-05) |
| Polyphonic note access inside chords | MEL | P | XL | P1; P: iterative multi-pitch notes inside chords, per-note pitch and level edits by comb-mask layers, overtone assignment; library and CLI only, no editor pane yet (2026-12-04) |
| Scales, tunings, chord track and audio-to-MIDI | MEL | P | L | P1; P: scales, equal and just tunings, Scala files, key and chord detection, correct-pitch, quantise and level macros, Standard MIDI File export (2026-12-04) |
| Spectral layers with brush, lasso, harmonic and transient selection, cut and copy to a layer | SL | M | L | P0 |
| Stem separation: song, drums (up to seven stems), dialogue, music and effects | SL, RX | P | L | P0; P: DSP separation (median-filter HPSS, harmonic comb, NMF drum templates) into song, seven drum, dialogue/music/effects and harmonic/percussive stems that sum to the source; learned models wait for the shared model runtime (2026-12-04) |
| Repair modules: de-click, de-hum, de-clip, denoise, de-reverb, spectral repair | RX | P | L | P0 (the first six); P: de-click, de-hum, denoise and de-reverb as shared effect nodes, plus a spectral gate; no de-clip or spectral repair (2026-12-04) |
| Further repair modules toward the reference's 50+ | RX | P | XL | P1; P: De-plosive, Mouth De-click and Breath Control join the shared restoration effects as nodes, each checked on test signals; far from the reference's count (2026-12-05) |
| Repair assistant that detects problems and proposes a chain | RX | P | M | P1; P: finds DC offset, clipping, clicks, hum, noise, sibilance and low level, proposes an ordered node chain, plus a de-clipper; CLI and library, no pane yet (2026-12-04) |
| Ambience and EQ match, loudness optimise, multichannel up to 7.1.2 | RX | P | L | P1; P: EQ match, ambience (room tone) match, loudness optimise to a target with a true-peak limiter for layouts up to 7.1.2; CLI and library (2026-12-04) |
| Automatic vocal alignment and doubling | SA | P | L | P1; P: DTW alignment with sync points, protected regions and tightness, played through the phase vocoder; automatic doubling; CLI and library (2026-12-04) |
| Runs as a plugin inside DAWs over ARA | MEL, RX, SL | M | XL | P2 |
| Batch processing of a repair chain over many files | RX | P | M | P1 (research row); P: `weavecraft-cli spectral batch` runs one saved chain (or each file's own proposed chain) over files and folders, a JSON line per file, failures named; no batch window in the app (2026-12-05) |
| Loudness metering to broadcast and streaming standards | RX | D | S | P1 (research row); D: momentary, short-term, integrated, range, true and sample peak on craft-audio-dsp's BS.1770-4 meter, with EBU R128, ATSC A/85, streaming and podcast targets, a verdict and the gain that reaches each (2026-12-04) |
| Dialogue isolation from background noise | RX | P | M | P0 (research row); P: minimum-statistics noise floor, decision-directed Wiener gain and voice-comb emphasis, dialogue and background summing to the clip, in the Layers pane and the CLI; the learned model waits for the model runtime (2026-12-04) |
| Stem view: separated stems as time-aligned tracks over one spectrogram, with mute and solo, that sum back to the source | RX, SL | D | M | P0 (online research, 2026-12-04); D: stems as lanes under the source spectrogram with mute, solo, the mix and a sum-to-source readout; Play Mix follows mute and solo while it plays, each stem plays alone, Export Mix and Export Stems write WAV files; playback checked by tests of the player and of opening a device, not by ear (2026-12-05) |
| Delta listen: hear exactly what a process removes | RX | D | S | P0 (online research, 2026-12-04); D: Listen to removed plays exactly what the module takes away (Play Preview, looped over the selection with Loop), switching from the same place; result plus removed equals the selection for modules that keep the length (tested); the Delta node does it in a graph; checked by tests of the player and of opening a device, not by ear (2026-12-05) |
| Module conventions: looped preview over the selection, bypass, apply, presets with load and load-and-apply shortcuts, module search | SL, RX | D | S | P0 (online research, 2026-12-04); D: search, Play Preview looped over the selection with the playhead on the heard position, Bypass, Listen to removed, Apply with undo, presets with Alt+1..9 to load and Alt+Shift+1..9 or Shift-click to load and apply, saved between runs; Export Result writes the result as WAV (2026-12-05) |
| Spectrogram display controls: linear, log, ERB, mel and MIDI frequency scales, FFT size, brightness and contrast curve | SL | D | S | P0 (online research, 2026-12-04); D: linear, log, ERB, mel and MIDI scales, six transform sizes, brightness, contrast and range on a scrolling view of an audio node's output, drawn in the theme's colours (2026-12-04) |
| Detection correction: the user fixes note detection by hand (assign or reject overtones, split or join notes) | MEL | P | M | P0 (online research, 2026-12-04); P: split, join, reject and restore, add and remove notes, octave (partial) assignment by click, key and button with exact undo; overtone assignment inside chords in the polyphonic model (2026-12-04) |
| Wide audio I/O: up to 384 kHz and 8+ channels, common compressed formats, markers and metadata | SL | P | M | P0 (online research, 2026-12-04); P: `weavecraft_media::wide_wav` and `weavecraft-cli audio info` and `audio mark` write and read WAV of up to 64 channels at up to 384 kHz (16, 24, 32-bit or float) with cue markers named in the file and INFO and broadcast-wave metadata, checked by round trip; compressed files are read; the Spectral workspace still edits a mono or stereo clip (2026-12-05) |
| Learned reconstruction of long missing or damaged regions (inpainting) | SL, RX | P | L | P1 (online research, 2026-12-04); P: example-based fill from the best-matching passage and linear-prediction bridging; the learned model plugs in through the model seam once the runtime lands (2026-12-04) |
| Real-time versions of separation, dialogue isolation and denoise for live input | RX | P | L | P1 (online research, 2026-12-04); P: Live Denoise, Live Dialogue and Live Split nodes, allocation-free on the audio clock; learned real-time separation later (2026-12-04) |
| Speech transcript on the timeline; search and select audio by its words | RX, SL | P | M | P1 (online research, 2026-12-04); P: a transcript imports from subtitles (`.srt`) or word-timing lines, and `weavecraft-cli spectral words` finds a phrase in it and cuts the audio it covers; no speech model and nothing on the app's timeline (2026-12-05) |
| Tempo detection and an editable tempo map for free-time recordings | MEL | P | M | P1 (online research, 2026-12-04); P: onset flux, a tempo estimate and dynamic-programming beat tracking give a beat map whose local tempo follows a drifting performance, with move, add, remove, shift, double and halve edits (`weavecraft-cli spectral tempo`); no tempo view in the app (2026-12-05) |
| Multitrack note view: edit notes across several tracks together, and quantise timing to a reference track | MEL, SA | M | L | P1 (online research, 2026-12-04) |
| Harmony-aware pitch matching (unisons follow the guide, harmonies keep their pitch), protected regions and sync points | SA | P | M | P1 (online research, 2026-12-04); P: unisons and octaves follow the guide's pitch and vibrato, harmonies keep their pitch, protected regions; sync points in vocal alignment (2026-12-04) |
| External-editor round trip: open a file at a position from a host, send the result back, and notify the host over a socket | SL | D | S | P1 (online research, 2026-12-04); D: weavecraft --edit FILE --at SECONDS opens any file the suite decodes in the Spectral workspace at that position, Send Back writes the edited sound to --result (beside the file by default, never over the host's file) and a line of JSON goes to the host's loopback socket (--notify) when the file is up and when the result is sent (2026-12-04) |
| Selection extras: adjustable selection fades, save and load selections, select similar events | SL, RX | D | S | P1 (online research, 2026-12-04); D: raised-cosine fades at both selection edges that blend the result into the surrounding sound, named saved selections kept between runs, and select-similar by spectral shape (2026-12-04) |
| Silence and breath shortening with threshold and crossfade | RX | D | S | P1 (online research, 2026-12-04); D: threshold, minimum length, kept length and crossfade, with an option for breaths (quiet, noisy stretches), on a selection, with the cut audio available as the delta (2026-12-04) |
| Per-overtone timbre editing and cross-synthesis (imprint one sound's spectrum on another) | MEL, SL | P | M | P2 (online research, 2026-12-04); P: the Cross Synthesis node imprints a modulator's spectral envelope on a carrier, live; no per-overtone editing (2026-12-05) |

## Track

Weight: 20

Planar and point tracking, segmentation and camera solving.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Planar tracking with layers, and mesh-warp tracking of deforming surfaces | MO | P | XL | P0; P: inverse-compositional homography tracker over a pyramid with robust weights, layers by wiring a front plane's corners, mesh-warp tracker with Laplacian smoothness, corner pin; corners are set in the inspector, not yet dragged on the footage (2026-12-04) |
| Automatic 2D feature tracking with learned motion estimation, through occlusion | SE | P | L | P0; P: Auto Track (pyramidal KLT, forward-backward check, coasting and template re-acquisition through occlusion) with a motion-model seam for a learned flow model; the model itself waits for the shared runtime (2026-12-04) |
| Prompted segmentation and matte refinement into editable roto shapes | MO | P | L | P0; P: guided-filter matte refinement, traced and simplified Bézier shapes that follow a plane track, a model-free prompted cut-out; the AI prompt mask comes from the shared segmentation node, and shapes are not yet editable on the footage (2026-12-04) |
| 3D camera solve, moving-object solve and solve refinement | MO, SE, PF, 3DE | P | XL | P0; P: incremental solve (essential matrix, resection, Levenberg-Marquardt bundle adjustment with a Schur complement) as a node that solves in the background and draws the solve over the footage, `weavecraft-cli track` and COLMAP export; object solve and refinement are in the library and CLI, not yet in the app (2026-12-04) |
| Lens distortion models, anamorphic, rolling shutter, lens-aware export | SE, 3DE | P | L | P1; P: the shared Brown-Conrady and division models solved in bundle adjustment, anamorphic squeeze, rolling shutter from per-frame motion, COLMAP export as PINHOLE, OPENCV or a FULL_OPENCV fit (2026-12-04) |
| Stabilise, object removal and clean plates | MO, SE | P | L | P1; P: Stabilise (smooth or lock, three motion models) and Clean Plate (aligned median, object removal under a matte) nodes; offline two-sided smoothing in the library (2026-12-04) |
| 360° and stereo shots | SE | P | L | P2; P: the Panorama View node looks out of an equirectangular picture as a flat camera (yaw, pitch, roll, field of view), and Stereo Split and Stereo Join handle side-by-side, over-and-under and anaglyph frames; no 360° or stereo tracking or solving (2026-12-05) |
| One export dialog with presets for 3D and compositing apps, USD, Alembic and FBX | MO | P | M | P0 (Blender and USD first); P: `weavecraft-cli track` writes the solve as an animated USD camera (transform and focal length per frame, film back, Y up) with the solved points beside the COLMAP model; no dialog, presets, Alembic or FBX yet (2026-12-05) |
| Curve editor for tracks and shapes | MO | M | M | P1 |
| Survey and known-geometry constraints in the solve | PF, 3DE | P | L | P1 (research row); P: surveyed points align the solve (similarity) and constrain bundle adjustment, measured distances set the scale; no survey editor in the app yet (2026-12-04) |
| Dense depth and point cloud from a solved shot | PF, SE | P | L | P1 (research row); P: plane-sweep stereo against solved neighbours with occlusion-robust costs, as the Camera Solve node's Dense depth option and PLY output in the library (2026-12-04) |
| Image sequences, ProRes and camera raw input | SE, PF | D | M | P0 (research row; via craft-video and craft-exr); D: the Image Sequence node plays numbered picture files (a folder or `shot_####.png`; PNG, JPEG, EXR, TIFF and others) and develops camera raw frames (DNG and the camera makers' formats: demosaic, recorded white, the camera's colour matrix, upright); the Movie File node plays ProRes and Motion JPEG movies; Footage File in the Track workspace opens any of them and wires it to the output and the trackers; the Footage Bin holds several clips and the chain plays them as one sequence with per-clip in and out frames (a clip may come back), with the trackers starting over at each new shot and the chain saved in the document (2026-12-07); raw checked with a DNG written by our own writer, the makers' formats rest on the suite's raw reader; no H.264 or HEVC, no tone curve or lens correction on raw (2026-12-05) |
| Per-point error browser and error graphs over time to find bad tracks | 3DE, PF | P | S | P0 (online research, 2026-12-04); P: Track Error Browser node ranks tracks by frame-to-frame jump, with a worst-first list and error graph in the Tracks panel; solve reprojection error joins the same report when the solver lands (2026-12-04) |
| Lens distortion as a live node using the exact solver model, plus ST-map export for other apps | SE, PF, 3DE | P | S | P0 (online research, 2026-12-04); P: Lens Distortion node (Brown-Conrady and division) on the shared `weavecraft_core::lens` model, ST-map output, `weavecraft-cli track --stmap` writes it as EXR; the solver reuses the model (2026-12-04) |
| Refine an existing solve (drop bad features, fix bad frames) without solving again | MO | P | M | P1 (online research, 2026-12-04); P: refinement drops tracks and frames over an error limit and re-fits from the existing solve (`weavecraft_vision::solve::refine`), run by `weavecraft-cli track` after its solve; not offered on a kept solve in the app (2026-12-05) |
| Automatic per-shot choice of lens model from grid shots or footage | PF | P | M | P1 (online research, 2026-12-04); P: `weavecraft-cli lens choose` fits seven models (none, radial, full Brown-Conrady, division) to point pairs and picks by information criterion (`weavecraft_core::lens_auto`); the pairs come from elsewhere, no grid detection in footage (2026-12-05) |
| Distortion that changes with zoom and focus | 3DE, SE | P | M | P1 (online research, 2026-12-04); P: the Lens by Zoom and Focus node blends coefficients measured at several focal lengths and focus distances (linear in focal length, in 1/distance for focus) and drives Lens Distortion; the solver does not yet fit a zooming lens (2026-12-05) |
| Camera sensor database (sensor size and active area per recording mode) | SE, PF | P | S | P1 (online research, 2026-12-04); P: 14 sensor formats and crop modes and a Camera Sensor node giving the lens node its focal length; grows by adding table rows (2026-12-04) |
| Tracking-only image preprocessing (high-pass, contrast, grade) that never touches the output | MO, 3DE | P | S | P1 (online research, 2026-12-04); P: Tracking Prep node; its pass output is the untouched frame (2026-12-04) |
| Carry a track through off-screen or occluded frames by extrapolation | MO | P | S | P1 (online research, 2026-12-04); P: Carry Through Occlusion node extrapolates damped motion, fades the score, drops after a set gap (2026-12-04) |
| Fiducial marker detection for automatic scale and orientation | SE, PS | P | S | P1 (online research, 2026-12-04); P: Marker Finder node with 32 own markers (printable with `weavecraft-cli marker`), scale from the printed size and angle outputs; no third-party marker families (2026-12-04) |
| Matte output as multi-layer EXR or one colour per layer | MO | P | S | P1 (online research, 2026-12-04); P: Matte Layers node (four layers, one colour each) and `weavecraft-cli track --exr` writes one multi-layer EXR through craft-exr (2026-12-04) |
| Headless batch tracking and solving with exit codes and scripts | 3DE, PF, MO | P | S | P1 (online research, 2026-12-04); P: `weavecraft-cli track` runs documents headless with exit codes 0, 1, 3, 4, 5 and JSON reports (docs/batch-tracking.md); solving joins when the solver lands (2026-12-04) |
| Witness, reference and piggyback cameras solved together with the main camera | 3DE, PF | P | L | P2 (online research, 2026-12-04); P: views from several cameras, each with its own intrinsics, solve together in the library; in the app and CLI, chained footage bin clips with their own camera numbers solve together, each camera with its own lens; no simultaneous (synchronised) witness views yet (2026-12-07) |
| Face and head detection into tracked layers, and a deforming head mesh | MO, SE | P | L | P2 (online research, 2026-12-04); P: Head Tracker node (head pose from six landmark tracks, a generic head mesh deformed by the landmarks) and face-to-layer association; face detection waits for an AI detector on the shared runtime (2026-12-04) |
| Articulated-object solving (kinematic chains) with live preview while editing | SE | P | L | P2 (online research, 2026-12-04); P: per-frame Levenberg-Marquardt over a chain's root and joint angles, warm-started so a frame re-solves at once; no chain editor in the app yet (2026-12-04) |
| Live tracking: point, planar and face tracking on a live camera feed in real time, driving any parameter | TD, MO | P | L | P1 (user request, 2026-12-04); P: Auto Track, Plane Tracker, Mesh Warp Tracker and a new Face Tracker run per frame on any texture within a frame budget at a working resolution, find a lost plane or face again, and expose position, motion, angle, scale, size and turn as control values; the live camera source itself is in progress, and faces are boxed by hand until an AI face detector lands (2026-12-04) |

## Splat

Weight: 15

Gaussian splat training, editing and rendering.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Local training from photos or video, with live preview | PS | D | XL | P0 (wgpu compute first); D: the Capture panel poses a folder of photos or frames, or a ProRes or Motion JPEG movie (up to 300 frames spread over it), trains on the graphics card or the processor with a live preview that turns, pauses, resumes and stops, saves the splats (`.ply`, `.compressed.ply`, `.spz`) and opens them in the Splat View; `splat-train` does the same headless; one colour per splat, other movie codecs not read (2026-12-05) |
| Camera import from photogrammetry tools and from our own Track solves | PS | P | M | P0; P: the `splat_cameras_import` agent tool (also over `weavecraft-cli serve`) adds every image pose of a COLMAP text model, the form photogrammetry tools and `weavecraft-cli track` write, as scene cameras with their field of view; no button in the app and no other formats (2026-12-05) |
| Selection tools (eight kinds), transform gizmos, crop and floater removal | SS | P | L | P0; P: box crop, floater removal and transform as nodes; no interactive selection or gizmos (2026-12-04) |
| GPU sort and render of tens of millions of splats | SS | P | L | P0; P: wgpu projection, stable GPU radix sort and instanced drawing that match the CPU reference, up to four binding-sized chunks (tens of millions on desktop GPUs); one node wire still carries at most 1M splats (2026-12-04) |
| Colour adjustment on a selection; centres and rings views | SS | P | M | P1; P: an Adjust Colour command (brightness, saturation, hue turn, tint) on the selection or the object, one undo step, through `splat_apply`; no control in the Splat View and no centres or rings views yet (2026-12-05) |
| Merge scenes, hierarchy, camera paths and video export | SS | P | M | P1; P: a Merge command moves one object's splats into another (one undo step, `splat_apply`); no camera paths or video export yet (2026-12-05) |
| Time-aware editing of 4D (dynamic) splats | SPT | P | XL | P2; P: trim, retime, reverse, selections that follow splats through time, range deletes, hide, transform and bake to `.4dgs` (`weavecraft-splat4d`, `weavecraft-cli splat4d edit`); not yet in the app (2026-12-04) |
| PLY, compressed PLY and SPZ import and export; game-engine export | SS, PS | P | M | P0; P: the Splat workspace opens and exports .ply, .compressed.ply and .spz (round trip checked for each), as do `splat_open` and `splat_export`; no game-engine export yet (2026-12-05) |
| Agent tools to select, edit, transform and export | SS | P | S | P0 (MCP); P: splat_open, splat_info, splat_select, splat_transform, splat_apply (hide, lock, split, duplicate, delete), undo, export to PLY, compressed PLY or SPZ, and render to PNG, on the same commands as the viewer (2026-12-04) |
| Compressed, level-of-detail output for web delivery | SS | P | M | P1 (research row); P: compressed PLY and SPZ export, and the web viewer page's three levels of detail ordered by importance; no streamed level-of-detail files (2026-12-05) |
| Measure and annotate in a splat scene | SS | D | S | P2 (research row); D: Measure tool (distance, path, angle) and Note tool; notes and cameras are saved beside the exported file (2026-12-04) |
| Spherical-harmonic band control, tone mapping and field of view in the viewer | SS | D | S | P1 (UI capture, 2026-12-04); D: Display menu in the Splat View: band 0 to 3, tone mapping (linear, soft, filmic), exposure and field of view (2026-12-04) |
| Splat data panel: per-property histograms that select splats by value | SS | P | M | P1 (UI capture, 2026-12-04); P: histograms of position, size, opacity, colour and brightness and a range selection that picks a bin's splats, through the `splat_histogram` and `splat_select` tools; the panel itself is not in the app yet (2026-12-05) |
| Hide and lock splats; split a selection into its own object or duplicate it | SS | D | S | P1 (UI capture, 2026-12-04); D: Selection panel and keys H, L: hide, lock, show all, unlock all, split and duplicate the selection, each one undo step (2026-12-04) |
| Camera-pose and bounding-box overlays, grid plane choice | SS | D | S | P1 (UI capture, 2026-12-04); D: Display menu: grid on the floor, wall or side plane, bounding box, camera poses; Add Camera at View keeps a pose (2026-12-04) |
| Still and 360° equirectangular renders; video render with codec and frame-range choice | SS | P | M | P1 (UI capture, 2026-12-04); P: the `splat_render` agent tool writes stills, 360° equirectangular pictures and a frame range as a numbered PNG sequence turning the orbit; no video file or codec choice and no render button in the Splat View (2026-12-05) |
| Export a standalone web viewer page (HTML or zip) with animation and LODs | SS | P | S | P2 (UI capture, 2026-12-04); P: one HTML page with orbit, turntable, camera tour, notes and three levels of detail that load in turn; the page is checked in code, not yet in a browser; no zip form (2026-12-04) |
| 4D playback: frame-sequence and compressed 4D clips on the timeline, several in sync with renders | SS, SPT, PS | P | M | P1 (online research, 2026-12-04); P: `.4dgs` and frame-sequence clips, loop/once/ping-pong and speed, several clips sampled in sync on one timeline, rendered on the GPU (`splat4d render`); not yet on the app's timeline (2026-12-04) |
| Build a 4D clip from per-frame splats with correspondence and temporal smoothing | SPT | P | L | P2 (online research, 2026-12-04); P: `build_clip` (nearest-neighbour correspondence with colour, births and deaths with fades, temporal smoothing); reading PLY frame folders follows with the splat format crate (2026-12-04) |
| 4D simplify in sections, with A/B/difference views and similarity checks over time | SPT | P | M | P2 (online research, 2026-12-04); P: sections simplified and stitched with ids kept, A/B/difference images and SSIM over time (`splat4d simplify` reports it); no compare view in the app yet (2026-12-04) |
| Spatial audio stored with a 4D clip and played on the shared timeline | SPT | P | M | P2 (online research, 2026-12-04); P: audio sources saved in the `.4dgs` file with fixed or keyed positions, mixed for a listener with distance and equal-power panning (`splat4d mix`); not yet on the app's audio clock (2026-12-04) |
| Structure-from-motion for unposed photos and video, with pose-quality presets and best-image selection | PS, PF | P | L | P0 (online research, 2026-12-04); P: features, matching, tracks, best-image selection and presets feed the Track solver (`weavecraft-sfm`); posing photos for training in the app follows with the capture panel (2026-12-04) |
| Training controls: densification strategy choice, splat budget changeable mid-training, sky model, per-image exposure and vignetting compensation, occluder and background masks | PS | P | L | P1 (online research, 2026-12-04); P: all in the trainer (masks through the photo's alpha); not yet in the app (2026-12-04) |
| Sort-free stochastic transparency mode with automatic switching, and anti-aliased splats | SS | P | M | P1 (online research, 2026-12-04); P: stochastic mode averaged over samples, automatic switch on scene size and view motion, opacity-compensated anti-aliasing, all on `splat.render`; not yet checked in the running app (2026-12-04) |
| Streamed out-of-core loading of scenes larger than GPU memory, with recovery from GPU device loss | SS | P | L | P1 (online research, 2026-12-04); P: cells with three levels of detail in memory or a disk cache, a per-frame plan within a GPU splat budget writing only changed cells, a full refill after a lost device (`weavecraft-splat-gpu::stream`); not yet used by the viewer (2026-12-04) |
| Reference-quality render with depth of field and motion blur | SS | P | M | P2 (online research, 2026-12-04); P: `weavecraft_splat::still::render_lens` (and `splat_render`'s `aperture`, `focus`, `shutter_deg`, `samples`) averages lens and shutter samples on the CPU renderer for depth of field and camera motion blur; slow, camera motion only (2026-12-05) |
| Mixed scenes: splats with animated meshes, lights and shadow catchers that respect splats | SPT | M | L | P2 (online research, 2026-12-04) |
| Splat effects: dissolve splats into particles under wind, turbulence and colliders; cross-dissolve two splats | SPT | P | M | P2 (online research, 2026-12-04); P: Splat Dissolve (wind, turbulence, gravity, a ground plane collider, per-splat timing) and Splat Cross-dissolve nodes; one plane collider only (2026-12-05) |
| Geospatial or marker-based real-world scale and alignment | PS | D | S | P2 (online research, 2026-12-04); D: set the scale from a measured known length, level the ground from three points, set the origin, and anchor the origin to latitude, longitude and height (2026-12-04) |
| Headset view over OpenXR for checking a splat scene | PS, SPT | M | L | P2 (online research, 2026-12-04) |
| Collision-voxel export for walkable published scenes | SS | D | S | P2 (online research, 2026-12-04); D: Export Collision Voxels: solid cells and walkable columns with head room, in .wcvx (2026-12-04) |

## Foley

Weight: 10

Procedural and physically modelled sound.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Ready models: impacts, whooshes, footsteps, engines, particles, environments | GS | P | XL | P0 (impacts and footsteps); P: impacts (four materials), footsteps (four surfaces), wind and rain; no whooshes or engines (2026-12-04) |
| Modular patching of 130+ sound modules | GS | P | L | P1 (shared with Live); P: about 60 audio nodes (native and shared effects) patchable with the Live nodes (2026-12-04) |
| Draw a gesture or curve to drive a sound | GS | P | M | P1; P: the Curve Editor turns a line drawn with the pointer into a Curve node's keys (one undo step), and edits keys by pointer and keyboard; the Curve drives any parameter it is wired or linked to; no tangents, one value column, the drawing is in time not in pitch-space (2026-12-05) |
| Automatic variations for game use | GS | P | M | P0; P: each variation runs with its own seed and, with a variation amount, nudges the Foley parameters within their ranges, from the Variations panel and `weavecraft-cli variations`; no in-game randomised playback containers (2026-12-05) |
| Import animation curves to sync sound to motion | GS | P | M | P1; P: the Curve node reads an exported curve file (time or frame, then value columns) and plays it against the transport to drive any sound parameter; no FBX or Alembic curves (2026-12-05) |
| Export to game audio middleware | GS | P | M | P2; P: `weavecraft-cli variations --manifest` writes the takes with a CSV and JSON manifest (event, random container, category, seed, length, levels) for game audio tools to import beside the files; no project file of any such tool (2026-12-05) |
| Find a model from a recording (analysis to parameters) | GS | P | L | P2 (beyond: fit physical parameters); P: `weavecraft-cli foley fit` picks the closest Foley model and fits its numeric parameters and level to a recording by analysis by synthesis, driven at the recording's own onsets, and saves a playable document; not yet in the app (2026-12-04) |
| Batch render variations to named files | GS | D | S | P0 (research row); D: the Variations panel renders the takes in the background with a progress bar into a chosen folder, named and tagged (2026-12-04) |
| Physics events from Simulation nodes drive sounds | — | P | M | P0 (WeaveCraft's own: no target has it); P: a bouncing body's contacts strike an impact model in the running graph; heard in offline renders until the audio device lands (2026-12-04) |
| Standard sound-effect category names and metadata written on export | GS | D | S | P0 (online research, 2026-12-04); D: the Variations panel writes UCS-shaped names and WAV metadata, with the category from the patch or typed in (2026-12-04) |
| Patch library with search, tags, filters and a map that clusters similar-sounding patches | GS | M | M | P1 (online research, 2026-12-04) |
| Video playback to perform or draw sound in sync with picture | GS | P | S | P1 (online research, 2026-12-04); P: the Picture panel plays a folder of numbered pictures in time with the transport; video files wait for the codec work (2026-12-04) |
| 2D morph pad between parameter snapshots | GS | D | S | P1 (online research, 2026-12-04); D: the Morph Pad blends four snapshots with a draggable point, mouse or arrow keys (2026-12-04) |
| Remote-control API with host scripts for engines, DAWs and editors (render to clip length or to timeline markers) | GS | P | M | P1 (online research, 2026-12-04); P: `weavecraft-cli serve` renders the document to a clip length into the write folder over HTTP (`POST /tool/render`) and sets parameters over HTTP or OSC; no host scripts and no rendering to timeline markers (2026-12-05) |
| Search the patch library with an example recording | GS | P | M | P2 (online research, 2026-12-04); P: `weavecraft-cli foley match` ranks every Foley model and named choice by how close it sounds to a recording (mel spectral shape, brightness, noisiness, envelope, onset rate; level-independent); the app's patch library panel will call the same ranking (2026-12-04) |
| Voice and creature effect racks | GS | P | M | P2 (online research, 2026-12-04); P: the Creature Voice node: pitch shift, growl, rasp and a body resonance in one rack; one rack, no preset library (2026-12-05) |
| A small embeddable runtime that plays patches inside a game | GS | P | XL | P2 (online research, 2026-12-04); P: the `weavecraft-runtime` crate loads a patch and renders its sound in any buffer size from game code, turning parameters by node name; a Rust API only (a C interface would need `unsafe`, which is forbidden), mono, no device or model nodes (2026-12-05) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-03 | major | v0: the design doc's rows, plus research rows marked in the notes; every row missing |
| 2026-12-04 | minor | v0.1: 31 rows found by running CUI, SS and VV and reading the shipped manuals of TD, MAX, RES and VV; every row still missing |
| 2026-12-04 | minor | v0.2: 70 rows from the targets' public feature pages, manuals and release notes (online research); versions brought up to date; SPT identified |
| 2026-12-04 | minor | v0.4: 7 rows for live audio and video input, devices and live tracking, and 5 later-stage rows for multi-display and multi-GPU output, DMX and show-control protocols (user requests) |
| 2026-12-04 | minor | v0.3: engine core, first pass: 14 rows partial, each checked in the running app or its tests |
