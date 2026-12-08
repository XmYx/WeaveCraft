# WeaveCraft host script for Blender (4.2 or later): renders the sound of a running
# `weavecraft-cli serve` to the scene's length, or to its timeline markers (one file per
# region), and lays the files into the Video Sequencer as sound strips.
#
# Start the server first, with the folder the sounds go to as its write root:
#   weavecraft-cli serve --automation-read-root DIR --automation-write-root OUT patch.weave
#
# In Blender: install this file as an add-on (Edit > Preferences > Add-ons > Install from
# disk), then Sequencer > Add > WeaveCraft Sound. Or run it without the interface:
#   blender -b scene.blend --python weavecraft_render.py -- --out OUT [--url URL] [--markers] [--save]
#
# Licence: MIT OR Apache-2.0, like WeaveCraft. Only the Python standard library and bpy are used.

import json
import os
import sys
import urllib.error
import urllib.request

bl_info = {
    "name": "WeaveCraft Sound",
    "author": "WeaveCraft contributors",
    "version": (0, 1, 0),
    "blender": (4, 2, 0),
    "location": "Sequencer > Add > WeaveCraft Sound",
    "description": "Render a running WeaveCraft patch to the scene length or its markers",
    "category": "Sequencer",
}

DEFAULT_URL = "http://127.0.0.1:7700"
# the server renders at most this much at once
MAX_SECONDS = 60.0


class WeaveError(Exception):
    pass


def call(url, tool, args, timeout=120):
    """POST /tool/<tool> with JSON `args`; the parsed answer, or WeaveError with the server's reason."""
    req = urllib.request.Request(
        url.rstrip("/") + "/tool/" + tool,
        data=json.dumps(args).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            body = r.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        raise WeaveError(e.read().decode("utf-8", "replace") or str(e)) from None
    except (urllib.error.URLError, OSError) as e:
        raise WeaveError("WeaveCraft is not answering at %s (%s); start `weavecraft-cli serve`" % (url, e)) from None
    try:
        return json.loads(body)
    except ValueError:
        return {"text": body}


def safe_name(name):
    return "".join(c if c.isalnum() or c in "-_" else "_" for c in name)[:40]


def render_scene(scene, url, out_dir, use_markers):
    """Renders and adds the strips; returns the list of (file, frame) it laid in."""
    fps = scene.render.fps / scene.render.fps_base
    start, end = scene.frame_start, scene.frame_end
    seconds = (end - start + 1) / fps
    if seconds > MAX_SECONDS:
        raise WeaveError("the scene is %.1f s long; WeaveCraft renders up to %.0f s at a time" % (seconds, MAX_SECONDS))
    wav = os.path.join(os.path.abspath(out_dir), "weavecraft_%s.wav" % (safe_name(scene.name) or "scene"))
    placed = []
    if use_markers:
        marks = sorted({(m.frame - start) / fps for m in scene.timeline_markers if start <= m.frame <= end})
        marks = [m for m in marks if m > 1e-6]
        if not marks or marks[-1] < seconds - 1e-6:
            marks.append(seconds)
        call(url, "render", {"markers": marks, "wav": wav})
        stem, _ = os.path.splitext(wav)
        bounds = [0.0] + marks
        for i in range(len(marks)):
            placed.append(("%s_%02d.wav" % (stem, i + 1), start + int(round(bounds[i] * fps))))
    else:
        call(url, "render", {"seconds": seconds, "wav": wav})
        placed.append((wav, start))
    ed = scene.sequence_editor_create()
    strips = getattr(ed, "strips", None)
    if strips is None:  # Blender before 4.4
        strips = ed.sequences
    channel = 1 + max([s.channel for s in strips] or [0])
    for path, frame in placed:
        if not os.path.exists(path):
            raise WeaveError("WeaveCraft did not write %s" % path)
        strip = strips.new_sound(os.path.splitext(os.path.basename(path))[0], path, channel, frame)
        strip.name = os.path.splitext(os.path.basename(path))[0]
    return placed


try:
    import bpy
except ImportError:  # outside Blender only `call` is usable
    bpy = None

if bpy is not None:

    class SEQUENCER_OT_weavecraft_sound(bpy.types.Operator):
        """Render the WeaveCraft patch to the scene length (or its markers) and add the sound"""

        bl_idname = "sequencer.weavecraft_sound"
        bl_label = "WeaveCraft Sound"
        bl_options = {"REGISTER", "UNDO"}

        url: bpy.props.StringProperty(name="Server", default=DEFAULT_URL)
        out_dir: bpy.props.StringProperty(name="Write folder", subtype="DIR_PATH", description="The server's automation write root")
        markers: bpy.props.BoolProperty(name="One file per marker region", default=False)

        def execute(self, context):
            out = bpy.path.abspath(self.out_dir) if self.out_dir else ""
            if not out:
                self.report({"ERROR"}, "Choose the server's write folder")
                return {"CANCELLED"}
            try:
                placed = render_scene(context.scene, self.url, out, self.markers)
            except WeaveError as e:
                self.report({"ERROR"}, str(e))
                return {"CANCELLED"}
            self.report({"INFO"}, "Added %d WeaveCraft sound strip(s)" % len(placed))
            return {"FINISHED"}

        def invoke(self, context, event):
            return context.window_manager.invoke_props_dialog(self)

    def menu(self, context):
        self.layout.operator(SEQUENCER_OT_weavecraft_sound.bl_idname)

    def register():
        bpy.utils.register_class(SEQUENCER_OT_weavecraft_sound)
        bpy.types.SEQUENCER_MT_add.append(menu)

    def unregister():
        bpy.types.SEQUENCER_MT_add.remove(menu)
        bpy.utils.unregister_class(SEQUENCER_OT_weavecraft_sound)


def main(argv):
    import argparse

    p = argparse.ArgumentParser(prog="weavecraft_render.py")
    p.add_argument("--url", default=DEFAULT_URL)
    p.add_argument("--out", required=True, help="the server's automation write root")
    p.add_argument("--markers", action="store_true", help="one file per timeline marker region")
    p.add_argument("--save", action="store_true", help="save the .blend afterwards")
    a = p.parse_args(argv)
    try:
        placed = render_scene(bpy.context.scene, a.url, a.out, a.markers)
    except WeaveError as e:
        print("WeaveCraft: " + str(e), file=sys.stderr)
        sys.exit(1)
    for path, frame in placed:
        print("WeaveCraft: %s at frame %d" % (path, frame))
    if a.save and bpy.data.filepath:
        bpy.ops.wm.save_mainfile()


if __name__ == "__main__" and bpy is not None:
    if "--" in sys.argv:
        main(sys.argv[sys.argv.index("--") + 1 :])
    else:
        register()
