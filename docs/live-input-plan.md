# Live input, part two: capture cards, streams, screens and files

> **Status:** plan, 2026-12-04. Parity rows: "Capture-card input (SDI and HDMI) with embedded audio
> and timecode" and "Stream sources: network video over open protocols …, screen and window
> capture, and files played as live sources" (`docs/target-app-parity.md`, P1, user request of
> 2026-12-04). Builds on live input slices 1 to 4: `weavecraft-rt-io` (audio clock, device
> callbacks, camera feeds), the Live Audio In and Live Camera In nodes, `Runner::set_live_input`
> and `Runner::set_live_video`, and the device manager (device watch, reconnect, devices saved
> with the document through `SetDevices`).

## One shape for every source

Every new source is a **live video source** (one of the eight a Live Camera In node picks by
number) and, when it carries sound, a **live audio source**. Each runs on its own thread inside
`weavecraft-rt-io`, decodes to a linear-light texture and interleaved float audio, and hands
them over exactly as a camera does today:

- pictures through a three-slot lock-free ring, newest first (the render clock never waits);
- sound through the audio clock's input ring (`InputSide`), resampled to the document rate when
  the source's clock differs, with drift corrected by a slow resampling-ratio servo on the ring's
  fill level;
- timecode (when the source has one) as a `Timecode` value stamped on each frame and block,
  readable by a new Live Timecode node (Control clock: hours, minutes, seconds, frames and a
  locked flag) and usable to chase the transport.

`CameraFeed` becomes one implementation of a small `VideoSource` trait (`latest()`, `mode()`,
`frames()`, `dropped()`, `lost()`, `audio()`), so the Devices pane, the device watch and the
reconnect logic serve every kind. `CameraSetting` in the document grows a `kind` field (camera,
capture card, stream, screen, file) and a `url` for streams and files; old documents read as
cameras.

## 1. Capture cards (SDI and HDMI), embedded audio and timecode

| Step | What | How | Licence check |
|---|---|---|---|
| 1a | USB and PCIe HDMI or SDI cards that present as UVC, V4L2, Media Foundation or AVFoundation devices | already work as cameras (slice 3); list them under "Capture cards" when the platform says so, add 10-bit (`P010`, `v210`) and `UYVY` to `to_image` | none new |
| 1b | Their embedded audio | these cards expose a USB audio (UAC), ALSA, WASAPI or Core Audio device of the same name: pair it with the video source and feed it through the input ring | none new |
| 1c | Professional SDI cards with ancillary data | AJA's NTV2 SDK (`libajantv2`, MIT since 2021) through a small shim built only with a `capture-aja` feature; frames, 16 channels of embedded audio and VITC/ATC timecode (SMPTE ST 12-1 and 12-2) come from the card | MIT, on the allowlist. Blackmagic's DeckLink SDK is proprietary: out, like NDI |
| 1d | Timecode without a card that reads it | an LTC decoder (SMPTE ST 12-1 biphase mark code, an open standard) on any audio channel: the Live Timecode node gets an "LTC from input channel" choice; our own code, property-tested with hostile audio | none |

Tests: `to_image` gains the new pixel formats with hostile frames; the LTC decoder reads
generated LTC at ±10% speed and in reverse, and never panics on noise; the AJA path sits behind
a feature with a fake device for CI.

## 2. Stream sources over open protocols

Licences below were checked on crates.io on 2026-12-04.

| Step | Protocol | Crate | Licence | Decode |
|---|---|---|---|---|
| 2a | RTSP (cameras, encoders, media servers) | `retina` 0.4 (pure Rust client) | MIT OR Apache-2.0 | H.264 and H.265 through craft-video's decoders; AAC and Opus through craft-audio |
| 2b | SRT (contribution links, broadcast encoders) | `srt-tokio` and `srt-protocol` 0.4 (pure Rust) | Apache-2.0 | MPEG-TS through craft-media's `mpegts` demuxer, then as 2a; caller and listener modes; the passphrase comes from the user, is kept in the OS keychain and never saved in the document |
| 2c | WebRTC (browsers, phones, WHIP and WHEP endpoints) | `str0m` 0.26 (sans-IO, pure Rust) | MIT OR Apache-2.0 | VP8, VP9, AV1 and H.264 through craft-video, Opus through craft-audio; WHEP to pull a stream, WHIP to receive one |
| 2d | An open network-video standard | SMPTE ST 2110-20 and -30 (uncompressed video and PCM over RTP, an open standard) on a LAN, described by SDP; the open-source Open Media Transport once its licence and specification are confirmed stable | the standard: none; OMT: to check before adding | 2110-20 pixel groups to textures, 2110-30 PCM to the input ring, PTP time stamps to timecode |

All network sources share a jitter buffer sized in the pane (latency against smoothness), a
reconnect loop with back-off that the device manager shows, bounded memory (`weavecraft_core::limits`
caps on frame size, buffered bytes and stream count) and the single "network off" switch of the
cloud-model row: no source connects while it is off. Every URL, SDP and packet is hostile input,
so the parsers and depacketizers get property tests.

## 3. Screen and window capture

| Platform | API | Crate | Licence |
|---|---|---|---|
| Windows | Windows Graphics Capture | `xcap` 0.9 | Apache-2.0 |
| macOS | ScreenCaptureKit | `xcap` 0.9 | Apache-2.0 |
| Linux (Wayland) | xdg-desktop-portal ScreenCast and PipeWire | `ashpd` 0.14 for the portal; the PipeWire stream through `xcap` where it supports it | MIT |
| Linux (X11) | XShm and XComposite | `xcap` 0.9 | Apache-2.0 |

The pane lists displays and windows (by title) as sources; capture runs at a chosen rate on its
own thread; a window that closes waits to come back, like an unplugged camera. The user grants
the operating system's permission, and WeaveCraft never captures without an explicit Start.

## 4. Files as live sources

A file source plays a video or audio file as if it were a device: craft-media demuxers (MP4 and
MOV, Matroska and WebM, MPEG-TS, MXF, AVI), craft-video decoders and craft-audio decoders,
decoding ahead on its own thread into the same rings. It loops or holds at the end, follows the
transport when "follow transport" is on (a transport jump seeks), and otherwise free-runs at its
own rate like a camera. Image sequences come from the media list (`AddMedia` with kind
sequence).

## 5. Order of work and size

1. `VideoSource` trait, source kinds in `CameraSetting`, 10-bit and UYVY formats, paired
   embedded audio (1a, 1b). Small; turns the capture-card row to P for UVC-class cards.
2. LTC decoder and the Live Timecode node (1d). Small.
3. Files as live sources (4). Medium; most of the code is in craft-libs already.
4. RTSP, then SRT (2a, 2b). Medium each.
5. Screen and window capture (3). Medium.
6. WebRTC WHEP and WHIP (2c). Large.
7. AJA SDI with ancillary timecode (1c) and ST 2110 (2d). Large; needs hardware on the test
   bench and a network with PTP.

The later-stage output rows (multi-display output with frame lock, NVLink peer copies, DMX and
lighting protocols, PJLink and video-over-IP outputs) follow these, as the board says.

## What stays out

- NDI: its SDK is proprietary.
- Blackmagic DeckLink: its SDK is proprietary.
- GPL or LGPL capture code (for example FFmpeg builds with GPL parts, or GStreamer plugins under
  GPL or LGPL): not read and not linked.
