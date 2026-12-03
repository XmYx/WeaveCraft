# Attribution

Every asset in this repository is listed here with its author, source and licence; `cargo xtask
assets` checks that each file under `assets/`, `docs/images/` and `docs/brand/` has a row. No
asset comes from any of the target apps named in docs/target-app-parity.md.

## In this repository

| Asset | Author | Source | Licence | Used for |
|---|---|---|---|---|

No assets yet: the app mark is drawn in code (`apps/weavecraft/src/app.rs`). The app icon is a
phase-2 task.

## Bundled through dependencies

egui's default fonts (through eframe's `default_fonts`), under their own licences (OFL-1.1, Ubuntu-font-1.0, …).

## Embedded at build time from craft-fonts (`CRAFT_FONTS_DIR`)

When the build sets `CRAFT_FONTS_DIR`, the faces in that craft-fonts checkout's
`fonts/manifest.txt` are embedded, each under the licence the manifest records.
