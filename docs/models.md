# AI models

> **Last updated:** 2026-12-04 · the model runtime's first pass

WeaveCraft ships no model weights. A model downloads on demand, into the model folder
(`$WEAVECRAFT_MODELS`, else the data folder's `WeaveCraft/models`), only after the user agreed to
its licence; the agreement is kept in craft-ai-core's consent ledger (`consent.json` in the model
folder), one per model. Every file is pinned to the publisher's revision by URL and SHA-256, checked
after the download and again before each load. The list below is compiled into
`weavecraft_ai::card::catalog()`; a test keeps the two in step.

Every model has a family (image generation and editing, upscaling, depth, segmentation, video,
audio and music, speech, text, 3D) and a weight licence. A model whose licence is fully on the
house allowlist with no added terms is open: it needs only the download agreement. A
**restricted** model is one whose licence is outside the allowlist or restricts use
(non-commercial, research-only, OpenRAIL, community or custom terms). It is listed with its
licence label, link and key restrictions, and downloads only after the user accepts its licence
for that model in the app (approved by the maintainer on 2026-12-04, docs/SPEC.md §8). The
acceptance is kept in the app settings (`model-licences.json`). The CLI and MCP never accept a
licence. Gated models (an account is required) are not offered. In the app every AI feature is called "AI …"; model names appear only here.

