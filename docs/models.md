# AI models

> **Last updated:** 2026-12-04 · the model runtime's first pass

WeaveCraft ships no model weights. A model downloads on demand, into the model folder
(`$WEAVECRAFT_MODELS`, else the data folder's `WeaveCraft/models`), only after the user agreed to
its licence; the agreement is kept in craft-ai-core's consent ledger (`consent.json` in the model
folder), one per model. Every file is pinned to the publisher's revision by URL and SHA-256, checked
after the download and again before each load. The list below is compiled into
`weavecraft_ai::card::catalog()`; a test keeps the two in step.

A model is offered only when every identifier of its licence is on the house allowlist and its
terms add no restriction (research-only, non-commercial or gated models are refused, see
`ModelCard::check`). In the app every AI feature is called "AI …"; model names appear only here.

| Id | Shown as | Capability | Model | Licence | Size | Engine | Source (pinned) | SHA-256 |
|---|---|---|---|---|---|---|---|---|
| `depth-small` | AI Depth | `video.depth` | Depth Anything V2, small (DINOv2 ViT-S/14 + DPT) | Apache-2.0 | 99 MB | Burn | [Depth-Anything-V2-Small-hf @ 5426e4f](https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/tree/5426e4f0f36572d16453bbda7a8389317b1bef99) | `3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70` |

Not offered, and why: Depth Anything V2 base and large (CC-BY-NC-4.0, non-commercial).

## Papers

- `depth-small`: L. Yang et al., *Depth Anything V2*, NeurIPS 2024 (arXiv:2406.09414); R. Ranftl,
  A. Bochkovskiy and V. Koltun, *Vision Transformers for Dense Prediction*, ICCV 2021; M. Oquab et
  al., *DINOv2: Learning Robust Visual Features without Supervision*, TMLR 2024.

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

Architectures are written from their papers over Burn's functional operations, with parameters
named exactly as the publisher's checkpoint stores them, so a `.safetensors` file loads by key with
no conversion and nothing converted is ever hosted. Each architecture's test checks every key and
shape against the published checkpoint's header (`crates/ai-burn/src/*/keys.txt`, the header's
names and shapes only, no weights) and refuses a file with a weight missing.
