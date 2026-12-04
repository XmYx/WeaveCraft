# WeaveCraft roadmap

**Stage: phase 2 (engine core), first pass landed** · next: the real-time host and audio device

> **Last reviewed:** 2026-12-03 · **Last updated:** 2026-12-04 · **Change:** major (first version) · **Target:** see docs/target-app-parity.md

Build the engine and the Live workspace first, then add one workspace at a time, and ship nothing
as "done" until its parity rows are counted. Phases run in order; each ends with a **gate**, a
check that is run and recorded, not claimed. What each piece is lives in [SPEC.md](SPEC.md); the
counted score lives in [target-app-parity.md](target-app-parity.md).

## Headline numbers

| | Value | Kind |
|---|---|---|
| Parity rows (v0.2 map) | 165 in five areas | counted (`cargo xtask parity`) |
| Weighted parity | 0.0 % | counted |
| Area weights | Live 30 · Spectral 25 · Track 20 · Splat 15 · Foley 10 | decided |
| Crates in the tree | 7 engine crates, 2 apps, xtask | counted |
| Node types | about 50 native in 13 families, plus every shared Craft audio effect | counted (`weavecraft-cli nodes`) |

## Phases and gates

| # | Phase | Delivers | Gate | Parity rows it opens |
|---|---|---|---|---|
| 1 | **Skeleton** | Repo shaped like ToonCraft; craft-libs pinned; craft.artcraft theme through craft-theme and craft-theme-store; craft-ui docking shell with the workspace switcher and five empty workspaces; the graph document model with command-based undo; `.weave` files; CLI `new`/`info`/`run`/`mcp`; MCP stub; `cargo xtask ci` with the layer check | The app opens themed on Linux, macOS and Windows (Linux checked by screenshot in dark and light; macOS and Windows at the first CI run) | none (infrastructure) |
| 2 | **Engine core** | Per-clock plan compiler and scheduler (`weavecraft-sched`); real-time audio and MIDI I/O (`weavecraft-rt-io`, the named `unsafe` boundary); GPU texture pipeline and render clock (`weavecraft-gpu` on craft-gpu); clock crossings (SPEC §2.2); OSC; the node editor with typed ports; first node families (oscillator, filter, gain, LFO, envelope, shader, output); craft-time transport; MCP on a running graph; settings, menus and keymap from craft-libs | **A 48 kHz synth, a 60 fps shader and a 1 kHz LFO in one graph, with no audio dropout under load for 30 minutes** (measured, recorded in docs/performance.md) | Live: operator families (P), editing a running graph, MCP, shader node |
| 3 | **Live P0** | Node families for audio, video, image, geometry, control and data with live viewers; perform panels; clip grid with layers, blend modes, BPM and tempo sync; fullscreen outputs; audio analysis nodes; Rhai Script node; model consent and download (craft-ai-core) | **A 30-minute audio-reactive set runs without a glitch** | Live P0 rows |
| 4 | **Spectral P0** | Spectrogram layers with selection tools; stem separation (model-backed); the first six repair modules (de-click, de-hum, de-clip, denoise, de-reverb, spectral repair) on craft-audio-dsp; monophonic note objects; dialogue isolation | **A noisy dialogue clip is cleaned and a vocal retuned end to end** | Spectral P0 rows |
| 5 | **Track P0** | Point tracking (pyramidal KLT) and planar tracking; prompted segmentation to roto shapes; camera solve with refinement; image sequence, ProRes and raw input; Blender and USD export | **A handheld shot solves and lines up in Blender** | Track P0 rows |
| 6 | **Splat P0** | Splat format crate (PLY, compressed PLY, SPZ; proposed to craft-libs); GPU sort and render; selection, transform, crop, floater removal; training from Track's cameras on wgpu compute; splats as Geometry in Live; MCP tools | **The Track → Splat → Live flow** (SPEC §1) | Splat P0 rows |
| 7 | **Foley P0** | Impact and footstep models; variations and batch render; physics events from Simulation nodes driving sounds | **The Live → Foley → Spectral flow** (SPEC §1) | Foley P0 rows |
| 8 | **P1 pass and plugins** | P1 rows across all areas; VST3 and CLAP hosting out of process; ARA host and plug-in | Each area's P1 rows counted; a plugin crash is contained to its node | P1 rows; Spectral ARA (P2) |

## MVP scope

The **minimum usable release (MVP) is the end of phase 3**: the engine plus Live P0, with
Spectral, Track, Foley and Splat present as workspaces that hold only shared panels and the graph.
It is the smallest WeaveCraft a performer can use for a set, and it exercises every clock. The
**first public release candidate** follows phase 7, once every area's P0 rows are counted; it
follows the suite's release process (CI builds, signed installers, launcher entry) and needs a
maintainer's go-ahead.