| Id | Shown as | Capability | Model | Licence | Size | Engine | Source (pinned) | SHA-256 |
|---|---|---|---|---|---|---|---|---|
| `depth-small` | AI Depth | `video.depth` | Depth Anything V2, small (DINOv2 ViT-S/14 + DPT) | Apache-2.0 | 99 MB | Burn | [Depth-Anything-V2-Small-hf @ 5426e4f](https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/tree/5426e4f0f36572d16453bbda7a8389317b1bef99) | `3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70` |
| `select-fast` | AI Select (fast) | `video.segment` | SlimSAM-50 (pruned Segment Anything, ViT-B depth, 384 wide) | Apache-2.0 | 112 MB | Burn | [slimsam-50-uniform @ 2a26992](https://huggingface.co/nielsr/slimsam-50-uniform/tree/2a2699253149cf2eaf4097f9ff925ce41df4a2b9) | `c6146291d993f315ae1951e1209555d6c9dea1404546dc54edbc3f15fb1d8e69` |
| `select` | AI Select | `video.segment` | Segment Anything, ViT-B | Apache-2.0 | 375 MB | Burn | [sam-vit-base @ 70c1a07](https://huggingface.co/facebook/sam-vit-base/tree/70c1a07f894ebb5b307fd9eaaee97b9dfc16068f) | `892c410e496344e527255ccdcb2cb7244a609acb5389c7c4fdba1288f861c579` |
| `image-cats` | AI Image (cats) | `image.generate` | DDPM, LSUN cat 256 × 256 (unconditional) | Apache-2.0 | 455 MB | Burn | [ddpm-cat-256 @ 82ca0d5](https://huggingface.co/google/ddpm-cat-256/tree/82ca0d5db4a5ec6ff0e9be8d86852490bc18a3d9) | `0806be43de621861d03d96670492ea2e65943c96155b5d1c81bcc813668946a9` |
| `sep-song4` | AI Stem Separation | `audio.separate` | Hybrid Transformer source separation, four sources (vocals, drums, bass, other) | LicenseRef-Unclear-Weights (**research only**: the code is MIT, but the weights' licence is unclear because their training data included research-only sets; [licence note](https://github.com/adefossez/demucs/blob/829d21890023800713e5dd231c67e43ecc06069b/README.md#license)) | 85 MB | Burn | [HTDemucs @ cbc8a9b](https://huggingface.co/adefossez/HTDemucs/tree/cbc8a9b1a87023b7fd74e7b3412e6321c0eab003) | `d9fa14133cfcc034a6758923bb3a8ca9f8dfd0b582134643bbf83f72c17576dd` |
| `hands` | AI Hand Tracking | `video.hands` | MediaPipe Hand Landmarker, full (palm detector 192 × 192 and hand landmark network 224 × 224, 21 points per hand, 16-bit float weights) | Apache-2.0 | 8 MB | Burn, from the publisher's TFLite bundle | [MediaPipe-HandLandmarker-Full @ 74806d5](https://huggingface.co/litert-community/MediaPipe-HandLandmarker-Full/tree/74806d5014cdd5bd6ce94a80a0e4e93ae4cf2f9b) | `fbc2a30080c3c557093b5ddfc334698132eb341044ccee322ccf8bcf3607cde1` |
| `motion-flow` | AI Motion | `video.flow` | NeuFlow v2 (optical flow between two frames: CNN backbone, global matching at 1/16, refinement at 1/8, learned 8× upsampling); seeds Auto Track when its AI motion switch is on | Apache-2.0 | 37 MB | Burn | [neuflow-v2 @ 79ae2f4](https://huggingface.co/Study-is-happy/neuflow-v2/tree/79ae2f4589456d4d369aaef4955c7db5918c3436) | `db63964dc403b3ddac1ed3283ab001e36232ac0c8b73b450be722bb398347e4c` |
| `faces` | AI Face Tracking | `video.faces` | MediaPipe Face Landmarker (face detector 128 × 128 and face landmark network 256 × 256, 478 points per face, 16-bit float weights; the bundle's expression network is not used) | Apache-2.0 | 4 MB | Burn, from the publisher's TFLite bundle | [MediaPipe-FaceLandmarker @ cfb66f4](https://huggingface.co/litert-community/MediaPipe-FaceLandmarker/tree/cfb66f449dc5cb9f8dada3d52174d4cdae1c9ef1) | `64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff` |

Not in the catalogue yet: Depth Anything V2 base and large (CC-BY-NC-4.0) and the Stable
Diffusion family (OpenRAIL licences) can now be listed as restricted models, once their
architectures land in the engine. SAM 2's video memory is not used yet (single pictures only).
The other DDPM checkpoints (church, bedroom, faces) are published only as pickled PyTorch files,
which this engine does not read.

## Papers

- `depth-small`: L. Yang et al., *Depth Anything V2*, NeurIPS 2024 (arXiv:2406.09414); R. Ranftl,
  A. Bochkovskiy and V. Koltun, *Vision Transformers for Dense Prediction*, ICCV 2021; M. Oquab et
  al., *DINOv2: Learning Robust Visual Features without Supervision*, TMLR 2024.

- `select-fast`, `select`: A. Kirillov et al., *Segment Anything*, ICCV 2023; Z. Chen et al.,
  *SlimSAM: 0.1% Data Makes Segment Anything Slim*, NeurIPS 2024 (`select-fast`).
- `image-cats`: J. Ho, A. Jain and P. Abbeel, *Denoising Diffusion Probabilistic Models*, NeurIPS
  2020; sampled with DDIM (J. Song, C. Meng and S. Ermon, ICLR 2021); repainting a picture is
  SDEdit (C. Meng et al., ICLR 2022).

- `motion-flow`: Z. Zhang, A. Gupta, H. Jiang and H. Singh, *NeuFlow v2: High-Efficiency Optical
  Flow Estimation on Edge Devices*, 2024 (arXiv:2408.10161). The architecture is written in Burn
  from the paper, with the Apache-2.0 reference code read for its details. The publisher's weights
  expect BGR frames in 0..1, sides a multiple of 16; the engine works at most 768 pixels on the
  longer side and returns the motion in the picture's own pixels.

- `hands`: F. Zhang et al., *MediaPipe Hands: On-device Real-time Hand Tracking*, CV4ARVR workshop at
  CVPR 2020 (arXiv:2006.10214); V. Bazarevsky et al., *BlazeFace: Sub-millisecond Neural Face Detection
  on Mobile GPUs*, 2019 (arXiv:1907.05047), for the detector's anchors. The two graphs are run as the
  file describes them; the numbers that tie them together (anchor grid, box scales, crop size and
  shift) are the ones published with the model. Checked against a separate numpy reading of the same
  file: both graphs agree on a fixed pattern, and on a photograph of a hand the landmark graph puts
  the thumb tip, the little finger's tip and the wrist within a few pixels of where they are.

- `faces`: V. Bazarevsky et al., *BlazeFace: Sub-millisecond Neural Face Detection on Mobile GPUs*,
  2019 (arXiv:1907.05047); Y. Kartynnik et al., *Real-time Facial Surface Geometry from Monocular
  Video on Mobile GPUs*, CV4ARVR workshop at CVPR 2019 (arXiv:1907.06724). Read by the same TFLite
  reader as `hands`; the anchor grid (16 × 16 × 2 and 8 × 8 × 6), the box scale, the crop (1.5 times
  the face, turned level by the eye line) and the detector's −1..1 input range are the ones
  published with the model. Checked against a separate numpy reading of the same file: both graphs
  agree on a fixed pattern, and on a public-domain NASA portrait the detector and the landmark
  network put the nose tip, chin, eye corners and mouth corners where they are.

- `sep-song4`: S. Rouard, F. Massa and A. Défossez, *Hybrid Transformers for Music Source
  Separation*, ICASSP 2023 (arXiv:2211.08553); A. Défossez, *Hybrid Spectrogram and Waveform Source
  Separation*, MDX Workshop 2021 (arXiv:2111.03600). Checked against the MIT reference code on the
  published weights: every stem within 2.4e-4 of it on a 10-second stereo mix.

## Engine: why Burn

Models run in `weavecraft-ai-burn` on [Burn](https://github.com/tracel-ai/burn) 0.22.1 (MIT OR
Apache-2.0), on any graphics card through wgpu (Vulkan, Metal, DirectX 12) and on the processor
(ndarray) when no card answers (`WEAVECRAFT_AI_DEVICE=cpu` forces it).

- **Portable GPU.** Burn's wgpu backend runs on every vendor and OS the suite targets, and it is
  the same wgpu major (30) as craft-gpu, so the app carries one graphics stack.
- **Shared with the suite.** The suite's own engines (craft-ai-integrations' `craft-ai-engine-burn`)
  pin the same Burn release, so the build cost is shared, not added.
- **Candle** (also MIT OR Apache-2.0) was the alternative: it has CUDA and Metal but no wgpu
  backend, so on AMD and Intel cards under Linux and Windows it would run on the processor only.
- **ONNX runtimes** were set aside: ONNX Runtime is a C++ binary (an `unsafe` boundary this repo
  does not allow), and the pure-Rust ONNX readers run on the processor only.

**One model is read from a TFLite file** (decided by the maintainer on 2026-12-07): AI Hand Tracking
is published only as a TFLite bundle, so `weavecraft-ai-burn` has a small reader for that format
(`tflite.rs`). It reads the publisher's file as it is and runs its graph over Burn's operations, on
the same devices as every other model; it knows only the operations that model uses and refuses a
file with any other. No TFLite runtime is linked, and nothing is converted or hosted.

Architectures are written from their papers over Burn's functional operations, with parameters
named exactly as the publisher's checkpoint stores them, so a `.safetensors` file loads by key with
no conversion and nothing converted is ever hosted. Each architecture's test checks every key and
shape against the published checkpoint's header (`crates/ai-burn/src/*/keys.txt`, the header's
names and shapes only, no weights) and refuses a file with a weight missing.
