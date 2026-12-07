# Host scripts

Scripts that run inside other programs and drive a running `weavecraft-cli serve` over HTTP
(see "Host scripts" in [docs/user-guide.md](../docs/user-guide.md)). They are not part of the app
build: each runs in its host's own language, uses only that host's standard library, and talks to
the server's `/tool/render` and `/command` endpoints. Licence: MIT OR Apache-2.0, like WeaveCraft.

| Host | Kind | File | Does | Run against the server |
|---|---|---|---|---|
| Blender 4.2+ | Editor | `blender/weavecraft_render.py` | Renders to the scene length or to timeline markers; adds sound strips to the Video Sequencer | Yes: Blender 5.0.1, headless and as an add-on operator (2026-12-08) |
| Godot 4.4+ | Engine | `godot/weavecraft_remote.gd` (+ `weavecraft_render_cli.gd` to run it headless) | Renders to a length or markers, returns `AudioStreamWAV`, sets parameters | Yes: Godot 4.7.2, headless, streams played in an `AudioStreamPlayer` (2026-12-08) |
| REAPER | DAW | `reaper/weavecraft_render.lua` | Renders to the time selection or the markers inside it; inserts the files on the selected track | Not yet: no REAPER on the machines at hand |

Start the server with the folder the sounds go to as its write root:

    weavecraft-cli serve --automation-read-root DIR --automation-write-root OUT patch.weave

The paths the scripts send must lie inside `OUT`. The server renders at most 60 s at a time.
