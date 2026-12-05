# Screenshots

The README and user guide screenshots: each workspace with its demo template, in the dark and
light suite themes, from a 1600×1000 window, made by the app's own screenshot step (`weavecraft --screenshot`)
with the release fonts (`CRAFT_FONTS_DIR` set to a craft-fonts checkout). Only our own templates
and the built-in sample splat scene appear in them; `ATTRIBUTION.md` lists each file.

```
weavecraft [--light] --screenshot docs/images/weavecraft-live-<mode>.png     --workspace live     --template visuals  --play
weavecraft [--light] --screenshot docs/images/weavecraft-foley-<mode>.png    --workspace foley    --template foley    --play
weavecraft [--light] --screenshot docs/images/weavecraft-spectral-<mode>.png --workspace spectral --template spectral --play
weavecraft [--light] --screenshot docs/images/weavecraft-track-<mode>.png    --workspace track    --template solve    --play
weavecraft [--light] --screenshot docs/images/weavecraft-splat-<mode>.png    --workspace splat    --template splat    --play
weavecraft [--light] --screenshot docs/images/weavecraft-ai-<mode>.png       --workspace live     --play ai.weave
```

`ai.weave` is the `visuals` template (`weavecraft-cli new ai.weave --template visuals --title "AI Nodes"`)
with an AI Depth, an AI Select and an AI Image node added after the Feedback node through the MCP
tools (`add_node`, `connect`, `save`). On a machine without those models, the Models Needed window
opens over it, as in the shot.
