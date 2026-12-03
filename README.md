<h1 align="center">WeaveCraft</h1>

<p align="center"><strong>One real-time node engine, five workspaces: Live, Spectral, Track, Foley and Splat.</strong></p>

WeaveCraft is an open-source ArtCraft app, written in pure Rust. It weaves audio, video, AI and
geometry into one graph. Every node runs on its own clock (audio, control, physics, render or AI),
and every workspace edits the same document, so a tracked shot, a cleaned sound and a live visual
can feed each other.

> [!NOTE]
> **Stage: phase 1 (skeleton).** The shell, the theme, the five empty workspaces, the document model
> with undo, the CLI and an MCP stub are in place; the real-time engine is the next milestone. See
> [docs/ROADMAP.md](docs/ROADMAP.md).

## What works today

- The window opens in the suite theme (craft.artcraft, dark or light, following the suite
  selection), with a docking shell and a workspace switcher (Ctrl+1–5).
- Documents (`.weave`) with a typed node graph, edited through commands with undo and redo.
- `weavecraft-cli new | info | run | mcp`: create, inspect and edit documents from JSON-lines
  command files, and serve MCP tools on stdio.

## Getting started

```
cargo run -p weavecraft                     # the app
cargo run -p weavecraft -- --light --workspace spectral
cargo run -p weavecraft-cli -- new set.weave
cargo xtask ci                              # every gate
```

Rust 1.95 or later. Set `CRAFT_FONTS_DIR` to a craft-fonts checkout for the suite's interface
font.

## Documents

- [docs/SPEC.md](docs/SPEC.md): the engine model, the format, commands, workspaces, crates and UI.
- [docs/ROADMAP.md](docs/ROADMAP.md): phases, gates, milestones and risks.
- [docs/target-app-parity.md](docs/target-app-parity.md): the counted parity map.
- [AGENTS.md](AGENTS.md): rules for agents and contributors.

## License and credits

MIT OR Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)); see
[NOTICE](NOTICE) and [ATTRIBUTION.md](ATTRIBUTION.md).
