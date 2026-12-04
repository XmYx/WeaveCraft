# WeaveCraft roadmap

**Stage: phase 1 (skeleton)** · next: phase 2, engine core

> **Last reviewed:** 2026-12-03 · **Last updated:** 2026-12-04 · **Change:** major (first version) · **Target:** see docs/target-app-parity.md

Build the engine and the Live workspace first, then add one workspace at a time, and ship nothing
as "done" until its parity rows are counted. Phases run in order; each ends with a **gate**, a
check that is run and recorded, not claimed. What each piece is lives in [SPEC.md](SPEC.md); the
counted score lives in [target-app-parity.md](target-app-parity.md).

## Headline numbers

| | Value | Kind |
|---|---|---|
| Parity rows (v0.1 map) | 95 in five areas, all missing | counted (`cargo xtask parity`) |
| Weighted parity | 0.0 % | counted |
| Area weights | Live 30 · Spectral 25 · Track 20 · Splat 15 · Foley 10 | decided |
| Crates in the tree | 5 engine crates, 2 apps, xtask | counted |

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

### Next milestone: engine core (M2), in slices

1. **Scheduler skeleton.** `weavecraft-sched`: compile each clock's sub-graph into a flat plan, a
   node trait with a `process` per clock, plan swap at block boundaries; tests on a fake clock.
2. **Crossings.** Bounded SPSC rings and double buffers per SPEC §2.2, with drop counters and
   property tests (no allocation on the consumer side, checked with a counting allocator in tests).
3. **Audio I/O.** `weavecraft-rt-io` on cpal and a lock-free ring (the named `unsafe` boundary,
   approved 2026-12-03); device choice in settings; xrun counter in the status bar.
4. **First nodes.** Oscillator, gain, filter (craft-audio-dsp), LFO, envelope, MIDI in, OSC in and
   out, output.
5. **Render clock.** `weavecraft-gpu` on craft-gpu/wgpu: a WGSL shader node, a texture output
   viewer in the Output panel.
6. **Node editor.** Draw nodes, ports by kind and clock, wires; add, connect, move and delete
   through commands; keyboard paths and kittest tests.
7. **Transport.** craft-time ticks, play/stop, BPM.
8. **Agents.** MCP: node-family discovery, transport, render-to-PNG; craft-control link to a
   running window.
9. **Gate.** The three-clock graph under load for 30 minutes; numbers in docs/performance.md.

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

Still open:

1. **Splattic 4.0.** The design doc names it as the 4D-splat target, but it was not found in a
   public search. Is there a URL, or should another 4D-splat editor replace it?

## Progress log

| Date | What landed |
|---|---|
| 2026-12-03 | Phase-1 skeleton; SPEC, ROADMAP and parity map v0 |
| 2026-12-04 | Parity map v0.1: 31 rows found from UI captures and the targets' shipped manuals |
| 2026-12-04 | M1 gate: `cargo xtask ci` green (fmt, clippy, tests, layers, parity, progress, assets, licences) with dark and light screenshots |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-03 | major | First version, expanded from the design doc |
