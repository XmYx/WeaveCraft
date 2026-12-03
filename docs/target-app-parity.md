# WeaveCraft vs its target apps: parity assessment

> **Last reviewed:** 2026-12-03 · **Last updated:** 2026-12-04 · **Change:** minor (v0.1: rows from UI captures) · **Target:** each area's leader as of December 2026 (below)

This is the only file in the repository that names the reference products (AGENTS.md §2). Every row
starts as **M** (missing): v0 is the map, not a claim. Rows come from the vendors' public feature
lists, manuals and reviews, written in our own words; nothing here comes from the products' code,
files or assets.

## Headline

<!-- parity:start -->
| | Value | Kind |
|---|---|---|
| In-scope feature rows | 95 | counted |
| Done / exceeds / partial / missing | 0 / 0 / 0 / 95 | counted |
| Out of scope (not in any denominator) | 0 | counted |
| **Row parity**, (D + X + ½·P) / rows | **0.0 %** | counted |
| **Weighted parity**, area weights × size-weighted rows | **0.0 %** | counted |
| Size-weighted parity over all rows, no area weights | 0.0 % | counted |

| Area | Weight | Rows | D | X | P | M | Out | Row parity | Effort parity |
|---|---|---|---|---|---|---|---|---|---|
| Live | 30 (30 %) | 43 | 0 | 0 | 0 | 43 | 0 | 0 % | 0 % |
| Spectral | 25 (25 %) | 14 | 0 | 0 | 0 | 14 | 0 | 0 % | 0 % |
| Track | 20 (20 %) | 12 | 0 | 0 | 0 | 12 | 0 | 0 % | 0 % |
| Splat | 15 (15 %) | 17 | 0 | 0 | 0 | 17 | 0 | 0 % | 0 % |
| Foley | 10 (10 %) | 9 | 0 | 0 | 0 | 9 | 0 | 0 % | 0 % |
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
| TD | TouchDesigner 2025 (build 2025.33230) | Live |
| MAX | Max 9.2 with RNBO | Live |
| RES | Resolume Arena 7.28 | Live |
| VV | vvvv gamma 7.4 | Live |
| CUI | ComfyUI 0.44 | Live (AI nodes) |
| MEL | Melodyne 5 Studio | Spectral |
| SL | SpectraLayers Pro 12 | Spectral |
| RX | iZotope RX 12 Advanced | Spectral |
| SA | VocAlign Ultra / Revoice Pro 5 | Spectral |
| MO | Mocha Pro 2026 | Track |
| SE | SynthEyes 2025.5 | Track |
| PF | PFTrack 25 | Track (high end) |
| 3DE | 3DEqualizer4 R8 | Track (high end) |
| SS | SuperSplat Editor 2.32.5 (web, checked 2026-12-04) | Splat |
| PS | Postshot 1.x | Splat |
| SPT | "Splattic 4.0" (named in the design doc; not found in a public search on 2026-12-03, see the open questions in docs/ROADMAP.md) | Splat (4D) |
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
| Operator families for audio, image, geometry, control and data, with live viewers on every node | TD, MAX | M | XL | P0 |
| GPU point and geometry operators with custom attributes | TD, MAX | M | L | P1 |
| Per-sample audio DSP authored inside a node | MAX | M | L | P1 |
| Clip grid, layers, blend modes, BPM and Link-style tempo sync | RES | M | L | P0 |
| Projection mapping: slices, warps, soft-edge blending, multiple outputs | RES | M | L | P1 |
| Video I/O: network video, shared GPU textures, capture cards, SMPTE timecode | RES, TD | M | L | P1 |
| MIDI and OSC learn, DMX, Art-Net, sACN, lasers | TD, RES | M | L | P1 |
| Perform mode: custom control panels over a running graph | TD, MAX | M | M | P0 |
| Diffusion, segmentation and depth nodes on local models | CUI, RES | M | L | P1 |
| Export a graph to a plugin, a web page or a small device | MAX | M | XL | P2 |
| Scripting inside the graph | TD, MAX | M | M | P1 (Rhai, as ToonCraft) |
| Agent control over MCP | RES | M | S | P0 (craft-mcp-server; phase-1 stub exists, not counted until it edits a running graph) |
| Edit the graph while it runs, with no stop or recompile pause | VV, MAX | M | L | P0 (research row) |
| Shader node with live-compiled WGSL and exposed uniforms | TD, VV | M | M | P1 (research row) |
| Audio analysis nodes: spectrum bands, onsets, envelope follower, beat | RES, TD | M | M | P0 (research row) |
| Cue lists and parameter timelines over a running graph | TD, RES | M | M | P1 (research row) |
| Fullscreen performance outputs on several displays | TD, RES | M | M | P0 (research row) |
| Reusable components: group nodes into a module with its own panel | TD, MAX, VV | M | M | P1 (research row) |
| Parameter links: tie any parameter to the BPM, an LFO, an envelope or an audio band from the parameter itself | RES, MAX | M | M | P0 (UI capture, 2026-12-04) |
| Presets with interpolation, and snapshots of a graph's parameter state | MAX, RES | M | M | P0 (UI capture, 2026-12-04) |
| Graph navigation: node search by category with favourites, minimap, bookmarks, fit view, hide wires | CUI, MAX | M | S | P0 (UI capture, 2026-12-04) |
| Signal probes, a value console and per-node error marks while patching | MAX, CUI | M | S | P0 (UI capture, 2026-12-04) |
| Missing-model check per document, with a one-step consented download | CUI | M | S | P0 (with craft-ai-core consent) (UI capture, 2026-12-04) |
| A/B crossfader and clip transitions with transition effects | RES | M | M | P1 (UI capture, 2026-12-04) |
| Clip follow actions (autopilot), cue points and a beat looper | RES | M | M | P1 (UI capture, 2026-12-04) |
| Dashboard: a few macro controls, each driving many parameters | RES | M | S | P1 (UI capture, 2026-12-04) |
| Pixel mapping: LED grids and DMX fixtures fed from video slices | RES | M | L | P1 (UI capture, 2026-12-04) |
| Colour management: .cube LUTs and OpenColorIO | RES, TD | M | M | P1 (UI capture, 2026-12-04) |
| 3D scene import: glTF, FBX, USD and Alembic | TD | M | L | P1 (UI capture, 2026-12-04) |
| Depth cameras, skeleton tracking and multitouch (TUIO) input | TD, VV | M | L | P1 (UI capture, 2026-12-04) |
| Multichannel wires and voice polyphony | MAX | M | L | P1 (UI capture, 2026-12-04) |
| Host VST3 and CLAP effects on audio nodes | TD, RES | M | L | P1 (out of process, phase 8) (UI capture, 2026-12-04) |
| Remote control: OSCQuery parameter discovery and an HTTP API with a web remote | VV, RES | M | M | P1 (UI capture, 2026-12-04) |
| Offline render of a graph to files, faster or slower than real time | MAX | M | M | P1 (UI capture, 2026-12-04) |
| Run queue: batch count, re-run on change, cancel, free model memory | CUI | M | M | P1 (UI capture, 2026-12-04) |
| App mode: publish a graph as a simple control app showing only its exposed inputs and outputs | CUI | M | M | P1 (UI capture, 2026-12-04) |
| Network and hardware data: WebSocket, Redis, serial and microcontroller boards | VV | M | M | P2 (UI capture, 2026-12-04) |
| DAW link: sync and control with a DAW, and run patches as DAW devices | TD, MAX | M | L | P2 (UI capture, 2026-12-04) |
| VR headset and fulldome outputs | TD | M | L | P2 (UI capture, 2026-12-04) |
| Package manager and a component palette for shared modules | MAX, TD | M | M | P2 (UI capture, 2026-12-04) |
| Package a project with its media for another machine | TD | M | S | P2 (UI capture, 2026-12-04) |
| Built-in learning: a help browser with tutorial videos, example patches, per-node help and start-up tips | VV, TD, MAX | M | M | P1 (UI capture, 2026-12-04) |
| Define new data types by patching: records with properties and nested elements | VV | M | L | P2 (UI capture, 2026-12-04) |