## Milestones

| Milestone | Ends with | Exit check |
|---|---|---|
| M1 Skeleton (this change) | phase 1 | `cargo xtask ci` green; dark and light screenshots match the suite |
| M2 Engine core | phase 2 | the three-clock gate measured |
| M3 MVP | phase 3 | the 30-minute set |
| M4 Spectral | phase 4 | the dialogue and vocal check |
| M5 Track | phase 5 | the Blender line-up |
| M6 Splat | phase 6 | the Track → Splat → Live flow |
| M7 Foley and RC | phase 7 | the Live → Foley → Spectral flow; release candidate |
| M8 Parity pass | phase 8 | P1 rows counted; plugin hosting |

### Current milestone: engine core (M2), in slices

| # | Slice | State (2026-12-04) |
|---|---|---|
| 1 | **Scheduler.** Per-clock flat plans in topological order; loops reported, not run | **done** (`weavecraft-sched`): deterministic, single-threaded runner; tests on exact clock rates |
| 2 | **Crossings.** Bounded queues and sample-and-hold per SPEC §2.2, with drop counters | **partial**: events and MIDI cross through bounded per-wire queues (no loss, counted drops); lock-free SPSC rings and control-to-audio ramps come with slice 3 |
| 3 | **Audio I/O.** `weavecraft-rt-io` on cpal and a lock-free ring (the named `unsafe` boundary, approved 2026-12-03); one thread per clock; device choice; xrun counter | next |
| 4 | **First nodes** | **done, wider than planned**: audio, effects, control, events, MIDI, texture, geometry, splat, spectral, track, physics, Foley and data families (`weavecraft-nodes`); every family has working nodes, each with a test, and every processor survives hostile input |
| 5 | **Render clock.** Texture nodes and a live preview | **partial**: CPU texture, geometry and splat (EWA) renderers drive the app's preview; the wgpu path (craft-gpu, WGSL shader node) replaces the pixel loops behind the same node types |
| 6 | **Node editor.** Nodes, ports by clock, wires; add, connect, move, delete through commands; library and inspector | **done, first pass**: kittest tests click ports and keys; minimap, search-to-add at the pointer, groups and box selection next |
| 7 | **Transport.** craft-time ticks, play/stop, BPM | **partial**: play, stop and rewind; BPM drives tempo-synced nodes; ticks move to craft-time with slice 3 |
| 8 | **Agents.** MCP: node discovery, transport, render to files; link to a running window | **partial**: `node_types`, `add_node`, `templates`, `new_from_template` and `render` (WAV and PNG) work; the running-window link (craft-control) is next |
| 9 | **Gate.** The three-clock graph under load for 30 minutes; numbers in docs/performance.md | after slice 3 |

Added to phase 2 by the 2026-12-04 research (see the parity rows marked "online research"):

- **Pull evaluation and caching**: a node computes only when something it feeds is shown or
  played, and caches its result; per-node cook time in the inspector and a frame-time monitor.
- **Parameter modes**: a parameter can be a value, an expression or a link to another node's
  output (the parameter-links row), without drawing a wire.
- **Headless run**: `weavecraft-cli run-live <file>` with the real-time host, for installations.

## Risks

| Risk | Why it matters | Mitigation |
|---|---|---|
| Real-time audio vs. "never crash" and no `unsafe` | Lock-free queues and driver bindings usually need `unsafe` | Audited crates (cpal, a lock-free ring) behind one boundary crate, named as the repo's documented exception (AGENTS.md §0) |
| Model weights and licences | Separation, segmentation and depth models carry mixed licences | Ship no weights; download on demand through craft-ai-core consent, allowlist-checked per model (SPEC §8) |
| GPU breadth | Splat training and learned trackers assume NVIDIA/CUDA | wgpu compute first; optional CUDA or ROCm providers through craft-gpu-providers |
| Scope | Five products' worth of features | One engine, P0 gates per phase, parity counted by xtask |
| Clean room | Many closed-source targets | Only manuals, feature lists, papers and observed behaviour; the parity file is the only place their names appear |
| Name | Cornell's 2020 3D-weaving research tool is also called Weavecraft | Kept by decision; formal trademark search before any release |
| Observation access | Several targets are Windows-only, and the team's machines include no Windows one today | A Windows VM (decided); macOS meanwhile; see the plan below |
| Build capacity | Builds on the team's shared machine run one at a time | At most two build caches; batch checks per request |

