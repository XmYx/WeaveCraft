# Attribution

Every asset in this repository is listed here with its author, source and licence; `cargo xtask
assets` checks that each file under `assets/`, `docs/images/` and `docs/brand/` has a row. No
asset comes from any of the target apps named in docs/target-app-parity.md.

## In this repository

| Asset | Author | Source | Licence | Used for |
|---|---|---|---|---|
| `docs/images/weavecraft-live-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Live workspace, the Audio-Reactive Visuals template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-live-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Live workspace, the Audio-Reactive Visuals template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-foley-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Foley workspace, the Bouncing Ball template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-foley-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Foley workspace, the Bouncing Ball template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-spectral-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Spectral workspace, the Spectral Clean-up template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-spectral-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Spectral workspace, the Spectral Clean-up template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-track-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Track workspace, the Camera Solve template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-track-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Track workspace, the Camera Solve template playing; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-splat-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Splat workspace, the Splat Orbit template and the built-in sample scene; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-splat-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Splat workspace, the Splat Orbit template and the built-in sample scene; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-ai-dark.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, dark theme): Live workspace with AI Depth, AI Select and AI Image nodes added to the visuals template, and the Models Needed window; our own templates only | MIT OR Apache-2.0 | README, user guide |
| `docs/images/weavecraft-ai-light.png` | WeaveCraft contributors | Screenshot of WeaveCraft (`weavecraft --screenshot`, light theme): Live workspace with AI Depth, AI Select and AI Image nodes added to the visuals template, and the Models Needed window; our own templates only | MIT OR Apache-2.0 | README, user guide |

The app mark is drawn in code (`apps/weavecraft/src/app.rs`). The screenshots are regenerated
with the release screenshot step (each workspace with its demo template, dark and light); the
fonts in them are the suite's craft-fonts faces, under their own licences (below).

## Bundled through dependencies

egui's default fonts (through eframe's `default_fonts`), under their own licences (OFL-1.1, Ubuntu-font-1.0, …).

## Embedded at build time from craft-fonts (`CRAFT_FONTS_DIR`)

When the build sets `CRAFT_FONTS_DIR`, the faces in that craft-fonts checkout's
`fonts/manifest.txt` are embedded, each under the licence the manifest records.