## Spectral

Weight: 25

Spectrogram layers, note objects, separation and repair.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Note objects: pitch, drift, vibrato, formant, amplitude, timing and sibilants per note | MEL | M | XL | P0 (monophonic), P1 (polyphonic) |
| Polyphonic note access inside chords | MEL | M | XL | P1 |
| Scales, tunings, chord track and audio-to-MIDI | MEL | M | L | P1 |
| Spectral layers with brush, lasso, harmonic and transient selection, cut and copy to a layer | SL | M | L | P0 |
| Stem separation: song, drums (up to seven stems), dialogue, music and effects | SL, RX | M | L | P0 |
| Repair modules: de-click, de-hum, de-clip, denoise, de-reverb, spectral repair | RX | M | L | P0 (the first six) |
| Further repair modules toward the reference's 50+ | RX | M | XL | P1 |
| Repair assistant that detects problems and proposes a chain | RX | M | M | P1 |
| Ambience and EQ match, loudness optimise, multichannel up to 7.1.2 | RX | M | L | P1 |
| Automatic vocal alignment and doubling | SA | M | L | P1 |
| Runs as a plugin inside DAWs over ARA | MEL, RX, SL | M | XL | P2 |
| Batch processing of a repair chain over many files | RX | M | M | P1 (research row) |
| Loudness metering to broadcast and streaming standards | RX | M | S | P1 (research row) |
| Dialogue isolation from background noise | RX | M | M | P0 (research row) |