## Observation plan (which target apps can run where)

Checked on 2026-12-03 from public vendor pages, WineHQ/ProtonDB and forums. **Nothing was downloaded
or installed.** The team has a Linux workstation (Ubuntu 26.04, 24 cores, 61 GB RAM, an NVIDIA
RTX 4090 with 24 GB, Vulkan 1.4, Wine available) and an Apple Silicon (M1) Mac; no Windows machine.
Product names appear only in the parity file, so this plan uses its codes (see
docs/target-app-parity.md §"Target and how it was measured").

| Code | Linux workstation | Installed there | M1 Mac | Licence or trial for observation |
|---|---|---|---|---|
| TD | Wine: installs; with the core fonts added it crashes loading its start project (2026-12-04) | no | native | free non-commercial edition (resolution cap) |
| MAX | Wine: installs; hangs at its start-up window (2026-12-04) | no | native | demo/trial; RNBO in demo mode inside it |
| RES | Wine: installs; hangs at its splash (2026-12-04) | no | native | unlimited demo with watermark |
| VV | Wine: **runs**; editor and help captured (2026-12-04) | no | no (Windows only; a Windows-on-Arm VM) | free for non-commercial use |
| CUI | native: **observed** 2026-12-04 | **yes, running** | native (slower) | open source (GPL-3.0: observe only, never read its code) |
| MEL | Wine: installer needs one interactive run (silent install fails) | no | native | 30-day trial |
| SL | Wine: installed; stops at the vendor's activation manager (needs a vendor ID) | no | native | commercial; trial not confirmed |
| RX | Wine: partial (activation known to fail) | no | native | 10-day trial |
| SA | Wine: unknown | no | native | commercial; trial not confirmed |
| MO | native build for RHEL-family Linux (Ubuntu untested) | no | native | 14-day trial, then a learning edition |
| SE | native build for RHEL-family Linux (Ubuntu untested; image sequences and ProRes, no MP4) | no | native | free demo mode, no licence needed |
| PF | native build for Rocky/RHEL (Ubuntu untested) | no | likely native (unconfirmed) | demo mode without save or export |
| 3DE | native (glibc 2.17+) | no | native | commercial; trial through sales |
| SS | browser: **runs** (v2.32.5, checked 2026-12-04) | n/a (web) | browser | open source (MIT) |
| PS | Wine: installed; refuses to start without CUDA (needs Windows or a VM with GPU passthrough) | no | no (Windows + NVIDIA only) | free non-commercial tier |
| SPT | not found | — | — | product not identified (open question 1) |
| GS | Wine: the public file is an update only; needs the licensed installer | no | no (Windows only) | commercial; trial unknown |

Best options, in order:

1. CUI on the workstation (already running).
2. SS in a browser.
3. 3DE, SE, MO and PF natively on the workstation, from their demos or trials.
4. The M1 Mac for TD, MAX, RES, MEL, RX, SL and SA.
5. The Windows VM for TD, MAX and RES (under Wine on the workstation they stop before their main window) and for PS and GS; VV already runs under Wine.

PS, GS and VV need Windows. Downloads are approved (see Decisions); installing, running and any sign-up still wait for a
maintainer's go-ahead.

## Decisions and open questions

Decided by the maintainer on 2026-12-03:

- **Name:** keep "WeaveCraft". The Cornell research tool's name is noted, and a formal trademark
  search still comes before release.
- **Windows:** a Windows VM will host the Windows-only targets (PS, GS, VV).
- **The `unsafe` boundary:** approved. `weavecraft-rt-io` may depend on cpal and a lock-free ring
  buffer (AGENTS.md §0).
- **Repository:** the GitHub repository is created later; until then everything stays local.
- **Downloads for observation:** every Windows and Linux build of the targets may be downloaded to
  the Linux workstation (official vendor sources only; kept outside the repository; no accounts are
  created on the maintainer's behalf).

Resolved on 2026-12-04:

- **The 4D-splat target (SPT)** exists: a free browser beta (4.1.0) found by the online
  research; it stays the 4D reference, with the second Splat target's 4D timeline as a stable
  second reference. WeaveCraft's own 4D container follows the open `.4dgs` format (Apache-2.0),
  never a target's internals.

Still open:

1. **Tracking targets' trials** (MO, SE, PF, 3DE) need vendor accounts; none is created on the
   maintainer's behalf.
2. **The Windows VM** for TD, MAX, RES and PS is still to be set up.

## Where WeaveCraft can do better than the targets

From users' public complaints about the targets (sources in the research notes kept outside the
repository), each answered by a design choice already in the spec:

