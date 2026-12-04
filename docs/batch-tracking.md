# Headless batch tracking

`weavecraft-cli track` runs documents with no window, for render farms, CI and scripts.

```text
weavecraft-cli track <file.weave>... [--seconds S] [--max-bad N] [--strict]
                     [--report out.json] [--exr out.exr] [--stmap out.exr]
weavecraft-cli marker <id> <out.png>
```

Each document runs for `--seconds` (default 4). Every *Track Error Browser* node in it reports
its tracks; a track is bad when its worst frame-to-frame jump is above the node's limit.

| Exit code | Meaning |
|---|---|
| 0 | tracked; no more than `--max-bad` (default 0) bad tracks |
| 1 | a file could not be read, an output could not be written, or the arguments were wrong |
| 3 | more than `--max-bad` bad tracks |
| 4 | nothing was tracked: no Track Error Browser node, or it saw no tracks |
| 5 | the graph reported warnings and `--strict` was given |

With several documents the exit code is the highest one any of them gave. The JSON summary goes to
standard output and, with `--report`, to a file; it lists each document's frames, tracks, bad
tracks (worst first) and warnings.

`--exr` writes the layers of the document's *Matte Layers* node as one multi-layer EXR
(`matte1.R`, `matte1.G`, `matte1.B`, `matte1.A`, and so on; the matte is the alpha).
`--stmap` writes the first *Lens Distortion* node's ST-map as a plain R, G, B, A EXR: red is the
source column, green the source row counted from the bottom, alpha 0 where the source is outside
the frame.

## Example script

```sh
#!/bin/sh
# Track every shot; stop the farm job if any shot has bad tracks.
weavecraft-cli track shots/*.weave --seconds 10 --max-bad 2 --report tracking.json
case $? in
  0) echo "tracks are good" ;;
  3) echo "bad tracks: see tracking.json"; exit 1 ;;
  4) echo "a shot tracked nothing"; exit 1 ;;
  *) echo "tracking failed"; exit 1 ;;
esac
```