## Track

Weight: 20

Planar and point tracking, segmentation and camera solving.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Planar tracking with layers, and mesh-warp tracking of deforming surfaces | MO | M | XL | P0 |
| Automatic 2D feature tracking with learned motion estimation, through occlusion | SE | M | L | P0 |
| Prompted segmentation and matte refinement into editable roto shapes | MO | M | L | P0 |
| 3D camera solve, moving-object solve and solve refinement | MO, SE, PF, 3DE | M | XL | P0 |
| Lens distortion models, anamorphic, rolling shutter, lens-aware export | SE, 3DE | M | L | P1 |
| Stabilise, object removal and clean plates | MO, SE | M | L | P1 |
| 360° and stereo shots | SE | M | L | P2 |
| One export dialog with presets for 3D and compositing apps, USD, Alembic and FBX | MO | M | M | P0 (Blender and USD first) |
| Curve editor for tracks and shapes | MO | M | M | P1 |
| Survey and known-geometry constraints in the solve | PF, 3DE | M | L | P1 (research row) |
| Dense depth and point cloud from a solved shot | PF, SE | M | L | P1 (research row) |
| Image sequences, ProRes and camera raw input | SE, PF | M | M | P0 (research row; via craft-video and craft-exr) |

## Splat

Weight: 15

Gaussian splat training, editing and rendering.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Local training from photos or video, with live preview | PS | M | XL | P0 (wgpu compute first) |
| Camera import from photogrammetry tools and from our own Track solves | PS | M | M | P0 |
| Selection tools (eight kinds), transform gizmos, crop and floater removal | SS | M | L | P0 |
| GPU sort and render of tens of millions of splats | SS | M | L | P0 |
| Colour adjustment on a selection; centres and rings views | SS | M | M | P1 |
| Merge scenes, hierarchy, camera paths and video export | SS | M | M | P1 |
| Time-aware editing of 4D (dynamic) splats | SPT | M | XL | P2 |
| PLY, compressed PLY and SPZ import and export; game-engine export | SS, PS | M | M | P0 |
| Agent tools to select, edit, transform and export | SS | M | S | P0 (MCP) |
| Compressed, level-of-detail output for web delivery | SS | M | M | P1 (research row) |
| Measure and annotate in a splat scene | SS | M | S | P2 (research row) |
| Spherical-harmonic band control, tone mapping and field of view in the viewer | SS | M | S | P1 (UI capture, 2026-12-04) |
| Splat data panel: per-property histograms that select splats by value | SS | M | M | P1 (UI capture, 2026-12-04) |
| Hide and lock splats; split a selection into its own object or duplicate it | SS | M | S | P1 (UI capture, 2026-12-04) |
| Camera-pose and bounding-box overlays, grid plane choice | SS | M | S | P1 (UI capture, 2026-12-04) |
| Still and 360° equirectangular renders; video render with codec and frame-range choice | SS | M | M | P1 (UI capture, 2026-12-04) |
| Export a standalone web viewer page (HTML or zip) with animation and LODs | SS | M | S | P2 (UI capture, 2026-12-04) |

## Foley

Weight: 10

Procedural and physically modelled sound.

| Feature | Refs | Status | Size | Notes |
|---|---|---|---|---|
| Ready models: impacts, whooshes, footsteps, engines, particles, environments | GS | M | XL | P0 (impacts and footsteps) |
| Modular patching of 130+ sound modules | GS | M | L | P1 (shared with Live) |
| Draw a gesture or curve to drive a sound | GS | M | M | P1 |
| Automatic variations for game use | GS | M | M | P0 |
| Import animation curves to sync sound to motion | GS | M | M | P1 |
| Export to game audio middleware | GS | M | M | P2 |
| Find a model from a recording (analysis to parameters) | GS | M | L | P2 (beyond: fit physical parameters) |
| Batch render variations to named files | GS | M | S | P0 (research row) |
| Physics events from Simulation nodes drive sounds | — | M | M | P0 (WeaveCraft's own: no target has it) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-03 | major | v0: the design doc's rows, plus research rows marked in the notes; every row missing |
| 2026-12-04 | minor | v0.1: 31 rows found by running CUI, SS and VV and reading the shipped manuals of TD, MAX, RES and VV; every row still missing |
