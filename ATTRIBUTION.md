# Attribution

Every asset in this repository is listed here with its author, source and licence; `cargo xtask
assets` checks that each file under `assets/`, `docs/images/` and `docs/brand/` has a row. No
asset comes from any of the target apps named in docs/target-app-parity.md.

## In this repository

| Asset | Author | Source | Licence | Used for |
|---|---|---|---|---|
| `assets/app-icon/weavecraft.svg` | WeaveCraft contributors | Original work: draft app icon (threads woven over and under waves) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | App icon |
| `assets/app-icon/hicolor/scalable/apps/ai.storyteller.weavecraft.svg` | WeaveCraft contributors | Copy of `assets/app-icon/weavecraft.svg` under the Linux icon-theme name | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux desktop icon |
| `assets/app-icon/hicolor/16x16/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (16 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/24x24/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (24 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/32x32/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (32 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/48x48/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (48 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/64x64/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (64 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/128x128/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (128 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/256x256/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (256 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/hicolor/512x512/apps/ai.storyteller.weavecraft.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (512 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Linux icon theme |
| `assets/app-icon/weavecraft-1024.png` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (1024 px) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Large icon |
| `assets/app-icon/weavecraft.ico` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (16–256 px PNG entries) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | Windows executable and installer icon |
| `assets/app-icon/weavecraft.icns` | WeaveCraft contributors | Rendered from `assets/app-icon/weavecraft.svg` by `cargo xtask icons` (16–1024 px PNG entries) | MIT OR Apache-2.0 (`assets/app-icon/LICENSE.txt`) | macOS app icon |

The in-window app mark is drawn in code (`apps/weavecraft/src/app.rs`).

## Bundled through dependencies

egui's default fonts (through eframe's `default_fonts`), under their own licences (OFL-1.1, Ubuntu-font-1.0, …).

## Embedded at build time from craft-fonts (`CRAFT_FONTS_DIR`)

When the build sets `CRAFT_FONTS_DIR`, the faces in that craft-fonts checkout's
`fonts/manifest.txt` are embedded, each under the licence the manifest records.