| Complaint | WeaveCraft's answer |
|---|---|
| Most targets have no Linux build; users run them under compatibility layers that freeze | Native on Linux, macOS and Windows from one codebase |
| GPU vendor lock-in (CUDA-only training, vendor-only learned trackers) | wgpu on Vulkan, Metal and DX12; portable inference (burn or candle on wgpu) before vendor providers |
| Crashes and audio crackle in long live sessions | The never-crash rules, an audio clock that never allocates, bounded queues, watchdogged GPU jobs |
| Export round trips between tracker, compositor, DAW and splat trainer break | One document: the solved camera, lens, splat training and live output share it |
| Activation managers, online licence checks, edition-gated scripting and CLI | Open, offline, no activation; CLI and MCP in every build |
| No agent control, or agent control limited to part of the app | MCP over the same command bus as the GUI, sharing undo |
| Third-party extensions run arbitrary code and updates break saved work | Sandboxed, versioned node packages (phase 8); a versioned, migrated file format |
| Browser memory ceilings on large splat scenes | Native, streamed, out-of-core splat storage (phase 6) |
| Steep learning curves | One selection model, timeline, node browser and help system across five workspaces; templates |
| Cross-domain work needs several apps | Audio-reactive splats, Foley driven by tracking or physics, live spectral repair, a solved camera driving projection mapping: all one graph (the templates show four of them) |

## Implementations to use (licences checked 2026-12-04)

Only permissive licences on the allowlist. GPL, LGPL and non-commercial work is listed only so it is
avoided (its code is never read).

| Area | Use | Licence |
|---|---|---|
| Real-time I/O | cpal (audio devices), rtrb or ringbuf (lock-free queues), midir and wmidi (MIDI), rosc (OSC), sacn and artnet_protocol (lighting) | MIT / Apache-2.0 |
| Plugins | CLAP with clack; the VST3 SDK (MIT since 3.8) | MIT, MIT/Apache-2.0 |
| Video | HAP (GPU-decoded intra-frame video, the codec row), rav1d or dav1d and openh264 for decode, mp4 for demux; ffmpeg only as a separate user-installed tool | BSD-2 / MIT |
| Splat | Brush (Rust + wgpu trainer and viewer) as the training reference or dependency; SPZ and SOG formats; the `.4dgs` container (`fourdgs` crate); gsplat's published strategies (MCMC densification) | Apache-2.0 / MIT |
| Track | KLT and inverse-compositional homography from the papers; nalgebra with levenberg-marquardt or argmin for solves; the COLMAP text format for camera interchange; RAFT, TAPIR and SAM 2 as optional models | Apache-2.0 / MIT / BSD-3 |
| Spectral | pYIN (pyin crate) after the YIN node; realfft and rubato; Signalsmith Stretch; Demucs and DeepFilterNet as optional models; Basic Pitch for audio-to-MIDI | MIT / Apache-2.0 |
| Foley | Modal synthesis and physically informed stochastic models from the papers (used for the first impact, footstep and rain nodes); fundsp building blocks | papers / MIT-Apache |
| Avoid | Ableton Link (GPL; write a clean-room sync over MIDI clock and OSC), Rubber Band, aubio, libltc (implement LTC from SMPTE 12M), CoTracker and the original 3DGS rasteriser (non-commercial), ffmpeg bindings | — |

## API gaps found in craft-libs

| Library | Gap | Workaround now | Proposal |
|---|---|---|---|
| craft-audio-dsp | The planned FFT is crate-private (`pub(crate) mod fft`) | a small radix-2 FFT in `weavecraft-nodes` (`fft.rs`) and the same copy in `weavecraft-spectral` | make `fft` public; WeaveCraft then drops its copy |
| craft-audio | `pcm_export::SampleFormat` duplicates the crate-root `SampleFormat` with fewer variants | use the module's enum | one enum, or a `From` between them |

## Progress log

| Date | What landed |
|---|---|
| 2026-12-03 | Phase-1 skeleton; SPEC, ROADMAP and parity map v0 |
| 2026-12-04 | Parity map v0.1: 31 rows found from UI captures and the targets' shipped manuals |
| 2026-12-04 | Engine core, first pass: node registry in every family, the multi-rate scheduler, six templates, node editor, library, inspector and live preview; CLI and MCP render to WAV and PNG; parity map v0.2 (+70 rows from online research) |
| 2026-12-04 | M1 gate: `cargo xtask ci` green (fmt, clippy, tests, layers, parity, progress, assets, licences) with dark and light screenshots |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-03 | major | First version, expanded from the design doc |
