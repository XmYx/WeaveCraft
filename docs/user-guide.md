# WeaveCraft user guide

This guide walks through WeaveCraft 0.3.0 as it works today: the window and its five workspaces
(Live, Spectral, Track, Foley and Splat), the node families, the AI models, live input devices,
the command line and the MCP server for agents. Where something is partial or missing, the guide
says so where it applies, and [Known limits](#known-limits) gathers it all at the end.

Shortcuts are written for Linux and Windows. On macOS, read Cmd where this guide says Ctrl. Names
in **bold** are the labels the app shows.

## Contents

- [Getting started](#getting-started)
- [The Live workspace](#the-live-workspace)
- [The Spectral workspace](#the-spectral-workspace)
- [The Track workspace](#the-track-workspace)
- [The Foley workspace](#the-foley-workspace)
- [The Splat workspace](#the-splat-workspace)
- [Node families](#node-families)
- [AI](#ai)
- [Live input devices](#live-input-devices)
- [The command line](#the-command-line)
- [The MCP server](#the-mcp-server)
- [Known limits](#known-limits)

## Getting started

### Running the app

There are no installers yet: build from source with Rust 1.95 or later. From the repository
folder:

```
cargo run --release -p weavecraft            # the app
cargo run --release -p weavecraft-cli -- --help
```

A file name after the command opens it. Other start options:

| Option | Does |
|---|---|
| `--workspace live\|spectral\|track\|foley\|splat` | Start in this workspace |
| `--template ID` | Start from a template (see [Templates](#templates)) |
| `--play` | Start with the engine running |
| `--backdrop` | Start with the live output shown behind the node graph |
| `--app` | Open the document as a control app: its Perform controls and output only |
| `--panel ID` | Bring a panel to the front (`perform`, `console`, `learn`, …) |
| `--light` | Light mode for this run |
| `--theme ID` | Use this suite theme for this run (for example `craft.artcraft` or `craft.graphite`) |
| `--splat <FILE>` | Open a `.ply`, `.compressed.ply` or `.spz` scene in the Splat workspace |
| `--clip <FILE>` | Open an audio file as the Spectral workspace's clip |
| `--edit <FILE>` | Open an audio file in the Spectral workspace for a host program (see [Editing for a host](#editing-for-a-host)) |
| `--at <SECONDS>`, `--notify <ADDR>`, `--result <FILE>` | With `--edit`: where to open, which loopback address to tell, where Send Back writes |
| `--screenshot <PNG>` | Draw the window once to a PNG and quit |
| `--help` | Print the options |

An unknown option prints the options and exits with code 2.

Set `CRAFT_FONTS_DIR` to a craft-fonts checkout when building to get the suite's interface font.

### The window

From top to bottom:

- **The top bar**: the app mark, the menus **File**, **Edit**, **Engine**, **View**,
  **Workspace** and **Help**, then on the right the workspace switcher. Each menu row shows its
  shortcut.
  - **File**: **New**, **New from Template**, **Open File…** (Ctrl+O), **Save** (Ctrl+S),
    **Render to Files…**, **Package Project…**, **Check Models…** and **Send Back to Host** (only
    when a host opened the file).
  - **Edit**: **Undo** (Ctrl+Z), **Redo** (Ctrl+Shift+Z), **Add Node…**, **Duplicate Node**
    (Ctrl+D), **Delete Node**, **Disconnect All Wires** and **Command Search…** (Ctrl+K).
  - **Engine**: **Play** or **Stop** (Ctrl+Enter, or Space while nothing has the keyboard focus)
    and **Rewind** (Ctrl+Shift+Enter).
  - **View**: **Light Mode**, **Panels** (one box per pane: untick to close it, tick to bring it
    back), **Reset Panels**, **Node Editor** (the editor's view commands) and **Output Picture**
    (how the output is shown).
  - **Workspace**: the five workspaces.
  - **Help**: **Keyboard Shortcuts** (F1) and **Command Search…**.
- **The toolbar** under it, as icon buttons whose tooltips give the name and shortcut: **New**,
  **Open File…**, **Save**; **Undo**, **Redo**; **Rewind**, **Play** or **Stop** and the engine's
  time; **Add Node…** and **Command Search…**; at the far end any engine warnings, **Light Mode**
  and **Keyboard Shortcuts**.
- **Command Search** (Ctrl+K): a small window that finds any command, node type, template,
  workspace or pane by name. Type to filter, Up and Down to move, Enter to run, Escape to close.
- **The dock** of the current workspace (see below).
- **The status bar**: on the left the last message (what a command did, or why it was refused).
  A message longer than its room slides sideways after a moment, then starts again; hover over
  it to hold it still and read all of it in a tip. On the right the theme, the engine state (**Engine running … s** with its load, or **Engine
  stopped**), the sample rate, frame rate and BPM, and **Edited** or **Saved**.

The app starts in the theme and mode chosen in any ArtCraft app; without one it uses
`craft.artcraft`, dark.

### The docking shell

Each workspace is a dock of panes. The workspace's main view sits in the middle and is protected:
it stays docked and open, though other panes can split it. The node library (**Browser**) is on
the left, the workspace's own panes and the **Inspector** and **History** on the right, and a row
of tabs (**Graph**, **Timeline** and others) under the main view.

Drag a tab to another group or to an edge to split, float it, or close it. Each workspace keeps
its own arrangement while the app runs. **View ▸ Panels** lists every pane with a box: tick one to
bring a closed pane back where it was (a pane the workspace never showed joins the first group
that takes tabs). **View ▸ Reset Panels** puts the current workspace back to its first
arrangement.

Arrangements are kept between launches: a moment after a change, every workspace's arrangement
is written to `panels.json` in the settings folder (and again when the window closes), and the
next launch opens as the last one left off. A missing or damaged file, or a saved arrangement that
lost its main view, starts that workspace from its first arrangement.

### Workspaces

A workspace is a layout of panes over the same document, graph and undo history. Switching is
view state, not an undo step. The switcher is a row of segments in the top bar; Tab reaches it and
Space or Enter picks one.

| Workspace | Shortcut | Main view | Beside it |
|---|---|---|---|
| Live | Ctrl+1 | Graph | Output; under the view: Timeline, Perform, Dashboard, Morph Pad, Console, Monitor, Devices |
| Spectral | Ctrl+2 | Spectrogram (tabbed with Notes) | Layers, Modules; Loudness with the Inspector and History |
| Track | Ctrl+3 | Footage | Tracks |
| Foley | Ctrl+4 | Sound Models | Variations, Picture |
| Splat | Ctrl+5 | Splat View | Selection, Capture |

Every workspace also has the Browser on the left and the Inspector and History on the right. In
the four workspaces other than Live, the **Graph**, **Timeline** and **Morph Pad** sit under the
main view.

### Templates

**File ▸ New from Template** (or `--template ID`) replaces the document with a ready-made one,
unsaved, and shows its workspace.

| Id | Title | Workspace | What it is |
|---|---|---|---|
| `synth` | Step Synth | Live | A sequencer plays the poly synth through a swept filter and an echo; a scope shows the sound |
| `visuals` | Audio-Reactive Visuals | Live | A drone's loudness sizes a circle over moving noise, with feedback trails |
| `foley` | Bouncing Ball | Foley | A physics ball's contacts strike a metal impact model through a reverb; the picture follows the ball |
| `splat` | Splat Orbit | Splat | A splat cloud turns, is cleaned of floaters and is rendered, over a wind bed; also loads the sample scene in the Splat View |
| `track` | Tracked Pitch | Track | A point tracker follows a moving circle, and its position plays an oscillator |
| `solve` | Camera Solve | Track | A bumpy sheet of points turns in front of the camera; Auto Track follows it and the Camera Solve recovers the camera |
| `spectral` | Spectral Clean-up | Spectral | A noisy tone is cleaned by the spectral gate; its pitch and spectrum are shown |

`weavecraft-cli templates` lists them as JSON. (`weavecraft --help` lists six ids; `solve` works
too.)

### The graph: clocks, kinds and wires

A document is one graph of nodes. Every node runs on a **clock**, shown in the Inspector and as
the colour of its header and wires:

| Clock | Rate | Typical nodes |
|---|---|---|
| Audio | the document's sample rate (48 kHz by default), in blocks | oscillators, filters, effects, Foley models |
| Control | 1 kHz | LFOs, envelopes, maps |
| Physics | 120 Hz | the bouncing ball, particles |
| Render | the frame rate (60 fps by default) | textures, trackers, splat rendering |
| AI | its own: results arrive when ready | AI Depth, AI Select, AI Image |
| Event | when an input changes | parameters |

Each port carries one kind: audio, control, MIDI, texture, geometry, splat, events, track,
spectrum, data or any. An output feeds an input when the kinds match or one side is "any". An
input takes one wire; an output feeds many.

### Subgraphs

A **subgraph** is a node that holds a graph of its own, to tidy a large patch or to treat a group
of nodes as one. Inside it, an **Inputs** node stands for the subgraph's inputs and an **Outputs**
node for its outputs: a wire into the subgraph's input carries on from the Inputs node's output
of the same name, and whatever feeds the Outputs node leaves through the subgraph's output.

In the node editor a subgraph is drawn as a stack of two nodes:

- **Collapse to Subgraph** (Ctrl+E, the Edit menu or a node's context menu) moves the selected
  nodes into a new subgraph in their place, and selects it.
- **Open Subgraph**: double-click it, press Tab with the pointer over the editor while it is
  selected, or press Ctrl+Down. The editor then shows its inside, and a bar above it shows the way
  down from the main graph. Each step of the bar goes back out to that graph; so do **Leave
  Subgraph** (Ctrl+Up) and Escape when nothing is selected. Nodes added, pasted or dropped while a
  subgraph is open go inside it. Groups belong to the main graph.
- **Expand Subgraph** (Ctrl+Shift+E) puts its nodes back and selects them.
- The **Inspector** of a subgraph, or of the Inputs or Outputs node inside one, names it and lists
  its exposed inputs and outputs: type in a port's field to rename it, use its bin button to remove
  it with its wires, and **Add Input** or **Add Output** to add one of the kind you pick.
- Copying a subgraph (Ctrl+C, Ctrl+D, or cut) copies everything inside it; the copy is a separate
  subgraph that runs beside the original.

- **Collapse to Subgraph** moves chosen nodes (all from one graph) into a new subgraph in their
  place. Every wire that crossed the edge of the selection now goes through a new port: one input
  per outside output that fed the selection (an output that fed several of the chosen nodes is one
  input), one output per chosen output that fed the rest. Nothing about the sound or picture
  changes, and the nodes keep their parameters, links, snapshots and Perform controls.
- **Expand Subgraph** puts the nodes back where the subgraph was and joins the wires through its
  ports again. If a port of the "any" kind sits between two kinds that do not fit, the expand is
  refused and says which; disconnect that wire first.
- **Ports**: add an input or output (pick its kind), rename one, or remove one together with the
  wires on it. The Inputs and Outputs nodes cannot be deleted or copied; remove their ports
  instead.
- Subgraphs nest, up to 16 deep. They run on every clock exactly as their nodes would outside, are
  saved with the document, and each of these edits is one undo step.

From the command line or an agent, the same edits are the `collapse_to_subgraph`,
`expand_subgraph`, `add_node_in`, `rename_node`, `add_subgraph_port`, `remove_subgraph_port` and
`rename_subgraph_port` commands (`weavecraft-cli run`, or the MCP `apply` tool; `commands` lists
them with examples), and the MCP `describe` tool lists what is inside each subgraph. A file with a
subgraph needs this version of WeaveCraft or newer to open.

### Modules, components and packages

A subgraph is also a **module**: select it and the Inspector shows its **Module panel**, the inner
parameters it plays from outside. **Expose** lists every number inside it; pick one to put it on
the panel, **Hide** takes it off. Moving a panel slider moves the parameter inside, one undo step
(`set_module_panel`).

**Save as Component** (in the Inspector, under the module panel) keeps the module, its inner graph
and its panel, in the library as a `.weavecomp` file. The **Components** panel (beside the Browser)
is the palette: it lists **My components** and every installed package's components, searchable by
name or package; **Insert** puts one into the document where the editor is looking, every node in it
with a fresh id, so the same component can be used many times (`insert_component`, one undo step).

A **package** is a folder holding a `package.json` (`{"name": "Wobbles", "version": "1.0", "about":
"…"}`) and component files. Type its folder under **Package folder** and **Install Package** to
copy it into the library (each component is checked first); **Remove** takes an installed package
out after asking. The library is `weavecraft/library` in the user's settings folder. Limits:
packages are installed from a folder (not a zip or a download), and hold components only, no code;
there is no version check between packages.

### Files

Documents are `.weave` files (UTF-8 JSON). They hold the title, the transport (sample rate,
frame rate, BPM), the last workspace shown, the graph, and the extras: macros, bookmarks,
snapshots and the morph pad, favourite node types, media references and the devices the show
plays on. Saving is atomic, so a failed save leaves the previous file whole. A damaged or hostile
file is refused with a message; it never crashes the app.

- **Open File…** takes a path to a `.weave` file, a `.png` or `.wav` that a WeaveCraft render
  wrote (the graph it carries comes back as a new, unsaved document), or a package `.zip`
  (unpacked into a folder beside it, then opened). Dropping a file on the window does the same.
  The app reads at most 256 MB from such a file.
- **Save** (Ctrl+S) writes the document to its own file. A document with no file yet (a new one,
  a template, a restored render) opens **Save As** instead.
- **Save As…** (Ctrl+Shift+S) takes a path and writes the document there; that file becomes the
  document's file. A name without an extension gets `.weave`, and the window says when the file
  exists and saving will replace it.
- **Unsaved changes.** Closing the window, **New**, a template, an example, opening or dropping a
  file while the document has changes that are not in its file asks first: **Save Changes** (through
  Save As when there is no file yet, then it carries on), **Discard Changes** or **Keep Editing**.
  A new document or a template nobody has changed has nothing to lose and is not asked about.
- **Render to Files…** (Ctrl+Shift+R) runs the graph offline for a length (up to 600 seconds) and
  writes the sound to a `.wav`. **Pictures** picks what else: the last frame as one `.png`, every
  frame as a **PNG sequence**, an **OpenEXR sequence** (half-float, linear light, so values brighter
  than white are kept for grading) or a **ProRes movie** (`.mov`, ProRes 422 with the sound as
  PCM), at the **Frames per second** set. Numbered files go next to the name given
  (`shot` writes `shot_00001.png`, …). Every frame is computed however long it takes, so a light
  graph renders much faster than real time and a heavy one slower, never dropping a frame; the
  status bar says how many times real time it ran. The render runs in the background with a
  progress bar and **Cancel Render**; a cancelled movie leaves no half-written file. With **Keep the
  graph inside the files** on, the sound and the first picture carry the graph, so opening the
  render restores the patch.
- **Record Live Picture** (F9, also in the Render window) writes the live picture, as it plays, to
  a ProRes movie or a PNG or OpenEXR sequence on a thread of its own; F9 again stops and closes the
  file. When the disk cannot keep up, pictures are skipped and counted rather than slowing the
  show; a full disk stops the recording with a message. The recording has no sound: render the
  sound offline, or record it from the Spectral workspace.
- **Package Project…** writes one `.zip` with the document and every media file it lists, for
  another machine. Missing media are named in the status bar.

Every path field in the app has a **Browse…** button beside it that opens the system's file panel
(an Open, Folder or Save panel as the field needs, starting beside the path already typed); the
picked path fills the field. Typing or pasting a path still works.

**What a document keeps beside itself.** Saving `song.weave` also writes `song.weave-data/` next
to it with the parts of the workspaces that do not fit a graph: the Spectral recording and its
layers (`spectral-recording.wav`, one WAV per layer and their names, mute and solo), the Notes
clip with every note edit (`clip.json`, and `clip.wav` when the clip came from no file or its file
is gone), and the Splat workspace's scene (each object as a `.ply` with every splat, hidden ones
too, its hidden, locked and selected splats, object names and visibility, notes, cameras and the
view, in `splat-scene.json`). Opening the document reads them back, and the status bar says what
came back. A part with nothing in it writes nothing; the untouched sample splat scene is not
kept. **Package Project…** carries the folder. Not kept: the edit histories, stems and rendered
clip edits (run Separate or Render again), the open 4D clip and the Notes pane's other tracks.

Limits: the unsaved-changes question covers the document only, not the kept parts; the whole
splat scene is rewritten on every save, which takes a moment for a large scene.

### Undo and the history

Every change to the document is a command and one undo step: adding, wiring, moving and deleting
nodes, setting a parameter (one step when you let go of the slider), editing a text (one step when
the field loses focus), macros, snapshots, bookmarks, favourites and device choices. **Undo** and
**Redo** are in the toolbar and the Edit menu. The **History** pane lists every step, newest
first; click an older step to go back to it (Redo comes forward again). Two commands take more
than one step: **Disconnect All Wires** (one per wire) and **Duplicate Node** on a node with text
parameters (the node, then each text).

Some workspaces keep their own undo lists beside the document's:

- The Splat workspace: while it is shown, Undo and Redo take back scene edits first.
- The Spectral Notes pane (**Undo note edit**, **Redo note edit**) and the Modules pane
  (**Undo Edit**).

The undo history is not saved with the document.

### Keyboard and accessibility

| Keys | Does |
|---|---|
| Ctrl+1 … Ctrl+5 | Switch to Live, Spectral, Track, Foley, Splat |
| Ctrl+Z, Ctrl+Shift+Z | Undo, Redo |
| Ctrl+S, Ctrl+O | Save, Open File… |
| Ctrl+Enter, or Space with nothing focused | Play or stop |
| Ctrl+Shift+Enter | Rewind |
| Ctrl+K | Command Search |
| Ctrl+D | Duplicate the selected nodes |
| Ctrl+A, Escape | Select all nodes, select none (in the Graph) |
| Ctrl+X, Ctrl+C, Ctrl+V | Cut, copy and paste nodes (in the Graph) |
| Ctrl+G, Ctrl+Shift+G | Group the selected nodes, ungroup the selected group |
| F1 | The shortcut overlay: the keys of where you are |
| Q (hold or tap), middle click | The radial menu |
| F6, Shift+F6 | Give the panel keys to the next or previous panel |
| Menu key, Shift+F10 | The context menu of the focused item |
| Tab, Shift+Tab | Move between controls |
| Tab with the pointer over the node editor and nothing focused | Find Node at Pointer |

The Graph, Notes, Morph Pad, Splat View and Modules panes have keys of their own, described in
their sections.

### Keys by context, the shortcut overlay and radial menus

Every command has a shortcut, and each shortcut listens in one place: everywhere, in one
workspace, in the node editor, or in one panel. The panel that has the keys is the one the
pointer last moved into or that last took the focus; F6 and Shift+F6 move the keys to the next
or previous panel, and the status bar says which. When two places could hear the same key, the
panel wins, then the workspace, then the window. Keys with Ctrl or Alt work while you type in a
field only when they listen everywhere; plain letters never do.

**F1** opens the shortcut overlay: the keys of the panel and workspace you are in, grouped by
where they listen. Type to search by name or by key ("alt+t"). **Every workspace and panel**
lists them all, yours first. F1 or Escape closes it.

The overlay is also the shortcut editor. **Change** beside a command waits for the next key you
press (with its modifiers; Escape cancels) and gives it to the command, unless another key that
can listen at the same time already has it: then the status bar names that one and nothing
changes. A changed command gets **Reset**; **Reset All Keys** puts every command back on its own
key. Your keys are kept in `shortcuts.json` in the settings folder; menus, tooltips and this list
show them. The keys outside the command table (Space, Escape, the Menu key) cannot be changed.

**Q** opens a radial menu around the pointer with the tools of the panel that has the keys.
Hold Q, point at a slice and let go to run it; or tap Q and pick with the pointer, the arrow
keys and Enter, or the slice's number (1 … 9, 0). A middle click (without dragging) opens it
too. In the node editor the first slice, **Add Node**, opens a ring of node families; a family
opens the node search filtered to it. Escape steps back out of an inner ring, then closes the
menu; a press outside closes it. Each slice is a menu item for screen readers, named by its
label and number.

| Where | Keys |
|---|---|
| Everywhere | Ctrl+N New, Ctrl+O Open, Ctrl+S Save, Ctrl+Shift+S Save As, Ctrl+Shift+R Render, Ctrl+Shift+P Package, Ctrl+Shift+M Check Models, Ctrl+Shift+L Light Mode, Ctrl+Shift+0 Reset Panels, Ctrl+Shift+O Output Window, Ctrl+Shift+F Full Screen Output, F8 Step One Block, F11 Control App View |
| Node editor | Shift+A Add Node, Tab Find Node at Pointer, Delete, Shift+X Disconnect All Wires, F Fit View, Shift+F Frame Selected, + − 0 zoom, W wires, M minimap, B backdrop, G snap, V node viewers |
| Spectral workspace | Alt+P Play Recording, Alt+Shift+P Play Selection, Alt+S Select Similar, Alt+D Deselect, Alt+Enter Apply Module, Alt+Z Undo Spectral Edit, Alt+1 … 9 presets |
| Track workspace | Alt+F Fit Footage, Alt+O Show tracks, Alt+N Track Numbers, Alt+T Track Trails, Alt+L Select Camera Solve, Alt+X Export cameras |
| Foley workspace | Alt+R Render Variations |
| Splat workspace | Alt+O Orbit, Alt+S Select, Alt+M Measure, Alt+N Note tool |
| Splat View panel | F Frame All, A Select All, D Select None, I Invert, H Hide, L Lock, Delete |
| Notes panel | Arrows, S split, J join, R reject, O / Shift+O partial |

Every control, node, port and drawn surface publishes a role and a name through the platform's
accessibility tree: the workspace segments are radio buttons ("Live workspace"), each node is a
button ("Oscillator node"), each port is a button ("Oscillator output out"), and a node in trouble
carries a mark named with its problem. Automated UI tests press keys and run with the
accessibility check on; that is not the same as a test with every screen reader, so please report
what does not work for you.

Each resize handle on a node or a group is a splitter named for its edge ("Resize Oscillator:
right edge"), and each group title is a button ("Group 1 group").

Limits: there is no keyboard path to move a node (the align tools and Alt+Shift+arrows resize and
line nodes up by keys), to remove one wire (a new wire into an input
replaces the old one, and **Disconnect All Wires** takes every wire off the selected node), to
draw a spectrogram selection or to box-select splats. There is no
way to translate the interface from the app (translations come with the suite's language packs).

## The Live workspace

![The Live workspace: the Audio-Reactive Visuals template playing, with the Browser, the Graph, the Output and the Timeline](images/weavecraft-live-dark.png)

The engine's home: patch, play and perform.

### Graph

The node editor. Nodes show their ports, and wires take the colour of the clock that drives them.

- **Add a node**: click it in the Browser; it lands where the editor is looking and is selected.
  Or double-click the background, press Shift+A or pick **Add Node…** from the background's
  context menu: a search opens, and the node you pick lands where the pointer was.
- **Find Node at Pointer**: with the pointer over the editor and no control holding the keyboard,
  press **Tab**. A search box opens at the pointer. Type part of a name, a family, a type id or a
  word from what the node does; the letters only have to come in order ("lfo", "txblr" for
  Texture Blur), and closer matches come first. **Up** and **Down** move, **Enter** places the
  node at the pointer, **Escape** or a click elsewhere closes the box. After **Escape**, Tab moves
  the keyboard through the window again until the pointer moves, so the key never traps you.
- **Let go of a wire on empty canvas**: drag from an output or from an input and let go where
  there is no node. The same search opens, listing only node types with a port that fits the
  wire, facing the right way (an input for a wire from an output, an output for a wire from an
  input); its title names the port. The node you pick lands where you let go and is wired to that
  port in the same step, so one **Undo** takes back both the node and its wire. A wire from an
  input that already has one replaces it, and undo puts the old one back. Let go of a wire from an
  input on an output to wire the two directly.
- **Drag a node type in**: drag any node type from the Browser, Command Search or the node
  search onto the editor. A ghost of the node follows the pointer; let go and the node is added
  there and selected, in one undo step. Let go on an output that one of its inputs fits (the
  output is ringed) and it is wired to it in the same step. Escape while dragging cancels.
- **Icons**: every node type wears an icon of the suite's set in its header, in the Browser, in
  Command Search and in the node search, so families and common nodes read at a glance.
- **Wire**: drag from an output to an input, or click the output and then the input. While a wire
  is being made, the inputs it fits are ringed. **Escape** drops a half-made wire. Wiring into an
  input that already has a wire replaces it. Right-click an input to remove its wire.
- **Watch an output**: right-click an output. Its value is drawn beside the port and listed in the
  Console. There is a limit on how many outputs can be watched at once; the status bar says when
  it is reached.
- **Select**: click a node to select it; Shift+click adds a node to the selection and Ctrl+click
  takes it out or puts it in. Drag on the background to draw a selection box: it selects every
  node it touches (Shift adds them, Ctrl toggles them). **Select All Nodes** is Ctrl+A and
  **Select None** is Escape. The Inspector shows the node picked last.
- **Move**: drag a node; every selected node moves with it, as one undo step when you drop them.
  With **Snap to Grid** on (G) the dragged node lands on the grid and the others keep their places
  around it. **Delete** removes the selected nodes and their wires, and Ctrl+D duplicates them
  (their parameters, texts, sizes and the wires between them), each as one undo step.
- **Cut, copy and paste**: Ctrl+X, Ctrl+C and Ctrl+V (**Cut Nodes**, **Copy Nodes**, **Paste
  Nodes**) take the selected nodes with the wires between them; a paste lands where the pointer
  is and selects the copies. Nodes copied in one WeaveCraft window paste into another.
- **Resize**: drag a node's edge or corner. The size is saved with the document and is one undo
  step; a node never gets smaller than its ports need. Alt+Shift+arrow keys make the selected nodes
  wider, narrower, taller or shorter by one grid step (**Make Wider** and friends).
- **Context menus**: right-click a node, or press the Menu key or Shift+F10 while it has the
  focus, for **Cut Nodes**, **Copy Nodes**, **Duplicate Node**, **Delete Node**, **Disconnect All
  Wires**, **Arrange**, **Group Selection**, **Frame Selected** and **Watch Outputs**. The
  background's menu has **Add Node…**, **Paste Nodes**, **Select All Nodes**, the view commands,
  the wires choice, the switches below and **Add Bookmark Here**.
- **View**: Alt-drag the background, or middle-drag anywhere, to pan; scroll to zoom; **F** or
  **Fit View** fits the whole graph, Shift+F or **Frame Selected** centres the selection, **+** and
  **−** zoom and **0** is actual size. The selected nodes' wires are drawn heavier.
- **The strip above the editor**: **Add Node…**, **Fit View**, **Frame Selected**, zoom out, the
  zoom (click for actual size), zoom in; **Wires: all**, **Wires: selected** or **Wires: hidden**
  (click to cycle, or W), **Show Minimap** or **Hide Minimap** (M), **Output Backdrop** (B: the
  live output drawn behind the graph), **Snap to Grid** (G), **Node Viewers** (V); and **Bookmarks**: name a place with
  **Add Bookmark**, click it to go back, × to delete it. The single-letter keys listen everywhere
  in the Live workspace, and in the other workspaces while the pointer is over the editor.
- **Node Viewers** (V, also in View): a live viewer under every node shows its first output
  while the graph runs: a texture as a thumbnail, audio as its waveform, points seen from above
  with their count, and any other value as its number with a sparkline of its recent history.
  Each viewer reads out as "*node* viewer: *value*" to a screen reader.
- **Problems**: a node the engine has trouble with (a missing model, a bad input) wears a mark;
  hover it to read what is wrong. The Inspector shows the same text.

An empty graph says so and points to the node search, the Browser and the templates.

#### Arranging and grouping

**Edit ▸ Arrange** and a node's **Arrange** menu line the selected nodes up and size them, each as
one undo step:

| Command | Keys | Does |
|---|---|---|
| Align Left Edges, Align Right Edges | Alt+←, Alt+→ | Every selected node's edge on the outermost one's |
| Align Top Edges, Align Bottom Edges | Alt+↑, Alt+↓ | The same, up and down |
| Align Horizontal Centres | Alt+H | The centres on one vertical line |
| Align Vertical Centres | Alt+V | The centres on one horizontal line |
| Distribute Horizontally, Distribute Vertically | Alt+Shift+H, Alt+Shift+V | The outermost two stay; the gaps between the others become equal (three or more nodes) |
| Match Largest Width, Match Smallest Width | Alt+W, Alt+Shift+W | Every selected node as wide as the widest, or the narrowest |
| Match Largest Height, Match Smallest Height | Alt+E, Alt+Shift+E | The same for height |
| Fit to Content | Alt+C | Each node sized to its name and its ports' names |

The size tools never make a node smaller than its ports need. The align tools need two selected
nodes.

A **group** is a titled, coloured frame around nodes. **Group Selection** (Ctrl+G) puts one around
the selected nodes and selects it. Drag its title to move it with every node inside it (one undo
step); click the title to select it, then drag its edges or corners to resize it. Right-click the
title (or press the Menu key while it has the focus) to rename it, pick one of eight colours,
select the nodes inside it or **Ungroup** it (Ctrl+Shift+G with the group selected): the frame
goes and the nodes stay. A node belongs to a group while its middle is inside the frame. Groups,
like node sizes, are saved with the document, and agents and command files reach them through
the `add_group`, `set_group`, `move_group` and `remove_group` commands (`move_nodes`,
`resize_node`, `arrange_nodes`, `remove_nodes` and `paste_nodes` do the same for nodes).

### Browser

The node library, by family, with this workspace's families open first. **Search** finds by name,
type id, family and description, so "foley" or "filter" finds a whole group. The star beside a
node type adds it to **Favourites** at the top (saved with the document). Hover a node type for
its one-line description. Enter in the search field adds the first node listed; right-click a
node type for **Add to Graph** and the favourites entry.

### Inspector

**Node Help** (the info button at the top) opens the selected node type's page in the Learn panel.

The selected node: its **Name** (type a new one and press Enter or leave the field to rename the
node, one undo step; a subgraph is renamed in its own section), type and clock, its description, a slider or a choice per parameter
(you hear a change at once; letting go is one undo step), text fields for text parameters, and
**Outputs** with each output's current value and a checkbox to watch it. While the engine runs it
also shows what the node costs per tick and any problem. The buttons beside the name are **Frame
Selected**, **Duplicate Node** and **Delete Node**; right-click a slider for **Reset to …** (its
default).

An unknown node type (from a newer file) shows **Unknown node type: it does nothing in this
version.**

### Output and Timeline

**Output** shows the last frame of the document's **Texture Out** node and a scope of the audio
that played last. The strip above the picture chooses **Fit Picture**, **Fill View** or **Actual
Pixels**, the background (black, a checkerboard or the panel colour), **Framing Guides** (thirds,
the 90 % and 80 % safe frames and the centre), **Picture Info** (size and frame number) and **Show
Scope**. The picture's context menu has the same choices and the transport.

**Timeline** holds the transport and draws the run. Its top row has **Rewind** (starts every node
fresh from time zero), **Play** or **Stop**, the time written as **Time**, **Bars** (bars and
beats, four to the bar) or **Frames**, the **BPM** field (drag or type; one undo step), the frame
and sample rates, **Follow Playhead**, **Show Less Time** and **Show More Time**, and any
warnings (hover to read them). Under it a ruler runs over two lanes kept while the engine plays:
**Level** (the peak of the audio that was heard) and **Engine load** (with the limit drawn across
it), and a marked line wherever audio dropped out. Scroll to show more or less time, drag to look
back, double-click to follow the playhead again; hovering reads the time, level and load there.
The last ten minutes of the run are kept, and **Rewind** clears them.

Without audio started in the Devices pane, the engine runs with the window and sound is drawn,
not heard.

**Seeking.** Click the ruler, or type a time in **Go to (s)** and press Enter, to move the run
there. A later time runs the graph on to it at full speed; an earlier one starts the run over
(as Rewind does) and runs it up to that time, because the engine runs forward only. A seek gives
up after three seconds of work and says where it stopped (**Stopped seeking at …**), so a heavy
graph never holds the window.

Limits: a seek moves the window's run (pictures, controls and the lanes); sound already playing
on an audio device carries on with its own clock, as it does after Rewind. There is no timeline
of clips or of parameter lanes.

### Learn

Beside the Browser. A start-up **Tip** (**Next Tip** shows another), then:

- **Tutorials**: **Start Tutorial …** puts its steps at the top of the panel, each marked **Done**,
  **Now** or **Next**. The app watches what you do and ticks a step off when it is done (a node
  added, a wire made, a cue gone to), saying so in the status bar; **Stop Tutorial** puts it away.
  Three ship: *Make a first sound*, *Play a parameter live* and *Build a show with cues*.
- The example documents (each template, opened with **Open Example …**, which replaces the
  document).
- **Node help**: a page for every node type with what it does, its family and clock, its inputs and
  outputs with their kinds, and each parameter's range and default.
- **User guide**: this guide, built in, one section per heading.

**Search help** keeps the node types and guide sections that hold every word typed. Limits: the
tutorials take the place of videos (no video ships with the app); node pages are generated from the
node library.

### Curve Editor

A Curve node's keys against time, in the Live workspace's lower tabs. It works on the selected
Curve node, or else the graph's first one (**Add Curve Node** makes one). **Draw Curve**: drag
across the canvas and the line you draw becomes the keys (up to 256), so a gesture drives
whatever the Curve is wired to: a pitch, a filter, a shape's position. **Pick Keys**: click a key
to pick it and drag it; double-click empty space to add one; **Delete Key** removes the picked
one. With the canvas focused, Left and Right pick keys, Up and Down move the picked key's value,
Insert adds a key after it and Backspace removes it (Delete stays the node editor's). Each change
is one undo step on the node's typed keys. **Value range** sets what the canvas spans while you
draw: **From** and **To** (a pitch from 100 to 2000 Hz, a cutoff, an angle) over **Length (s)**, so
a gesture drawn high is a high pitch; off, the canvas spans the keys' own range. **Between keys**
on the node chooses straight lines, smooth (eased) curves or held steps.

The Curve node also plays a curve from a file: a key table (time, then values, as animation tools
export), a **BVH** motion capture (each joint channel a column: `Hips.Xposition`,
`LeftArm.Zrotation`, …, at the file's frame time) or a **glTF** animation (`.gltf` or `.glb`: each
animated node's translation, rotation, scale and morph weights a column, sampled at every key
time). **Value column** picks the column, so a hand's rotation or a door's position drives a sound
in sync with the motion.

Limits: the editor writes one value column, does not edit a Curve's file, and does not edit track
or shape curves in the Track workspace; FBX and Alembic files are not read (closed or heavyweight
formats; export the curve as glTF, BVH or a table).

### Outputs and mapping

View ▸ Output Window ▸ **Outputs and Mapping** (Ctrl+Shift+U) opens the Outputs window. Each
output is a window of its own: **Add Output** makes one (on the next display), **Open** shows or
hides it, **Full screen** fills the display picked under **Display** (by its number in the
system's order; Escape in the window leaves full screen), and **Shows** picks the main picture
or any node's texture output, so one graph can feed a different picture to each projector. Up to
16 outputs are kept with the document and open again with it. **Show Output Window** (Ctrl+Shift+O)
and **Full Screen Output** (Ctrl+Shift+F) work on the first output.

Each output has its own projection mapping:

- **Warp**: a corner pin (four points, with perspective) or a mesh of 3 × 3 up to 9 × 9 points.
  **Edit Mapping** puts handles on the points in the output window: drag them, or Tab to one
  and move it with the arrow keys (Shift moves ten times as far). Escape ends editing. Changing
  the mesh size keeps the picture where it is. **Reset Mapping** starts again.
- **Slice**: the part of the picture this output shows, so two projectors can each take half.
- **Soft edges**: each side fades to black over the width set, with a blend curve and a gamma,
  so where two projectors overlap the light adds up to one even picture.
- **Masks**: rectangles and ellipses painted black, with a soft feather, or inverted to keep
  only the inside.

An unmapped output keeps the picture's shape; once mapped, the points are fractions of the
output window. Every change is one undo step (a drag counts when it ends). Limits: displays are
offered by number, not by name; a number past the last display leaves the window where it is,
so a display unplugged during a show never stops it; there is no frame lock between displays.

### Dashboard

Macros: one 0 to 1 control that moves many parameters. Name a macro and **Add Macro**; select a
node in the graph and **Add a parameter of the selected node**; set each parameter's **from** and
**to**. Moving the macro's slider moves them all (one undo step). **Delete Macro** removes it.

### Morph Pad

Snapshots of every parameter, blended on a square. Name a snapshot and **Save Snapshot**;
**Recall** puts one back, over the **Fade** time: with a fade, each parameter the snapshot moves
glides there from where it is, eased at both ends, while the graph runs (`{"cmd":"recall_snapshot",
"name":"Calm","seconds":4}`); the document holds the new values at once, so the recall is one undo
step and a save keeps the target. Pick a snapshot for each corner (**Top left**, **Top right**, **Bottom
left**, **Bottom right**), then drag the point on the pad, or Tab to the pad and use the arrow
keys. The pad's point and corners are saved with the document.

### Cue List

The show as numbered cues (Live lower tabs). Each cue recalls a parameter snapshot, a channel
preset or both, over its **Fade** time. **Go** recalls the next cue and **Back** the one before; with
the panel's keys (point at it, or Tab into it) they are **G** and **B**. Each cue's own **Go** jumps
to it, **Up** and **Down** reorder it and **Remove** deletes it. A cue with **Follow** ticked goes on
to the next cue by itself the set seconds after it went, while the graph plays. The cue that went
last is marked **Now**, and the strip says which cue is next.

**Save State as Cue** snapshots every parameter now and adds a cue that recalls it. To build a
cue from saved parts, type its name under **New cue**, pick a **Snapshot** and/or **Channel preset**
and a fade, and **Add Cue** (or Enter).

Parameter timelines are the Curve node and the Curve Editor: a Curve plays timed keys against the
transport and drives any parameter by wire or link.

Each change is one undo step: `set_cue` (`{"cmd":"set_cue","cue":{"name":"Drop","snapshot":"Wild",
"channels":"Peak","fade":2,"follow":8}}`, with `index` to replace a cue), `remove_cue`, `move_cue` and
`go_cue` (`{"cmd":"go_cue","index":0}`), from `weavecraft-cli run`, the MCP `apply` tool and `serve`.
Limits: follow times run in the app while it plays (from the command line, `go_cue` steps one cue
at a time); a fade moves numbers, not choices, and a parameter that is linked keeps following its
link.

### Parameter modes

Every number in the Inspector has a mode button beside its slider that says how its value is
made, and opens a menu to change it:

- **Constant**: the parameter keeps its own value (the slider).
- **Expression**: the value is worked out from an expression over `t` (seconds), `beat`, `bpm`,
  `level` (the output level) and `base` (the slider's value), typed in the field under the
  slider; leaving the field sets it.
- **Follow**: the parameter moves with a source while the graph runs: an **LFO**, **The beat**, **An
  envelope on the beat**, **The output level**, **An audio band** (an octave of the document's sound,
  from around 63 Hz to around 8 kHz), **A channel** (below) or **A MIDI controller** (turn a knob
  next). The row under the slider sets the wave, rate, beats, decay or band, and whether the link
  **Replace**s the value across the parameter's range or moves it from its own value by a **depth**.
- **Export from**: the parameter takes another node's control output (an export).
- **Bind to**: two parameters move together, both ways: moving either one moves the other, range
  onto range. The row under the slider names the partner and has **Unbind**.

Each change is one undo step through the engine commands `set_link` and `remove_link` (a link's
`source` is `lfo`, `beat`, `envelope`, `level`, `band`, `node`, `expr`, `channel` or
`midi_controller`), `set_bind` and `remove_bind` (`{"cmd":"set_bind","bind":{"node":3,"key":"amp",
"to_node":4,"to_key":"cutoff","scale":2000,"offset":20}}`), from `weavecraft-cli run`, the MCP `apply`
tool and `serve`. Limits: a bind reaches one step (a parameter bound to two others moves both, but
not what those are bound to); a parameter has one link at a time.

### Channels

Channels are named values the whole document shares, saved with it. The **Channels** panel (Live
lower tabs) adds one by name (**Add Channel**, or Enter), sets it with its slider (letting go is one
undo step; the running graph glides there from the old value over **Glide** seconds) and removes it.
**Learn MIDI** binds a channel to the next knob or fader moved on the MIDI input (Devices pane);
from then on the channel follows it, and **Unlink MIDI** frees it. **Save Preset** keeps every
channel's value under a name; **Recall** glides them all back over the glide time.

A parameter follows a channel through its mode button (**Follow ▸ A channel**), or a link with the
source `channel` (`{"cmd":"set_link","link":{"node":3,"key":"freq","source":"channel","channel":"Energy","replace":true}}`).
`set_channel` (`{"cmd":"set_channel","name":"Energy","value":0.8,"seconds":2}`), `set_channel_midi`
(`{"cmd":"set_channel_midi","name":"Energy","midi":[1,21]}`, MIDI channel 1 to 16 or 0 for any,
then the controller number; `null` unbinds), `save_channel_preset`, `recall_channel_preset` (with
`seconds`), `remove_channel` and `remove_channel_preset` are the same steps from `weavecraft-cli run`,
the MCP `apply` tool and `serve` (OSC `/channel/<name> <value> [<seconds>]`). Limits: a glide that is
interrupted starts again from the value last set, not from where it had got to; a MIDI-bound channel
reads the controller's 0 to 1 value.

### Console and Monitor

**Console** lists every node output's live value, with a **Filter** by node or output name and a
checkbox per output to watch it. A watched output gets **Stop at**: tick it, set the limit, and choose
**or more** or **or less**; while the engine plays, it stops the moment that output (and so every
wire from it) reaches the limit, and the status bar says which output, its value and the time.
**Step One Block** (F8, Engine menu, beside Play) runs the stopped engine for one audio block and
checks the watchpoints again, so you can walk a patch forward and read the Console between steps.
Watchpoints are saved with the document (`set_watchpoint`, `remove_watchpoint`, one undo step
each). **Show Flow** (Shift+W in the node editor, or its menu) animates what moves along the
wires: dots travel from each output to the inputs it feeds, faster for a louder sound, a control
wire shows the number it carries at its middle, and a ring flashes on a wire that carried events or
notes in the last tick; with the engine stopped, each **Step One Block** moves them on. **Monitor** shows the engine's load, the window's frame time
(average and slowest), and **Nodes by cost**, dearest first; **Reset** forgets the measured times.
Press Play first: both read the running engine.

**Compute only what is seen** (in the Monitor, `{"cmd":"set_lazy","on":true}`, saved with the
document) runs only the nodes that feed an output (a node with no outputs of its own, such as an
output or a sender), the selected node, a watched or probed output, a watchpoint or a link, and what
feeds those; the rest stay idle and the Console says so. Steady nodes (Solid Colour, Gradient,
Circle, Blend, Transform, Levels, Crossfader), whose result depends only on what they read, keep
their last result while their inputs and parameters are unchanged, so only the changed branch runs
again. The Monitor counts the idle nodes and the results reused. Limits: a node that talks to the
outside but has outputs (an OSC Out with a status output) counts as unseen unless something reads
it; leave the switch off for such patches.

### Perform

Large controls over the running graph, for playing a patch rather than editing it. Each control
moves one parameter of one node, or one Dashboard macro. To add one, select a node and pick its
parameter under **Add Control** (macros are listed there too), or right-click a parameter in the
Inspector and choose **Add to Perform**. Drag a control to hear it change; letting go is one
undo step. Tab to a control and use the arrow keys (fine steps), **Page Up** and **Page Down**
(tenths), **Home** and **End**; each key is one undo step. Right-click a control (or press the
Menu key) to **Move Earlier**, **Move Later** or **Remove from Perform**. The controls are saved
with the document; the Step Synth template comes with four.

A control is a fader until you pick another **Style** from its right-click menu (one undo step;
`set_perform_control` with the control's place and the whole control, for example
`{"cmd": "set_perform_control", "index": 0, "control": {"source": "param", "node": 3, "key": "q", "style": "knob"}}`):

| Style | Played by | Keys |
| --- | --- | --- |
| **Fader** | Drag across it; letting go is one undo step | Arrows, Page Up and Down, Home, End |
| **Knob** | Drag up or down; letting go is one undo step | Arrows, Page Up and Down, Home, End |
| **Button** | Held down, the target is at the top of its range; let go, at the bottom (one undo step) | Hold Space or Enter |
| **Toggle** | A click flips the target between the bottom and the top of its range; each flip is one undo step | Space or Enter |
| **Pad** | A square: left and right move the control's target, up and down a second one; letting go is one undo step | Arrows move one axis each |

A pad's up-and-down target is chosen under **Pad Up and Down** in its right-click menu: select a
node first to list its parameters; the macros are listed too (`"y": {"source": "param", "node": 3,
"key": "cutoff"}` in the control). Until one is chosen the pad moves only across. When both
targets are parameters of one node, a pad move is one undo step; across two nodes, or with a
macro, it is one step per target.

**Control App View** (the switch on the Perform strip, View ▸ Control App View, F11) turns the
document into a small control app: the window shows only its Perform controls beside its
output, with Play, Rewind and the switch to go back. The choice is saved with the document, so
it opens that way next time; `weavecraft --app` opens any document like this.

A Crossfader's **Position** added to Perform is drawn as an A/B crossfader: its ends are marked
**A** and **B** and its middle is marked; Home puts it on A and End on B.

The control app shows more than the main picture when asked: tick **In app** beside an output in
the Inspector and it appears in a strip under the picture (a picture as a small view, a number in
large type, a sound as its level; `set_app_outputs`). **Export Launcher** (on the Perform strip)
writes a launcher beside the saved document, `<name> control app.sh` (or `.cmd` on Windows), that
opens it as a control app with one click.

Limits: one Perform panel per document, its controls in a grid in list order (no custom layouts
yet); the control app runs in WeaveCraft (the launcher opens WeaveCraft), it is not a separate
program.

### Network video

**Video Stream Out** puts its picture on the network for another machine: a browser, a media
player, a media server or a projector that reads Motion JPEG over HTTP. Fill in **Listen on**: a
bare port (`8090`) serves this machine only; `0.0.0.0:8090` serves the network. Then open
`http://<machine>:8090/` to watch, or `/frame.jpg` for the latest still. **Frames per second**,
**Quality** and **Largest width** trade picture for bandwidth. The JPEG is made on a thread of
its own only while someone watches, so the show never waits on the network; at most eight
watchers are served, and the network switch stops it.

Limits: Motion JPEG is not a broadcast format: there is no audio, timing or alpha in the
stream. NDI is not offered, because its SDK and runtime are proprietary and the project only
links openly licensed code; SMPTE ST 2110, shared GPU textures between programs and capture-card
outputs are not offered yet.

**Video Stream In** is the other end: fill in **Address** with an `http://host:port/path` that
serves Motion JPEG (a network camera, an encoder, a media server, or another WeaveCraft's Video
Stream Out at `/`) or a single JPEG still (asked again **Stills per second** times a second). A
thread of its own connects, reads and decodes, so the show never waits on the network; the node
outputs the newest picture, whether it is connected, and how many frames came. A dropped
connection comes back by itself, the last picture holding meanwhile, and the error mark says what
went wrong. Only plain `http://` is read; RTSP, SRT, WebRTC and HTTPS sources are not yet.

### Colour spaces

The **Colour Space** node converts a texture between two colour spaces of an OpenColorIO config
file (`config.ocio`), the open colour-management format studio pipelines share. Fill in
**Colour config**, **From colour space** and **To colour space**: a space's name, one of its
aliases or a role (`scene_linear`, `color_timing`, …). The config's colour spaces, display colour
spaces and first view transform are read with Matrix, Exponent, Exponent with Linear, Log, Log
Affine, Log Camera, CDL, Range, Group, ColorSpace and File transforms, forwards and inverse; file
transforms read `.cube` (1D and 3D) and `.spi1d` tables on the config's search path, and never
outside its folder. A transform the reader does not know, an inverse 3D table or a misspelt name
is named in the node's error mark (with the spaces the config has), never passed through
silently. **Amount** blends with the input. The **Colour LUT** node grades through a single
`.cube` table.

### 3D scene files

The **Scene File** node reads glTF (`.gltf`, `.glb`), FBX, Alembic (`.abc`) and USD (`.usda`,
`.usdc`) scenes: every mesh, placed by the file's node hierarchy (USD Xform ops, turned Y-up and
into metres from the stage's up axis and units). **Points from** gives the mesh **Vertices**, or
**Faces**: **Points on faces** points scattered over the triangles in proportion to their area, so
a sparse mesh still reads as a surface. Points take the vertex colours, else the material's base
colour (USD display colour). The points feed the geometry and splat nodes like any others. Limits:
the first time sample only (no animation or skinning), no textures, and USDZ packages and HDF5
Alembic files are not read.

### Movies with alpha for many layers

**Movie File** plays Hap movies (Hap, Hap Alpha, Hap Q and Hap Q Alpha in `.mov`): every frame
stands alone and keeps its alpha, so a show can layer many clips and jump anywhere at once. Turn
other movies into Hap in a batch from the command line:

```sh
weavecraft-cli transcode intro.mov loop-*.mov --to hap-alpha --dir show/clips
```

Each movie becomes `<name>.<kind>.mov` (`hap`, `hap-alpha`, `hap-q` or `hap-q-alpha`), written
whole or not at all, with one JSON line per movie. Limits: frames are decoded on the processor,
not on the graphics card, and Hap R and Hap HDR frames are not read.
### Pixel mapping

The **Pixel Map Out** node sends its picture to lighting: LED walls, strips and colour lamps on
DMX over Art-Net or E1.31 (sACN), one packet per universe, up to 64 universes. Its **Fixture
patch** (in the Inspector, one group of fixtures per line) says where each group sits in the
picture and on which channels:

```text
universe 1 channel 1 grid 16x8 at 0 0 0.5 1 order grb snake
strip 60 at 0.5 0.9 0.5 0.1 order rgbw
universe 20 channel 101 grid 1x1 at 0.4 0.4 0.2 0.2
```

- `universe` and `channel`: where the group's first fixture starts. Left out, a group starts
  where the line before ended.
- `grid W×H` or `strip N`: how many fixtures; a group that does not fit in its universe carries
  on at channel 1 of the next one (170 RGB fixtures to a universe), never splitting a fixture.
- `at x y w h`: the part of the picture the group covers, as fractions of it.
- `order rgb`, `grb`, `bgr` or `rgbw` (white takes the part the three colours share), and `snake`
  for strips wired back and forth.
- `gdtf FILE` (and `mode N` or `mode NAME`): take each fixture's channels from a GDTF fixture file
  (the open fixture-type format lighting makers publish) instead of `order`: the mode's footprint
  sets how many channels a fixture takes, and its red, green, blue and white channels get the
  colour (white the part the three share) while a dimmer channel is sent at full. `mode` picks the
  DMX mode by its number from 1 or its name (without spaces); the first mode is the default. For
  example `universe 1 strip 12 gdtf /show/wash.gdtf mode 2`. Paths with spaces cannot be written.
- `mvr FILE` on a line of its own: every patched fixture of an MVR scene file (the open format
  lighting desks and visualisers exchange rigs in) becomes one fixture at its DMX address, with
  the channel layout of its GDTF mode (the GDTF files inside the scene), taking its colour from
  the point of the picture where it hangs seen from above (stage left on the left, upstage at the
  top). A fixture whose type the scene does not hold is skipped and named.

**Brightness** dims everything, **Packets per second** sets the rate (at most 44, as DMX allows)
and **Send to** names the receiver. A line that cannot be read is skipped and named in the node's
error mark. The node reports how many fixtures and universes it fills and how many packets it has
sent. Limits: a GDTF fixture with several colour cells (an LED bar) is mapped as one pixel, with
the first cell's channels.

**USB DMX.** **DMX Out**'s **Protocol** can be **USB DMX widget**: its **Send to** is then the
widget's serial device (`/dev/ttyUSB0`, `COM3`), and each packet goes out as the widget's "send
DMX" message (the widely used USB DMX "Pro" style protocol: start byte, label 6, length, the levels,
end byte), at the same packet rate. Widgets that need the computer to time each DMX break
themselves (the simplest FTDI cables) are not supported. It was checked against a file standing in
for the widget, not a physical one.

**RDM discovery.** The **RDM Discover** node (Data) asks the Art-Net nodes on a **Universe** for
their table of RDM devices (ArtTodRequest) every **Ask every (s)** seconds and lists the devices
that answer by their RDM unique ids (`7FF0:00000002`, one per line), with a count. Type an Art-Net
node's address, or a broadcast address (`2.255.255.255`), into **Ask**; nodes answer to port 6454
of this computer, so set **Listen on** to `0.0.0.0:6454` on a lighting network. It lists devices;
it does not read or change their settings.

### Devices

Audio, cameras, hand tracking and MIDI ports for the show; see [Live input devices](#live-input-devices),
[Hands mode](#hands-mode) and [MIDI devices](#midi-devices).

**Output channels** sets how many channels the output device plays (1 to 64; two by default),
saved with the document. Each **Audio Out** node picks where its sound goes with **Channels**:
**All** (the same sound on every channel, as before), **One** channel or a **Pair** of neighbouring
channels, starting at **First channel**. Several Audio Out nodes on different channels make a
multichannel show: front and rear speakers, a click track for the drummer on its own output, or
one sound per loudspeaker of an installation. A channel past the device's last is silent. The
routing happens on the audio clock with no allocation. `weavecraft-cli live --outputs N` does the
same without a window.

### Clip Grid and tempo

The **Clip Grid** panel shows every Clip Deck node as a layer: one row each, top to bottom in the
order they sit in the node editor, its four clips as cells named after the node wired into each
clip input. Click a cell to launch that clip; it starts on the deck's next beat or bar (the deck's
**Starts on** setting) and the cell shows ▶ while it plays and … while it waits. The square at the
row's start stops the layer. A layer composited through a **Blend** node (its `b` input) shows that
node's blend mode, changeable from the grid. **Add layer** adds a Clip Deck. Every change is one
undo step.

Above the grid is the **tempo**: the BPM every beat-synced node and clip launch follows, and where
it comes from.

- **Follow MIDI clock** takes the tempo (and Start, which puts the beat back to 1) from MIDI clock
  on the MIDI input port, from a DAW, a drum machine or another sequencer.
- **Send MIDI clock** sends MIDI clock, 24 a beat, on the MIDI output port.
- **Share with peers** keeps one tempo and beat with other WeaveCraft machines on the network: our
  own small protocol over UDP broadcast (port 7720). Any peer may change the tempo and the others
  follow; the beat is lined up from the machines' clocks, so keep them in time with the operating
  system's network time.
- **Keep** writes a followed tempo into the document.

A followed tempo changes the running beat's speed, never its position: the engine's time moves so
the beat stays continuous. Limits: the shared beat is as close as the machines' clocks are (a few
milliseconds with network time); it is our own protocol, not compatible with other programs' tempo
sharing; MIDI clock follows only the tempo and Start (not Song Position).

### Editing while the graph runs

Every edit while playing is swapped in between two audio blocks: nodes that stay keep their state
(an oscillator its phase, a delay its buffer, a script its variables), new nodes are built on the
window's thread before the swap, and what the edit took out is freed there too, so the audio clock
only swaps the plan. **Devices** shows how many edits were swapped in and how long the last and the
longest held the clock; while that is shorter than the latency, the sound never stops.

### Multichannel wires and voices

An audio wire can carry several channels. The channel nodes are in the Effects family of the
library. **Channels Pack** puts up to eight mono signals on one
wire, **Channels Unpack** takes eight channels back out (from a **First channel**), **Channels
Mix** folds every channel into one, summed or averaged. A multichannel wire into **Audio Out**
plays channel *n* on device channel *n* from the node's first channel. A mono node fed a
multichannel wire hears its first channel.

The **Poly Synth** plays up to sixteen voices (**Voices** sets how many; a new note takes the
oldest when all are busy) and its **voices** output carries each voice on its own channel. The
**Audio Expression** node runs once per channel of a multichannel input, each channel with its
own registers and memory, so a per-voice filter or envelope is one node between the synth's voices
and a Channels Mix.

### Script

The **Script** node (Control) runs a short program each tick: its inputs `a` to `d`, the time `t`,
`beat`, `bpm` and `dt` in; four outputs `out1` to `out4` (`out` is `out1`).

```text
var n = 0              // keeps its value from tick to tick; "= 0" runs once
n = n + 1
if n >= 16 { n = 0 } else if n == 8 { out2 = 1 } else { out2 = 0 }
var sum
sum = 0
repeat 4 { sum = sum + i }   // i counts 0, 1, 2, 3
out1 = n
```

Expressions are those of the Expression node. A tick runs at most 20 000 statements and a
`repeat` at most 1024 times, so a script cannot stall the clock; a mistake is named in the node's
mark with where it is. Editing the script while it runs keeps the values of the variables it still
has.

### Listening nodes

These are in the Spectral family of the library, beside Analyse and Pitch Detect, and run in any
workspace.

- **Bands**: the level of eight octave bands (63 Hz to 8 kHz), with a release time.
- **Onset**: fires an event when a new sound starts (a hit, a note, a syllable), with its
  strength; **Sensitivity** and the **Shortest gap** between onsets.
- **Beat Tracker**: the tempo of what it hears, where in the beat it is (0 to 1), a trigger on each
  beat and how sure it is; set the slowest, fastest and most likely tempo.

With the **Level** follower, **Analyse** (spectrum and centroid) and **Pitch Detect** these cover
spectrum bands, onsets, an envelope follower and beat. The beat tracker needs a few seconds of
steady rhythm to lock on.

### Record types

Records (named properties on a Data wire) are built and checked by patching:

- **Record Type** declares a type, one field a line: `name: text`, `speed: number = 1`,
  `on: bool = 1`, `tags: list`, `child: record`. Any record through it comes out as that type:
  fields converted where they can be, missing ones filled with their defaults, others left out;
  **valid** says whether it already fitted and **problems** what was fixed.
- **Set Field** sets one property at a dotted path (`light.colour.r`), making the records on the
  way, to the number, the text, a record or list, or takes it out; chain them for any number of
  properties and nested records.
- **Make List** gathers up to four values (records, lists, numbers or text) into a list.

### Paths

**Path Curve** draws a path from a short text: `M x y` moves, `L x y` draws a line, `Q cx cy x y` a
quadratic and `C c1x c1y c2x c2y x y` a cubic Bézier curve, `Z` closes; coordinates run from -1 to
1. Selected, the Inspector shows the **path editor**: click empty space to add a line to there,
drag a point to move it, right-click a corner to take it out; **Curve** bends the last line,
**Close** closes or opens the path. **Path Boolean** combines two closed paths: union,
intersection, a minus b, or exclusive or. A result with a hole or separate pieces travels as
several rings, and **Draw Path** fills and strokes each ring.

### Run Queue

The **Run Queue** panel lines offline renders up: **Add open document** (as it is now) or **Add
file**, each with its takes and length, then **Run**. The jobs render one after another in the
background into the folder, as `<name>_001.wav` (and `.png` when the graph has a picture);
**Cancel** stops between two audio blocks and drops the rest. **Re-run on save** renders a queued
file again each time it is saved; **Free model memory** lets the AI models go after each job.
`weavecraft-cli queue` is the same queue without a window.

### Sync

The **Sync** panel runs one graph on several machines. **Lead** on one (with **Other machines** to
serve the network, port 7730 by default); **Follow** on the others with the leader's address. A
follower gets the leader's document, then every edit as it is made (and the whole document after
an undo or opening another), and plays and stops with it. Four times a second it asks for the
leader's time and, measuring the round trip, moves its own time when it is more than half a frame
off, so frame-locked outputs on every machine show the same frame; the panel shows the round trip,
how far off it was and how often it moved. Limits: edits made on a follower are its own; there is
no password, so lead for other machines only on a network you trust.

### Agent tools and WebSocket

With **Agent tools** on in the **Remote** panel (and a folder to read from and one to write to,
for the file tools), an AI agent drives this window: the MCP tools (`add_node`, `connect`,
`set_param`, `describe`, …) answer at `/mcp` (JSON-RPC) and `/tool/<name>`, on the window's own
document and undo history, so each change shows at once and undoes like a panel's.
`weavecraft-cli mcp --automation-read-root R --automation-write-root W --connect
http://127.0.0.1:7700` connects an MCP client on standard input and output to it.

`ws://…/ws` is a WebSocket on the same server (and on `weavecraft-cli serve`): send
`{"id": 1, "command": {…}}`, `{"id": 2, "tool": "add_node", "args": {…}}` or a JSON-RPC message
and get `{"id": …, "status": …, "result": …}` back; without asking it streams `status` events
(title, nodes, wires, playing, time, tempo, run-queue progress, and `edited` after a change).

### Merge

`.weave` files are indented JSON with nodes in id order and wires in one order, so a document saved
twice reads the same line by line. The **Merge** panel joins two versions changed from a common
base node by node and wire by wire: name the **Base**, **Ours** and **Theirs** files, **Merge**,
read the conflicts (ours is kept there) and **Open result**. **Set up git** (or `weavecraft-cli
merge-setup`) makes a working copy use this merge for `.weave` files by itself.

### Packages and permissions

A package's `package.json` may declare what its nodes reach beyond the graph, `"permissions":
["network", "files", "devices"]`, and other packages it needs at exact versions,
`"dependencies": {"Drums": "=1.2.0"}`. Packages hold graphs only, no code, so a package can do
exactly what its node types do: **Check Package** reads every node inside and refuses a package
whose nodes reach something it does not declare (an OSC or WebSocket node needs `network`, a movie
or LUT file `files`, MIDI or live input `devices`) or whose dependencies are not installed at their
versions; then it lists what it reaches, and **Install Package** needs **Allow what it reaches**
ticked. Each installed package shows its permissions as switches; a component whose package is not
allowed what its nodes need is not inserted.

### Export and embedding

The **Export** panel (and `weavecraft-cli export embed|device|web <file> <folder>`) takes the
document to other hosts:

- **Embed Kit**: the document, `params.json` (every parameter with its range) and how to run it
  inside another program: the `weavecraft-runtime` crate from Rust, or `weavecraft-cli host
  <file>` from any language. `host` reads one JSON request a line on its standard input
  (`{"render": 512}`, `{"set": {"node", "param", "value"}}`, `{"params": true}`) and answers a
  line each (the samples as base64 of little-endian floats).
- **Device Bundle**: the document with its media, `run.sh` and a systemd user unit, for a small
  Linux machine that runs the show headless (`weavecraft-cli live`).
- **Web Page**: a page with no script that plays a rendered loop (its sound and its last picture).

Limits: no plug-in export (VST3, CLAP, AU) and no C library interface: both need a C interface,
which needs `unsafe` code this workspace does not allow. The web page plays a rendering; the graph
does not run in the browser.

## The Spectral workspace

![The Spectral workspace: the Spectral Clean-up template playing into the Spectrogram](images/weavecraft-spectral-dark.png)

Spectrograms, note objects, stems, edit modules and loudness. The workspace works on two pieces of
sound:

- **The recording**: while the engine plays, the Spectrogram records what an audio node (or the
  mix of every output) plays. The Modules and Loudness panes work on it.
- **The clip**: an audio file you open (WAV, AIFF, FLAC, MP3, Ogg, Opus, AAC and others, mixed to
  mono, up to ten minutes) or the built-in **Demo clip**. The Notes and Layers panes work on it.

### Spectrogram

The main view: the recording as a scrolling spectrogram, with time and frequency axes and a
readout under the pointer.

- **Source**: **All outputs** or one audio node.
- **Scale**: Linear, Logarithmic, ERB, Mel or MIDI. **FFT size**, **Brightness**, **Contrast**,
  **Range** and **Window** (1 to 60 seconds) set the picture. **Follow** keeps the newest sound
  at the right edge.
- Scroll to move along the recording, Ctrl+scroll to widen or narrow the window, right-drag to
  pan, double-click to follow again.
- **Select**: drag a time and frequency box. The bar above shows its range, **Fade in** and **Fade
  out**, and a **Name**. **Save Selection** keeps it (in the app's settings folder), **Saved
  selections** loads one, **Select Similar** finds the events that look like it, **Deselect** or
  Esc clears.
- **Select by** picks how dragging selects: **Box** (a time and frequency box), **Lasso** (draw
  around the sound), **Brush** (paint over it; hold Shift to add strokes), **Harmonics** (drag
  over a note's lowest harmonic: the strongest pitch in that band is followed frame by frame with
  its **Overtones**, each **Width** cents either side) or **Transients** (drag over a stretch:
  its hits and onsets are selected, more or fewer as **Pickiness** says). The outline, the dabs
  or the tool's name are drawn on the selection. The modules work on the selection's box.
- **Cut to Layer** lifts what is selected out of the recording into a layer; **Copy to Layer**
  copies it and leaves the recording as it was. Each layer has a lane under the bar with
  **Play** (the layer alone), **Mute**, **Solo**, **Merge Back** (into the recording) and
  **Delete**. The recording and its layers sum exactly to what was recorded; **Play Recording**,
  **Export Recording** and Send Back use the mix as mute and solo say. **Undo Edit** (in Modules)
  takes back a cut, copy, merge or delete. A recording keeps up to 32 layers; they are saved with
  the document (see [Files](#files)).
- **Words**: type a **Transcript file** (SubRip `.srt` subtitles, or lines of
  `start<TAB>end<TAB>text` in seconds) and **Import Transcript**; a cue of several words shares
  its time among them by their length. **AI Transcribe** writes down what is said with word
  times when an AI speech model is installed, and says why not otherwise (none is in the
  catalogue yet). The words in view sit on a strip under the bar; clicking one selects the audio
  it covers. **Find words** and **Find Next** (or Enter) select where a phrase is said, the last
  word matching as a prefix, and step through every place. **Export Subtitles** writes the words
  as a `.srt` file beside the transcript file. The transcript keeps its times when the recording
  is shortened, so import it again after cutting silences.
- **Clear** forgets the recording and starts a new one. **Rewind** in the transport does the
  same.
- **Play Recording** and **Play Selection** play through the audio output; the playhead on the
  picture follows what you hear, and the text beside the buttons says how far in it is. Click the
  button again to stop. **Play Selection** loops while **Loop** (in Modules) is on. Space or Enter
  on a focused Play button works as a click.
- **Audio file** and **Open File** open a file of any channel count (up to 64) and sample rate
  (up to 384 kHz), WAV or a compressed format, into the Spectrogram in place of the recording.
  **Channel** picks which channel to edit (L, R, C, LFE, Ls, Rs and the height channels for
  stereo, 5.1, 7.1 and 7.1.2; numbers otherwise); each keeps its edits when you switch. The
  file's markers are drawn on the picture with their names; **Add Marker** adds one (named by
  **Marker name**) at the selection's start or the playhead, **Markers** jumps to one, **Remove
  Last Marker** drops the last. **Title** and **Description** are the file's own. **Write to** and
  **Write File** write every channel with its edits at the file's rate, with the markers and the
  title, description, keywords and creator, as 32-bit float WAV. Edits that change a channel's
  length (shortening) are refused at writing, since every channel must stay as long as the others.
  The Spectrogram holds two minutes of a channel; a longer channel keeps the rest unedited.
- **Export to**: type the path of a WAV file, then **Export Recording** or **Export Selection**
  writes it as 32-bit float WAV at the recording's sample rate. A path without an extension gets
  `.wav`; an empty path is refused with a message; a failed write leaves an older file whole.

Playback opens its own output stream on the output device chosen for the graph in the Devices
pane (the system's default when none is chosen), beside the graph's audio. Most systems mix the
two; when the device can be opened only once (the graph's own stream may hold it), or there is
no output device, the status bar says **Could not play** and why, and nothing else changes. When the
device does not offer the sound's sample rate, it plays at one the device offers, resampled.

The recording and its layers are saved with the document and come back when it opens (see
[Files](#files)); a recording that came back stays stopped until it is cleared.

Limits: the recording stops at two minutes (**Recording stopped at two minutes**). Playback was
checked by tests of the feeding logic (buffer, loop, position, resampling) and of opening a
device, not by ear.

### Modules

Edit modules for the spectrogram selection, listed in five groups (more than fifty modules):

| Group | Module | Does |
|---|---|---|
| Edit | Gain | Turns the selection up or down (−48 to +48 dB) |
| Edit | Loudness Normalise | Sets the selection's integrated loudness (Target, LUFS), held back so the true peak stays under the True-peak ceiling |
| Edit | Loudness Optimise | Brings the selection to the Target loudness and limits only the peaks that would pass the True-peak ceiling |
| Edit | Shorten Silence and Breaths | Cuts long silences, and optionally breaths, down to a short pause with a crossfade |
| Edit | Fade In, Fade Out | Fades the selection up from or down to silence (Linear, Equal power or S-curve) |
| Edit | Peak Normalise | Sets the selection's highest peak to a level |
| Edit | Reverse | Plays the selection backwards |
| Edit | Phase Rotate | Turns the phase of every frequency by one angle: a lopsided waveform gets more headroom and sounds the same |
| Repair | De-clip | Rebuilds the tops of clipped waves from the audio on either side |
| Repair | Spectral Repair | Repairs the selected time and frequency box: **Fill from around** rebuilds it from the sound around it (the best-matching passage, or prediction across a short gap; AI reconstruction when a model is installed), **Rebuild (learned)** rebuilds it as Learned Rebuild does, **Turn down** lowers it by the set amount |
| Repair | Learned Rebuild | Rebuilds a long missing or damaged stretch (up to 8 s) with a model learned from up to 4 s of sound on each side: a dictionary of spectral shapes, each carried across the gap by a prediction learned on either side, with phases found so the edges join. Nothing is downloaded; an installed AI inpainting model takes over when there is one |
| Repair | DC Offset, De-rumble | Take out an offset and slow drift, or rumble below a frequency, with no phase shift |
| Repair | De-wind, De-rustle | Turn down low gusts of wind, or short high bursts of clothing rustle, where they rise above the selection's usual level |
| Repair | De-hiss | Turns down steady hiss above a frequency, measured from the selection's quietest moments |
| Repair | De-crackle | Finds the many small clicks of crackle and rebuilds the samples under them |
| Repair | De-tone | Notches steady tones that stand out from the sound around them (whistles, buzz, feedback) |
| Repair | Room Tone Fill | Replaces the selection with the room's background, learned from the quietest moments within 15 s around it |

| Repair | Dialogue Isolate | Keeps the voice and turns the background down; **Listen to removed** plays the background |
| Repair | De-click, De-hum, Denoise, Noise Suppression, De-ess, De-reverb | The suite's shared restoration effects, run over the selection |
| Repair | De-plosive, Mouth De-click, Breath Control, Spectral Gate | The voice and spectral repair nodes, run over the selection |
| Tone and dynamics | Leveller | Rides the level toward a Target, by at most Most change, at a Speed |
| Tone and dynamics | Parametric EQ, Three-band EQ, Graphic EQ (10, 20, 30 bands), Notch Filter, Filter, Spectral Filter, Speech Enhance, Vocal Enhancer, Compressor, Expander and Gate, Limiter, Maximiser, Dynamics, Multiband Compressor, Mastering, Dither, Polarity Invert | The suite's shared tone and dynamics effects, run over the selection |
| Match | EQ Match | Gives the selection the reference's tonal balance (Amount) |
| Match | Ambience Match | Adds the reference's room tone where the selection's background is quieter |
| Voice and pitch | Pitch Shift, Voice Pitch, Voice Formant | The shared pitch effects, run over the selection |

The effects and nodes run offline over the selection with half a second of the audio before it
as a run-up, and their processing delay is measured and taken out, so the result lines up with
the audio around it. **Only the selected frequencies** keeps a module's change inside the
selection's frequency band and leaves the rest exactly as it was; Spectral Repair always works on
the box. The Match modules need a **Reference**: save a selection of the sound to match (see
[Spectrogram](#spectrogram)) and choose it.

**Repair Assistant** (under the module settings) looks at the selection, or the whole recording
when nothing is selected: **Diagnose** lists the problems it finds (DC offset, clipping, clicks,
hum, background noise, harsh sibilance, low level), each with a measurement and a proposed fix,
and each is a switch. **Select** selects where a problem happens first; **Open in Modules** loads
the fix as a module with its settings, to preview and tune it. **Apply Fixes** runs the
switched-on fixes in order over the stretch it looked at, as one edit that **Undo Edit** takes
back. After any edit the findings are stale and it asks to diagnose again.

**Batch** (under the Repair Assistant) runs a repair over many files in the background: type
files and folders, one per line (a folder gives its audio files, not those in folders inside it),
and a **Results folder**. **Repair** is **Each file's proposed fixes** (the Repair Assistant's
chain for that file), **The chosen module** (a repair effect or De-clip with its settings) or
**No repair**; **Loudness target** then brings each file to the Target under the True-peak
ceiling, measured and limited across all its channels (mono, stereo, 5.1, 7.1 or 7.1.2; other
channel counts are refused by name). Every channel goes through the same steps, and each result
is a float WAV with the file's channels, sample rate and markers, named after it in the results
folder (never over the source). Each file's line says how many steps ran, its channels and its
loudness, or why it failed; **Cancel Batch** stops after the current step. `weavecraft-cli
spectral batch` does the same, with `--loudness` and `--ceiling`.

**Search** filters the modules. **Bypass**, **Listen to removed** and **Loop** choose what the
preview plays and shows: the selection as it was, exactly what the module takes away, or the
result. **Play Preview** plays it (looped over the selection while **Loop** is on); switching
Bypass, Listen to removed, Loop or a setting while it plays carries on from the same place with
the new sound. For a module that keeps the length (Gain, Loudness Normalise), the result plus what
it removes is exactly the selection as it was. **Result file** and **Export Result** write the
module's result on the selection (what Apply would put in) as a WAV file.
**Apply** replaces the selection with the result; **Undo Edit** takes it back. **Preset**,
**Save Preset** and **Delete Preset** keep settings per module (in the app's settings folder).
Alt+1 … Alt+9 load the first nine presets; Alt+Shift+1 … 9 (or Shift-click) load and apply.

The preview plays on the graph's output device (see [Spectrogram](#spectrogram)).

### Loudness

Reads the recording to a delivery **Standard**: EBU R128 broadcast (−23 LUFS), ATSC A/85
broadcast (−24 LUFS), Music streaming (−14 LUFS) or Podcast (−16 LUFS). It shows **Momentary**,
**Short-term**, **Integrated**, **Loudness range**, **True peak** and **Sample peak**, whether the
programme is within the standard's tolerance and under its true-peak limit, and the loudness of
the current **Selection**. **Reset** starts the programme measurement again from now.

### Notes

Note objects on a pitch grid. Type a **Clip file** path and **Open clip**, or use **Demo clip**,
then **Detect notes** (it runs in the background; **Cancel** stops it).

- Click a note, or Tab to the canvas and use Left and Right, to select it.
- Up and Down move its pitch a semitone (with Shift, ten cents). **S** splits it in the middle,
  **J** joins it with the next note, **R** rejects or restores it, **O** says it was heard an
  octave too high and Shift+O an octave too low. The same commands are buttons under the canvas:
  **Split**, **Join with next**, **Reject note** or **Restore note**, **Heard an octave high**,
  **Heard an octave low**.
- The note's edit as sliders: **Pitch (semitones)**, **Drift**, **Vibrato**, **Formant
  (semitones)**, **Level (dB)**, **Time move (s)**, **Length** and **Sibilants (dB)**.
- **Correct pitch to key** (major or minor) or **Correct pitch to semitones** for every note.
- **Export MIDI** writes the notes beside the clip as a `.mid` file (or `notes.mid`).
- **Render edits** renders the clip with the edits; **Undo note edit** and **Redo note edit** step
  through the note edits.
- **Play Clip** plays the clip as opened; **Play Edit** plays the rendered edits. **Compare with
  original** switches Play Edit to the clip without its edits, from the same place, so you can
  switch back and forth while it plays. A playhead runs across the note canvas.
- **Edit file** and **Export Edit** write the rendered edits as a WAV file at the clip's sample
  rate.
- **Scale**, **Root** and **Tuning** choose what **Correct Pitch to Scale** snaps each note's
  pitch centre to, by **Amount**: a named scale (chromatic, major, minor, harmonic minor, dorian,
  mixolydian, the pentatonics, blues) in **Equal** temperament (any **Steps per octave**; 24 is
  quarter tones), in **Just intonation**, or every step of a **Scala file** (`.scl`, the public
  text format) read by **Load Tuning**. **Level Notes** moves each note's level toward the
  average by the amount.
- **Detect Tempo** finds the recording's beats, following its drift, and shows them on the
  **Tempo lane** under the notes with the local tempo. Click or drag a beat, or focus the lane and
  use Left and Right to pick one and Delete to remove it; **Earlier** and **Later** move it 10 ms,
  **Add Beat After**, **Remove Beat**, **Double Tempo** and **Halve Tempo** edit the map, and
  **Undo Tempo Edit** takes each edit back. **Quantise to Beats** moves each note's start toward
  the nearest step of a **Grid** of 1/1 to 1/4 beat on those beats, by the amount.
- The chord lane under the tempo lane names the chords the notes make, a bar at a time.
  **Export MIDI** writes the notes and the chords as two tracks at the detected tempo.
- **Edit**: **One voice** is the editor above; **Chords** edits the notes inside chords.
  **Detect chord notes** finds every pitch sounding in each frame (up to six) and joins them into
  notes, in the background. Click a note, or Tab to the canvas and use Left and Right; Up and Down
  move its pitch a semitone (Shift: ten cents), R rejects or restores it, A assigns it as an
  overtone of the note below it that sounds with it (its energy then moves with that note; a
  line ties them), Shift+A frees it. The panel under the canvas has the same as buttons, **Split**
  and **Join with next**, **Pitch** and **Level** sliders, and **Overtone levels**: the
  fundamental's and each overtone's level in dB, for changing the note's timbre on its own.
  **Render chord edits** renders them (each edited note is lifted out with a harmonic mask, moved
  and added back, so the other notes stay as recorded); **Play Edit** and **Export Edit** then
  play and write the result. **Undo chord edit** and **Redo chord edit** step through the edits.
- **Tracks and guide** holds more takes beside the clip (up to 16): type a **Track file** and
  **Add Track** (its notes are detected in the background), or **Make Double** to add a double
  of the clip (the same performance with a slow wander of up to **Double width** × 25 ms in
  timing and × 12 cents in pitch). Their notes are drawn faintly behind the clip's own. One take
  is the **Guide**; **Edit** swaps a take with the clip, so any take can be edited, and
  **Remove** drops it. **Match Pitch to Guide** moves each note that sounds in unison (or
  octaves) with a guide note to the guide's pitch centre and vibrato, by **Amount**, and leaves
  harmonies at their own pitch; **Quantise to Guide** moves note starts toward the guide's note
  starts. With **All tracks** both work on every take, not only the clip (**Undo Track Edit**
  takes back the other takes' edits; the clip's go through Undo note edit). **Protect** leaves a
  stretch (from, to, seconds) as recorded. **Align to Guide** plays the clip in time with the
  guide (dynamic time warping on the sound itself, as tight as **Tightness**, protected stretches
  kept), and Play Edit and Export Edit use the result.

The clip and its note edits are saved with the document (see [Files](#files)); playback uses the
graph's output device (see [Spectrogram](#spectrogram)).

Limits: note edits have their own undo list (Undo note edit), not the document's.

### Layers

The clip's stems as lanes under one spectrogram of the source, each with **Mute** and **Solo**, a
**Mix** lane, and a line saying how closely the stems sum back to the source.

- **Split into**: Song: vocals, drums, bass, other; Drums: seven stems; Dialogue, music and
  effects; Harmonic and percussive. Then **Separate**. The status says which method did it.
- **Isolate dialogue** with a **Dialogue isolation strength** splits the clip into dialogue and
  background.

Every preset separates by signal processing. Only the Song preset has an AI model in this build,
**AI Stem Separation**, which is research-only and used only after its licence is accepted and it
is downloaded (see [AI Stem Separation](#ai-stem-separation-research-only)). The drum and dialogue presets name
models that are not in the catalogue, so they always use signal processing.

**Play Mix** plays the stems' mix with mute and solo; changing mute or solo while it plays
carries on from the same place with the new mix. Each stem's **Play** button plays that stem
alone. A playhead runs across the source spectrogram. **Mix file** and **Export Mix** write the mix
(with mute and solo) as a WAV file; **Stems folder** and **Export Stems** write each stem into the
folder (made when missing) as `vocals.wav`, `drums.wav` and so on.

Playback uses the graph's output device (see [Spectrogram](#spectrogram)). Stems are not saved
with the document: run Separate again after opening it.

### Editing for a host

Another program can open a sound in WeaveCraft and take it back:

```
weavecraft --edit take.wav --at 12.5 --notify 127.0.0.1:9000 --result take-edited.wav
```

WeaveCraft opens the file in the Spectral workspace at that time and tells the host on the
loopback address when it is up. **Send Back** (in the Spectrogram bar, or **File ▸ Send Back to
Host**) writes the edited sound (to `--result`, or beside the file) and tells the host. Only
`127.0.0.1` addresses are meant for `--notify`.

### The clip tools on the command line

`weavecraft-cli spectral` (see [The command line](#the-command-line)) runs the same tools as the
panels, for scripts and batches: `diagnose` (the Repair Assistant's **Diagnose**), `declip`
(**De-clip** in Modules), `inpaint` (**Spectral Repair**, Fill from around), `align` (**Align to
Guide** in Notes), `double` (**Make Double** in Notes), `eq-match` (**EQ Match** in Modules),
`loudness` (**Loudness Normalise** and **Loudness Optimise**) and `transcript` (**AI Transcribe**
in the Spectrogram's words strip). The transcript needs a speech model and none is in this
build's catalogue, so in the app and on the command line it says so instead of writing words.

## The Track workspace

![The Track workspace: the Camera Solve template, its tracks and the solved grid over the Footage](images/weavecraft-track-dark.png)

Point, plane and mesh tracking, mattes, and camera solving, as nodes in the graph. The workspace's
pane shows what the graph makes.

### Footage

The main view: the last frame of the **Texture Out** node, with every track in the graph drawn over
it (feature tracks, plane corners, mesh vertices, roto shapes and the solved 3D points). The strip
above it has **Show tracks** (the overlay), **Track Numbers** (each point's number, for layers of
up to 600 points), **Track Trails** (each point's last sixteen frames joined by a line, so a jump
shows), **Fit Footage** with the zoom beside it, and **Track Layers** (untick a layer to hide it).
With a **Camera Solve** node it reports **Collecting the shot for the solve…**, then **Solved: …
px average error** or **Solve failed: …**.

**Footage File** in the strip brings footage into the graph. Type the path of a `.mov` or `.mp4`
movie whose video is ProRes or Motion JPEG, a folder of numbered pictures, or a name with `####`
for the frame number, and **Open Footage**. The footage is checked first: what cannot be read
changes nothing and the status bar says why. A **Movie File** or **Image Sequence** node is added
(or the one already in the graph gets the new path), wired to the **Texture Out** when that has no
picture and to every tracker whose picture input is free; each of those is one undo step. Press
Play to run it.

### Footage bin and chain

A shot is often more than one piece of footage: a take split into several files, pickups, or
plates from a second camera. **Footage Bin** in the strip opens a column beside the footage that
holds them all, and the chain plays them one after the other as one sequence.

**The bin.** Type the path of a folder of numbered pictures, a name with `####` for the frame
number, or a `.mov` or `.mp4` movie, and press Enter or **Add to Bin**. The footage is read first:
what cannot be read changes nothing and the status bar says why. Each clip shows its first frame,
its frame count, rate and picture size, and the **Camera** it was shot with (1 to 16). **Move Up**
and **Move Down** reorder the bin, **Add to Chain** puts the whole clip at the end of the chain,
and **Remove from Bin** takes it out of the bin and out of the chain. The same footage added
twice gets a name of its own (`plate 2`).

**The chain.** Each entry plays one bin clip from its **In** frame to its **Out** frame (counted
from 1, both included), so a clip can be trimmed and used more than once (**Copy Entry**).
**Earlier** and **Later** move an entry, **Remove from Chain** takes it out. An entry either
starts a new shot, and the trackers start over on its first frame, or, with **Continues the
shot** ticked, carries on from the entry before it, for one take split into several files.
Point numbers never repeat across a cut, so the solve never joins a point in one clip to a
different point in the next.

**Cameras.** Clips with the same camera number are one camera and lens to the Camera Solve and
must have the same picture size. Clips from another camera, or another lens, get their own
number, and the solve gives each number its own lens. A clip of another size on the same camera
is listed under the chain as a **Problem**, the Footage Chain node names it, and a solve that
meets it fails with that reason instead of solving wrongly.

**Use Chain** puts a **Footage Chain** node in the graph (or reuses the one there), sets it to
the first clip's frame rate and wires it to the **Texture Out**, to every tracker's picture input
that is free or fed by a single Movie File or Image Sequence node, to each **Auto Track**'s `cut`
and to the **Camera Solve**'s `camera`; the solve's shot length becomes the chain's. Each of
those is one undo step, as is every change to the bin or the chain.

**The chain strip** under the footage spans the whole chain, clip by clip (a solid line where a
new shot starts, a faint one where an entry continues the shot), with the run's place as a line.
While the graph is stopped, click or drag on it to look at any frame of the chain; with the
keyboard (Tab to it), the arrow keys step a frame, Page Up and Page Down jump to the previous or
next clip, and Home and End go to the ends. The status bar says which clip and frame it shows.
Playing shows the run's own frames again: tracking always runs the chain from its start.

The Tracks pane's error graph marks where each new shot starts and names the clip and frame
under the pointer.

### Looking at the footage

Scroll to zoom in on the pointer (up to 16 times), drag to move the zoomed picture and
double-click to fit it again. Hovering a point reads its layer, number, place and score; clicking
picks the track, which is then ringed in the footage and graphed in the Tracks pane. The
footage's context menu has the same switches and layers.

**Export cameras** writes the solved cameras and points as a COLMAP text model in a folder next
to the document, for training splats elsewhere. Save the document first.

### Tracks

Three parts. **Layers** lists every track output in the graph with its colour in the footage and
its number of points: the box hides the layer in the footage and the name selects the node.
**Solve** says where the camera solve stands and selects its node. **Errors** is the error
browser: it reads the graph's **Track Error Browser** node (**Add Track Error Browser** adds one
when there is none) and lists the tracks with **{n} tracks, {bad} above the limit**, ordered by
**Worst error**, **Mean error** or **Track number**, optionally **Only above the limit**. Each row
says whether the track is within the limit and has a bar of its worst error against it. The
chosen track (the one picked here or in the footage) is graphed over time against the limit;
hover the graph to read a frame's error. Fix or drop a bad track in the graph; the node's tracks
output can leave the bad ones out. Once the camera is solved, **Tracker jumps** and **Solve
error** switch the list between the Track Error Browser's jumps and the solve's reprojection
error: how far, in pixels, each solved point lands from its track in every frame, against the
Camera Solve's **Max error (px)**.

**Refine Solve** (once solved) works on the kept solve: it drops the observations above the error
limit, solves again the frames whose error is above **Refine: max frame error (px)** from their
neighbours, and fits everything again, without collecting or solving the shot from the start. Each
press is one undo step (it counts up the node's **Refinements**). While it runs the last solve
stays shown; if it fails, the last solve is kept and the node says why.

**Survey** gives the solve known geometry. Pick a track in the footage, type its **X**, **Y** and
**Z** and press **Survey Track**: three or more surveyed tracks place the solve in your world
(position, turn and scale) and hold it there in the adjustment. **Add Distance** sets a measured
distance between the picked track and the **Other track**, which gives the solve its scale. Each
entry is listed with **Remove**. The survey is the Camera Solve's **Survey** text, one line each
(`point <track> <x> <y> <z> [accuracy]` or `distance <track> <track> <length>`), editable in the
inspector too; a change solves the kept shot again at once, and lines that are not understood are
named on the node.

**Lens.** Wire a **Camera Sensor**'s `fov` into the Camera Solve's `fov` input and the solve
starts from that camera and lens instead of **Field of view guess (°)**; turn **Solve focal
length** off to hold it. **Choose lens model** fits seven distortion models (none, three radial
Brown-Conrady variants, the full Brown-Conrady model, two division models) to the shot's own
tracks after the first solve, keeps the one the information criterion prefers and refines with it;
the Tracks panel names it (**Lens model: …**), or says it was not used when the refit came out
worse. **Zooming lens** gives every run of **Zoom: frames per focal length** frames a focal
length (and, with **Solve distortion**, a distortion) of its own, so a zoom is solved; the `fov`
output follows it frame by frame and can drive **Lens by Zoom and Focus**.

**Printed markers.** Wire a **Marker Finder**'s `corners` into the Camera Solve's `markers`
input and set **Printed marker size (units)**: the lowest-numbered marker seen whole in two or
more frames becomes the ground (lying flat, centred on the origin, its top edge along X) and
gives the solve its scale, so the camera comes out in real units. A survey of three or more
points takes its place.

**Moving objects.** Wire a tracker that follows only the object (a Plane or Mesh Warp Tracker on
it, or Auto Track under the object's matte) into the Camera Solve's **object** input. After the
camera, the solve finds the object's motion against it: **object_x/y/z** and **object_pan/tilt/
roll** per frame, **object_error** its error in pixels. Its size cannot be told from pictures
alone; **Object scale** sets it.

**360° footage.** Set the Camera Solve's **Footage** to **360° (equirectangular)** and track the
equirectangular frames as they are. The solve sees each frame as the six faces of a cube (90°
cameras sharing one centre, held together by their known turns), so tracks on every side of the
camera count; it plays back one camera per frame (the cube's front face, looking at the middle
of the picture) and draws the solved points on the equirectangular frame. Dense depth, the lens
choice and the object solve work on flat footage only; the node says when it left them out.

**A second camera.** Track a second camera's footage with its own tracker and wire the tracks
into the Camera Solve's `witness` input and its picture into `witness_in`; frame *n* of it must be
the same instant as frame *n* of the main shot. **Second camera** says what it is: a **Witness
camera** filming the same moments from elsewhere (its own lens, solved with the main camera
through the points both see), a camera **Fixed to the main camera** (bolted on: one offset,
found by the solve and held for every frame, so frames it sees too little of still get a pose),
or the other eye of a **Stereo pair (measured baseline)** (fixed side by side **Stereo baseline
(units)** apart, which also puts the solve in those units). The two trackers number their tracks
on their own; the solve matches a few frames of both cameras by their features and joins the
tracks on matched points, and says so when none matched. Feed it the two halves of a stereo
frame through **Stereo Split**.

**Articulated objects.** An **Articulated Solve** node fits a chain of jointed parts (an arm, a
door on its hinges, a crane) to tracks on the parts, every frame, in the solved camera: wire the
tracks into `tracks`, the footage into `in`, and the Camera Solve's **x, y, z, pan, tilt, roll**
and **fov** into the same inputs (without them the camera stands at the origin). Build the chain
in the Tracks panel's **Articulated Chain** section: give a joint a **Name**, a **Parent** (or
the root, which moves freely), its **Place in the parent** and how it **Turns** (**Fixed**,
**Ball**, or **Hinge** about an **Axis** **From (°)** **To (°)**), and press **Add Joint**; then
pick a track in the footage, choose the joint it sits **On joint** and its place on that part,
and press **Tie Track**. Each change is one undo step, and the chain is fitted again on the next
frame: the bones and the marker misses are drawn over the footage, and the panel shows the fit's
error and the joint angles as you edit. The node gives out the root's position, the first six
joint angles in degrees and the whole posture as data. The chain is its **Chain** text, one line
each (`joint <name> parent <name or -> at <x> <y> <z> fixed|ball|hinge <ax> <ay> <az> <from>
<to>` and `marker <track> on <joint> at <x> <y> <z>`).

### Export Shot

**Export Shot** (beside **Export cameras** above the footage) writes what the shot gives other
apps into a folder named `<document>-export` next to the saved document, one preset at a time:
**Blender (script and USD)** (a Python script to run in Blender's Scripting workspace that builds
the animated camera and the points, with the USD layer beside it), **USD camera and points**,
**Nuke camera** (a camera node whose transform is an animated matrix, with focal length and film
back), **COLMAP model (for splats)**, **Point cloud (PLY)** (the Camera Solve's cloud, dense when
Dense depth is on), **ST-map (EXR)** (from a Lens Distortion node) and **Matte layers (EXR)**
(from a Matte Layers node, one multi-layer file). **Sensor width (mm)** sets the film back the
focal lengths are given against. The camera presets wait for the solve; the others say what they
need. **FBX camera and points** (binary FBX: the camera keyed per frame with its focal length,
the points as a mesh), **Alembic camera and points** (the animated camera and a point cloud),
**Maya camera (.ma)** (a keyed camera to open or import) and **After Effects camera (script)** (a
script that builds a comp the size of the footage with the keyed camera) cover the other 3D and
compositing apps. All are Y up; frame numbers start at 1 in Blender and Nuke and at 0 in USD.

### Handles on the footage

Select a **Plane Tracker** and its four start corners appear on the footage as numbered
handles; a **Face Tracker** or **Mesh Warp Tracker** shows its box, a **Prompted Cut-out** its
subject point, background point and box. Drag a handle to place it. From the keyboard, focus the
footage, choose a handle with **[** and **]** and move it with the arrows (**Shift** moves
further). Each move is one undo step.

A **Matte to Shapes** node shows every point of its shapes as a handle. Moving one keeps the
change as the node's **Point edits**, in the frame the shapes were traced in, so with a plane to
follow the moved point rides the plane like the rest of the shape. Shapes are traced once when
they follow a plane or when **Keep traced shapes** is on; edit them then (otherwise they are
traced again every frame).

### Track Curves

The last part of the Tracks panel. With a **Track Corrections** node in the graph (**Add Track
Corrections** adds one fed by the picked track's tracker; wire its output on to what used the
tracker) and a track picked, it draws the track's **X** and **Y** over the frames as they come out
of the node while the graph plays, with each correction key as a diamond. Drag a curve at a frame
to put the track there: that sets a key at the frame. Click to move the frame cursor. From the
keyboard, focus the curves: the left and right arrows move the cursor, up and down nudge x,
**Shift** with up and down nudge y, **Delete** removes the key at the cursor. Between a track's
keys the correction changes in a straight line, before the first and after the last it holds;
set a key of no correction to end one. Each change is one undo step on the node's **Keys** text
(`<track> <frame> <dx> <dy>` per line). A roto shape's points are tracks too: put Track
Corrections after Matte to Shapes to key them over time.

### Working with the Track nodes

A typical chain: a picture source → **Tracking Prep** → a tracker (**Point Tracker**, **Auto
Track**, **Plane Tracker**, **Mesh Warp Tracker**, **Face Tracker**) → **Track Error Browser** →
**Camera Solve**, **Stabilise**, **Corner Pin** or **Track Overlay** → **Texture Out**. The
trackers' outputs are also control values (position, motion, angle, scale), so a track can play
a sound, as the `track` template shows. The full list is under
[Track](#track-21-nodes).

For printed markers, `weavecraft-cli marker <id> marker.png` writes one of 32 square markers for
the **Marker Finder** node.

Headless runs for farms and scripts: `weavecraft-cli track shot.weave …` (exit codes in
[The command line](#the-command-line)), and `weavecraft-cli track <frames-dir> --out <dir>` to
track and solve a folder of frames into a COLMAP model.

Limits: footage is a picture sequence (camera raw frames included) or a ProRes or Motion JPEG
movie; other movie codecs are named in the status bar and not opened. Blender's Alembic import
reads the camera's focal length once, so a zoom comes in at its first frame's focal length there
(the file keys it on every frame); the Maya and After Effects files are checked by their structure,
not yet in those apps.

To pick a distortion model, `weavecraft-cli lens choose pairs.txt` reads lines of ideal x y and
observed x y (normalized: centred on the principal point, in units of the focal length, as from a
grid shot), fits no distortion, three radial Brown-Conrady variants, the full Brown-Conrady model
and two division models, and prints each one's error and score with the best first; the score is
the Bayesian information criterion, so an extra coefficient must earn its place. Finding the grid
in footage is not built yet: the pairs come from elsewhere.

## The Foley workspace

![The Foley workspace: the Bouncing Ball template playing](images/weavecraft-foley-dark.png)

Procedural and physically modelled sound.

### Sound Models

The main view: one button per Foley model (**Impact**, **Footsteps**, **Wind**, **Rain**,
**Whoosh**, **Engine**, **Debris**, **Fire**, **Water**) that adds it to the graph, a scope of the
sound that played last, and the live picture. Drive the models with triggers (a **Metronome**, the
**Bouncing Ball**'s contacts) or controls (an LFO, a Curve, a MIDI fader) and shape them in the
Inspector. Physics contacts are heard live: while audio is on, the audio clock runs the physics
clock inside each block, so a landing strikes its sound on the sample it happens.

- **Whoosh**: each trigger is one pass of **Pass length**, closest at **Closest at** (a share of
  the length), as strong as the trigger; **Sweep** sets how far the pitch rises and falls with the
  pass, **Whistle** adds a narrow tone. Wire a control into **speed** to sweep it by hand.
- **Engine**: firing pulses at **Revs per minute** with 1 to 8 **Cylinders** (four-stroke) through
  the body's resonance at **Body (Hz)**; **Load** makes it louder and harsher, **Roughness** makes
  it lope. The revs follow their input like a flywheel.
- **Debris**: a trigger breaks loose **Pieces per trigger** small pieces of stone, wood, glass or
  metal that fall over **Spread**; each hit on the **pieces** input (particle contacts, say) is one
  more piece.
- **Fire**: a roar with crackles and the odd pop; **Intensity** drives both.
- **Water**: a stream of bubbles that rise in pitch as they close, over a wash; **Flow** sets how
  many.

### Variations

Batch variations of the patch into named, tagged WAV files for a sound library. Set the **Name**,
the number of takes, **Length (s)**, **Variation amount**, **Seed** and **Folder**; under **Name
and tag for sound libraries**, **Category**, **Subcategory**, **Creator** and **Source**. **Render
Variations** renders in the background; each take's peak is listed. The same plan always gives
the same files. Tick **Game manifest** to also write `<Name>_manifest.csv` and
`<Name>_manifest.json` beside the takes (event, random container, category, seed, length and
levels per take) for game audio tools to import with the files.

**Play Next Take** hears the batch the way a game's random container plays it: each press picks
the next take by the **Playback** rule (**Random, no repeats**; **Shuffled rounds**, every take once
per round; or **In order**) and plays it live from the start, without changing the document (the
next edit or rewind plays the patch itself again). Take *n* sounds the same as file *n* of the
batch, and as take *n* of the runtime's `Container` with the same seed and amount.

### Picture

Plays a folder of numbered pictures, or a QuickTime or MP4 movie whose video is ProRes or Motion
JPEG, in time with the transport, to make sound to picture. Type a **Picture folder** (or a movie
file) and **Add Picture**; it shows **Frame … of … at … fps**: pictures play at the document's frame
rate, a movie at its own. A movie in another codec is refused with a message naming its codec. The folder is kept as
a media reference in the document, so **Package Project…** carries it.

### Sound Library

Every Foley model with each of its named choices (**Impact · Metal**, **Footsteps · Snow**), the
voice racks' presets (**Creature Voice · Giant**, **Machine Voice · Radio** and more) and the
patches you saved, each with tags.

- **Search sounds** narrows the list by words in the name, type or tags; the tag buttons under it
  filter by tag (an entry must carry every tag that is on).
- The **Similarity map** places every entry by how it sounds: each is played the same way and
  described (spectral shape, brightness, noisiness, envelope), and similar sounds land close
  together. A click picks the nearest dot; the list is the keyboard's way to the same entries,
  and the picked entry is ringed and named on the map.
- **Add to Graph** (or a double click) adds the entry as a node with its settings, one undo step.
  A voice preset is an effect: wire a voice or any sound into it.
- **Save Selected Node** writes the graph's selected sound node into the **Library folder** (by
  default `sound-library` in WeaveCraft's settings folder) with the **Tags** typed beside it; it
  shows up in the list, the map and the tag filters. **Reload Library** reads the folder again.

### Foley by example

In the Sound Library, type an **Example recording** (a WAV, AIFF, MP3 or other file the app reads)
and press **Find by Recording**: every sound source in the library is played the way the
recording plays (one trigger per onset found in it), compared with it level-independently, and
listed closest first with its distance; the closest three are numbered on the map and the best is
selected. **Fit to Recording** then adjusts the selected model's numeric settings (or the best
match's) by analysis by synthesis and adds the fitted node to the graph, one undo step.

The same from the command line: `weavecraft-cli foley match <recording>` ranks the Foley models
and named patches, and `foley fit <recording> --out fitted.weave` fits the closest one and saves
the patch.

Limits: nine models and two physics sources; the material and object editors are not built.

## The Splat workspace

![The Splat workspace: the sample scene in the Splat View, with the Selection panel](images/weavecraft-splat-light.png)

Gaussian splat scenes: view, select, edit, measure, place and export, and train splats from
photos.

### Splat View

Open a scene: drop a `.ply`, `.compressed.ply`, `.spz` or `.glb` file on the window, type its path and
**Open Splat File**, or **Use Sample Scene**. `--splat <FILE>` opens one at start.

- **Tools**: **Orbit Tool** (drag to orbit, right-drag to pan, scroll to zoom), **Select Tool**
  (click to pick a splat, drag to box-select; Shift adds, Ctrl removes), **Measure Tool** (click
  points for distances, and the angle at three), **Note Tool** (click to pin the note text to a
  point). **Frame All** or double-click frames the scene.
- **Selection kind** (shown with the Select Tool): **Box Select** (drag a box), **Lasso Select**
  (drag an outline), **Polygon Select** (click corners, then double-click or **Close Polygon**),
  **Brush Select** (paint over splats; **Brush size** in points), **Sphere Select** (click a splat:
  everything within **Radius** of it) and **Colour Select** (click a splat: everything of a similar
  colour, within **Tolerance**). A plain click picks the splat under the pointer in every kind;
  Shift adds, Ctrl removes, Alt-drag orbits.
- **Handles** (with the Select Tool): **Move Handles**, **Turn Handles** or **Scale Handles** at
  the selection's centre, X, Y and Z labelled. Drag a handle: the status bar shows the amount and
  letting go applies it as one Transform step (one per object with a selection). The tools are icon buttons; a right
  click that does not drag opens a menu with the tools, **Frame All** and the overlays.
- **Display**: **Spherical harmonics** (Colour only, Up to band 1, 2 or 3), **Tone mapping**,
  **Exposure (stops)**, **Field of view (°)**, **Background**, **Grid**, **Grid plane**,
  **Bounding box**, **Camera poses** and **Tint selection**. **Draw splats as** **Splats**,
  **Centres** (each splat as a small solid dot: where splats really are, and stray floaters) or
  **Rings** (splats faint, with a ring around each one's two largest axes; at most 4000 rings,
  thinned evenly). **Draw on the graphics card** (on by default) draws every splat sorted on the
  graphics card; **Transparency** **Sorted** (exact), **Stochastic** (sort-free, averaged over
  samples: faster on huge scenes, a little grainy) or **Automatic** (stochastic for very large
  scenes and while the view moves); **Anti-aliased splats** keeps thin and far splats from
  sparkling. Scenes larger than **Graphics card budget (splats)** stream: cells near the view are
  drawn in full, far ones at coarser levels of detail, and only cells that change are sent to the
  card. The line under the picture says how it was drawn, or why the processor drew it.
- **Keys**: F frames, A selects all, I inverts, D clears the measurement or the selection, H hides
  the selection, L locks it, Delete removes it; Ctrl+Z and Ctrl+Shift+Z undo and redo scene edits.

### Selection

The panel beside the view, in sections:

- **Objects**: show, hide and pick the object to **Work on**, with counts of hidden and locked
  splats. For the active object: **Object name** and **Rename Object**, **Merge into** another
  object and **Merge Objects** (moves every splat across), **Remove Object**, and **Add file** with
  **Add as Object** to bring a second `.ply`, `.compressed.ply` or `.spz` scene in beside the first.
  Each is one undo step.
- **Select**: **Select All**, **Select None**, **Invert Selection**, **Select Faint Splats**
  (more transparent than **Fainter than**) and **Select Large Splats** (biggest axis longer than
  **Larger than**).
- **Splat Data**: a histogram of one **Property** (position X, Y, Z, size, opacity, red, green,
  blue, brightness) over the active object, in **Bins** (log height, so small bins stay visible).
  Click a bar to select its splats, or drag across bars; Shift adds, Ctrl removes. By keyboard,
  focus the histogram, move along the bars with Left and Right (Home, End) and press Space or
  Enter to pick one; **From**, **To** and **Select Range** pick any range.
- **Edit Selection**: **Hide Selection**, **Lock Selection**, **Show All Hidden**, **Unlock
  All**, **Split Selection** (into its own object), **Duplicate Selection**, **Delete Selection**,
  **Crop to Selection** (keep only the selection), **Undo Edit**, **Redo Edit**. **Remove
  Floaters** deletes splats fainter than **Fainter than** and splats with fewer than **Neighbours
  needed** others within **Neighbourhood** (scene units), one undo step per object.
- **Transform**: **Move**, **Rotate (°)** and **Scale**, then **Apply Transform** (about the
  selection's centre; each splat and its view-dependent colour turn with it).
- **Adjust Colour**: **Brightness**, **Saturation**, **Hue turn (°)** and **Tint red**, **green**
  and **blue**, then **Apply Colour** for the selection (the whole active object when nothing is
  selected), one undo step; **Reset Sliders** puts them back.
- **Measure and Notes**: the picked points, **Clear Measurement**, **Note text**, the notes, and
  **Add Camera at View** (camera poses show in the scene and in the web viewer's tour). The
  cameras are listed with a remove button each. **Import Cameras** reads the folder in **Camera
  model folder**: a COLMAP text model (`cameras.txt` and `images.txt`), as photogrammetry tools
  and `weavecraft-cli track` write it, one camera per photo with its field of view, all in one
  undo step (at most 1000 cameras in a scene).
- **Place in the World**: **Set Scale from First Two Points** (with a **Known length (m)**),
  **Level Ground from First Three Points**, **Set Origin to Last Point**, and **Latitude**,
  **Longitude** and **Height** with **Set Location**.
- **Render**: **Write** a **Still picture (PNG)**, a **360° picture (PNG)** (from the view's
  target, two to one), a **Picture sequence (PNG)** (`name_0001.png`, …) or a movie (**ProRes 422
  HQ** or **Motion JPEG**, `.mov`), at **Width** and **Height**. Sequences and movies have
  **Frames** and **Frames per second** and either **Turn about the view** by **Degrees** or **Fly
  through the cameras** (a smooth path through the scene's cameras in order; two or more needed).
  The lens adds depth of field (**Aperture**, **Focus distance**, **Focus on Last Point** from the
  Measure tool) and motion blur (**Shutter (°)** of the turn), averaged over **Samples**. **Start
  Render** runs it away from the interface with a progress bar and **Stop Render** (a stopped
  movie leaves no file). **Play Camera Path** flies the viewer along the cameras in the movie's
  length. Renders use the processor's reference renderer: slow for big scenes and many samples.
- **Export**: **Export Scene** (the file name picks `.ply`, `.compressed.ply`, `.spz` or `.glb`:
  binary glTF with the Khronos Gaussian-splat extension, which game engines and map viewers read,
  view-dependent colour included;
  **Selected splats only** limits it), **Export Collision Voxels** (a `.wcvx` file of solid cells
  and the columns a person can walk on, with **Cell size** and **Head room**) and **Export Web
  Viewer** (a page that shows the scene in a browser). **Web form**: **One HTML file** (everything
  inside; opens from disk), **Page and level files (web server)** (the page plus
  `<name>.lod0.bin` … `lod2.bin`, coarse to fine, fetched in turn so the scene appears after the
  smallest file) or **Zip of page and level files** (`index.html` and the levels in one `.zip` to
  unpack on a web host).

Limits: without a graphics card the viewer draws with the processor reference renderer, at most
720 pixels on the long side and thinned to 200,000 splats, so it is not smooth on large scenes.
While the view turns, view-dependent colour is kept from where it last rested. The scene is saved with the document (see [Files](#files)); its
edit history is not.

### Capture

Photos or a video to trained splats. In **Photos or movie** type a folder of photos or frames, or
a movie file (ProRes or Motion JPEG; up to 300 of its frames are used, spread over its length).
Tick **Frames from a video** for a folder of frames from one moving camera; a movie file counts
as that without the tick. Choose **Pose quality** (**Fast**, **Balanced**,
**Accurate**), **Iterations**, **Background** (**Black**, **White**, **Learned**, **Sky**),
**Even out exposure between photos**, **Remove lens vignetting**, **Densify** (**Clone and
split** or **Relocate**) and the **Splat budget** (it can change while training). **Pose and
train** finds features, matches the photos and solves the cameras, leaves out blurred or repeated
photos, then trains on the graphics card (or the processor). Transparent pixels in PNG photos are
masks: whatever is painted out (people walking through, the sky, a turntable) is left out of
training. **Pause**, **Resume** and **Stop**
control it; the preview turns when dragged and shows the loss and the splat count.

**Save Splats** writes the splats trained so far to the file named in **Save splats to** (`splats.ply` in the photo folder, or beside the movie, unless you change it): `.ply`, `.compressed.ply` or `.spz` by the file
name, written whole or not at all. **Open in Splat View** makes them the Splat View's scene, to
edit, measure and export there. Both work while training still runs (they take the splats as they
are then) and after it. The saved splats are upright, centred and scaled as the preview shows them,
with one colour per splat (no view-dependent colour).

`weavecraft-cli splat-train <folder or movie> --out <file>` trains and saves the same way.

Limits: movies in other codecs than ProRes and Motion JPEG are not read (export frames to a
folder instead).

### 4D splat clips

Splats that move over time, in the Selection panel's **4D Clip** section. Type a `.4dgs` file
or a folder of per-frame splat files (`.ply`, `.compressed.ply`, `.spz` or `.glb`, in name order)
in **Clip file or frame folder**, then **Open 4D Clip**, or **Build from Frame Folder** at
**Frames per second** (each splat is matched from frame to frame, births and deaths fade in and
out, and the motion is smoothed). The viewer then shows the clip: **Time (s)**, **Play Clip** and
**Pause Clip**.

Edits work on splats, not on frames: select splats with any Select tool and they stay selected as
the clip moves. **Delete in Range**, **Hide in Range** and **Move in Range** (by **Move X**, **Y**,
**Z**) apply between **Range from (s)** and **to (s)** (**Whole Clip** clears the range). **Set
In Here** and **Set Out Here** trim the clip at the current time, **Speed** with **Set Speed**
retimes it and **Reverse** plays it backwards; the line below says what is set. **Undo 4D Edit**
and **Redo 4D Edit** step through them. The viewer shows the edits in the clip's own time; trim,
speed and reverse apply when saving.

**Simplify** keeps about **Keep (share of splats)** of the splats in sections of **Section length
(s)**, keeping ids so motion stays smooth; the result is **B**. **Show** switches the viewer
between **Edited (A)**, **Simplified (B)** and **Difference** (where they differ, brightened),
and **Compare Over Time** gives their similarity (mean and lowest, with its time).

**Save 4D Clip** writes the clip with everything baked in to **Save clip to** (`.4dgs`). **Save
and Add to Graph** also adds a **4D Splat Clip** node wired to **Render Splats** and a **4D Clip
Audio** node wired to two **Audio Out** nodes, so the clip and the sound stored with it play with
the transport, in step with everything else; several clips stay in sync. **Close 4D Clip** goes
back to the sample scene.

`weavecraft-cli splat4d info|render|edit|simplify|mix` does the same from the command line.

## Node families

`weavecraft-cli nodes [family]` lists every node type as JSON, with its ports and parameters and
their ranges; the family ids are `audio`, `effects`, `control`, `events`, `midi`, `texture`,
`geometry`, `splat`, `spectral`, `track`, `physics`, `foley`, `data` and `ai`. The Browser shows
the same list. Below, each family's nodes as the app names them.

### Audio (24 nodes)

| Node | Does |
|---|---|
| Test Signal | A test sound: a sine at a level in dB full scale, white or pink noise, a logarithmic or linear sweep between two frequencies over a time (once or repeating; the restart input starts it again), or an impulse train |
| Synth Voice | One synth voice: two detuned oscillators (sine, saw, square, triangle) through a resonant low-pass filter with its own envelope, and a level envelope; each trigger plays the note (parameter or note input) for the gate time, its value the velocity |
| Drum Hit | A synthesised kick, snare, closed or open hat, clap or tom, struck by each trigger (its value is the velocity), with tune, decay and tone |
| Granular | Records the last ten seconds of its input and plays them back as overlapping grains: size, grains per second, how far back (or the position input), spray, pitch and pitch spread; Freeze stops recording so the grains keep playing what is held |
| Oscillator | A band-limited oscillator; its frequency follows the freq input when connected |
| Noise | White or pink noise |
| Gain | Scales a signal; the gain input multiplies the parameter |
| Mixer | Sums four signals, each with its own level |
| Filter | A resonant filter whose cutoff can be modulated |
| Echo | A feedback delay of up to two seconds |
| Level | Follows a signal's loudness (RMS and peak) as control values |
| Pan | Places a mono signal between a left and a right output, equal power or linear; the position can follow an input |
| Audio Math | Combines two signals sample by sample: add, subtract, multiply (ring modulation), min, max, or the absolute value of a; b falls back to a constant |
| Crossfade | Fades from signal a to signal b by a position, equal power or linear, gliding across each block so a jump does not click |
| Sidechain Compressor | Turns a signal down above a threshold (ratio, soft knee, attack, release, makeup), listening to itself or to a sidechain input, and gives the reduction in decibels |
| Meter | Held peak and RMS in decibels and a clip light that stays on for the hold time |
| DC Block | Removes a constant offset and drift below a set cutoff |
| Saturate | Drives a signal into a soft curve, a hard clip or a wavefold, with output level and a mix with the clean sound |
| Control to Audio | Turns a control value into an audio signal, glided so it never clicks |
| Audio Expression | Runs a typed program once per sample, allocation-free on the audio clock. It reads `x` (the input), `y` (its own last output), `x1`..`x4` (the last four inputs), `t`, `sr`, `beat`, the controls `a` and `b`, and eight state registers `s0`..`s7` that keep their values from sample to sample. Write one statement a line (or split with `;`): `s0 = …` sets a register, `out = …` or a bare expression gives the output; up to 32 lines, `//` starts a comment. A two-pole low-pass is `s0 = s0 + 0.1 * (x - s0)` then `s1 = s1 + 0.1 * (s0 - s1)` then `out = s1`. A line that does not compile is named in the node's mark and the input passes through |
| Audio Out | The document's audio output, on every channel, one channel or a pair; several outputs are summed |
| Live Audio In | Audio from an interface or microphone: one channel, a pair summed to mono, or every channel mixed, with gain and monitoring |
| Timecode Signal | SMPTE linear time code as audio, following the transport from a start hour, at 24, 25, 29.97 drop-frame or 30 frames a second |
| Timecode Reader | Reads linear time code from audio and gives the time it carries in seconds and whether it is locked |
| 4D Clip Audio | Plays the spatial audio stored with a 4D splat clip, in step with 4D Splat Clip, heard from a listener circling the clip at an angle and distance |

### Effects (46 nodes)

Every mono-usable audio effect the Craft suite shares is a node (`fx.<id>`), with the effect's own
parameters: Parametric Equalizer, Parametric Equalizer (full), Simple 3-Band EQ, Graphic Equalizer
(10, 20 and 30 Bands), Notch Filter, Scientific Filter, FFT Filter, Enhance Speech; Compressor,
Expander / Gate, Hard Limiter, Maximizer, Dynamics, Multiband Compressor, Tube-modeled Compressor;
Delay, Analog Delay, Multitap Delay, Reverb, Convolution Reverb; Chorus/Flanger, Flanger, Phaser,
Ring Modulator, Tremolo, Vibrato; Amplify, Invert; DeHum, DeNoise, Noise Suppression, DeEsser,
DeReverb, Automatic Click Remover; Pitch Shifter, Voice Pitch, Voice Formant; Distortion,
Bitcrusher, GuitarSuite, Mastering, Vocal Enhancer and Dither. The restoration and pitch effects
are listed first in the Spectral workspace. Effects that need several channels, only measure, or
make sound on their own are left out of the library.

WeaveCraft adds five of its own: **De-plosive** lowers the bass band only while it bursts well
above both the treble and its own recent level (the thump of a p or b); **Mouth De-click** finds
short spikes against the recent curvature of the sound and bridges them, 64 samples late;
**Breath Control** lowers quiet, noisy stretches between phrases; **Creature Voice** is a
voice rack for monsters and small creatures (pitch shift, growl, rasp and a body resonance); and
**Machine Voice** is a rack for robots, radios and announcers (ring modulation, a metallic comb,
bit and rate reduction and a narrow band). Both racks have named presets in the Foley workspace's
**Sound Library**.

### Control (22 nodes)

| Node | Does |
|---|---|
| Value | A constant you can set, map and automate |
| LFO | A low-frequency oscillator: offset plus depth times a sine, triangle, saw, square (with pulse width), random, smooth random or sample-and-hold wave; free in hertz or locked to the beat by a note length; a reset trigger restarts the cycle (see [LFOs](#lfos)) |
| Noise Channel | A value that wanders smoothly along any [noise](#noise) kind, free in hertz or synced in cycles per beat; offset plus depth times the noise |
| Envelope | An attack-decay-sustain-release envelope; each trigger opens the gate for its length |
| Map Range | Maps a value from one range to another |
| Math | Combines two values: add, subtract, multiply, divide, min, max, power, modulo, average, distance, or the angle from b to a in turns; each input falls back to its parameter |
| Function | Applies one function to a value: absolute, negate, reciprocal, square root, square, exponential, natural log, sine and cosine (in turns), floor, ceiling, round, fraction, sign, one minus, decibels to gain and gain to decibels |
| Clamp | Keeps a value inside a range: held at the ends, wrapped around, or folded back; the ends can follow inputs |
| Quantise | Snaps a value to steps of a set size from an offset, to the nearest step, down or up |
| Compare | Gives 1 when a test of a against b holds (equal within a tolerance, not equal, less, at most, more, at least), else 0 |
| Logic | And, or, exclusive or, not-and, not-or and not, on values read as true above a threshold; gives 1 or 0 |
| Select | Picks one of four values by an index, or fades between neighbouring values at fractional indices |
| Slew | Follows its input no faster than a rise rate and a fall rate, in units a second |
| Lag | Glides towards its input with separate rise and fall times, like a level meter |
| Sample and Hold | Holds its input at each trigger, or follows it while a gate is open and holds when it closes |
| Smooth | Glides towards its input |
| Note to Hz | Converts a MIDI note number to a frequency |
| OSC In | Listens for OSC messages on a port and gives the first number of the latest one matching an address pattern (`*`, `?`, `[a-z]`, `{a,b}`), as a value, events and the message text |
| OSC Out | Sends its input as an OSC message to a port or address, when it changes or every time, at most a set number of times a second |
| Touch In | Reads fingers and tagged objects from a TUIO touch surface or tracker, as points (the surface spans -1..1) and the first touch's position |
| AI Hands | The performer's hands from the camera: the points of both hands, and each hand's pinch amount and palm position (see [Hands mode](#hands-mode)) |
| Hand Zone | A region or a string in the camera picture; a hand entering or crossing it fires a trigger, and its size gives a note |

### Events (7 nodes)

| Node | Does |
|---|---|
| Metronome | Triggers on every beat division, in time with the transport |
| Counter | Counts triggers up or down and wraps at its length |
| Trigger | Fires a trigger when a value crosses a threshold (rising, falling or both), ignoring jitter inside its hysteresis, and gives whether it is above |
| Change | Fires a trigger whenever a value moves by more than a tolerance, and gives how far it moved |
| Toggle | Each trigger flips its value between 0 and 1; reset sets it back to where it starts |
| Random | A new random value on every trigger |
| Step Sequencer | Steps through up to eight notes, one per trigger |

### MIDI (4 nodes)

| Node | Does |
|---|---|
| Poly Synth | An eight-voice synthesizer played by MIDI notes |
| Notes | Turns triggers into MIDI notes at the pitch on its note input |
| MIDI In | Notes, a controller, pitch bend and the last note from a MIDI keyboard or controller. Pick the port in the Devices pane |
| MIDI Out | Sends the notes wired into it, a controller and pitch bend to a MIDI instrument or program, and MIDI time code when asked. Pick the port in the Devices pane |

MIDI is the graph's own wire kind; MIDI In and MIDI Out connect it to the ports picked in the
Devices pane (see [MIDI devices](#midi-devices)).

### Texture (35 nodes)

| Node | Does |
|---|---|
| Fulldome Master | Turns a 360° equirectangular picture into a square fisheye dome master (the front at the bottom), for a dome angle of 90° to 230°, tilted toward the front and turned; put it on an output for a dome projector, or render it for a dome player |
| Video Stream Out | Streams its picture on the network as Motion JPEG over HTTP (`http://machine:port/`, or `/frame.jpg` for a still) for browsers, media players and media servers; the JPEG is made on its own thread only while someone watches, at most eight watchers (see [Network video](#network-video)) |
| Panorama View | Looks out of a 360° equirectangular picture as a flat camera: yaw, pitch, roll and field of view (Track workspace) |
| Stereo Split | Splits a side-by-side or over-and-under stereo frame into its left and right eyes |
| Stereo Join | Joins left and right eyes side by side, over and under, or as a red and cyan anaglyph to check depth |
| Video Stream In | Pictures from the network: a Motion JPEG stream or a JPEG still over HTTP, read and decoded on its own thread; reconnects by itself, the last picture holding (see [Network video](#network-video)) |
| Colour Space | Converts between two colour spaces of an OpenColorIO config (see [Colour spaces](#colour-spaces)) |
| Movie File | Plays a QuickTime or MP4 movie whose video is ProRes, Motion JPEG or Hap (Hap, Hap Alpha, Hap Q, Hap Q Alpha; alpha kept), at the movie's own frame rate against the transport or a time input; loop, hold or end; four cue points (seconds) and **Play from** jumps to one and plays on from it (back to **The clock** follows the transport again); outputs the frame number and the length; decodes only the frame on screen; another codec is named in the node's problem (Track workspace) |
| Footage Chain | Plays the document's footage chain (the Track footage bin's clips in order, each from its in to its out frame) at a frame rate against the transport or a time input; loop, hold or end; outputs the chain frame, which entry and which frame of its clip, the clip's camera, a `cut` that is 1 on the first frame of each new shot, and the chain's length; a clip that cannot be read, or a picture size that changes within one camera, is named in the node's problem (Track workspace) |
| Image Sequence | Plays numbered picture files (a folder, or `shot_####.png`) at their own frame rate against the transport or a time input; loop, hold or end; decodes only the frame on screen. Camera raw frames (`.dng`, as a camera's raw video folder holds, and the camera makers' still formats) are developed to a linear picture, turned upright |
| Clip Deck | Four clips on one layer: a launch (its Clip parameter, a Perform control, a link or the launch input) starts on the next beat or bar at the document's tempo and comes in over a number of beats with a **Transition** (mix, wipe across, wipe down, dissolve, through black or iris, with edge softness, as the Crossfader); a follow action (**Then** after **After (bars)**: stop, play again, next, previous, first, last, any other or any clip, among the clips wired in) launches the next clip by itself; decks stacked through Blend are layers with blend modes |
| Draw Path | Strokes and fills a 2D path into a texture: line width, even-odd fill, open or closed, colour |
| Solid Colour | A texture of one colour |
| Gradient | A two-colour ramp: horizontal, vertical, radial, angular or diamond, turned by an angle; past its ends it repeats, mirrors or holds |
| Noise | Animated noise of five kinds (value, gradient, simplex, cellular and cell edges), layered smooth, ridged or turbulent with octaves, roughness and lacunarity, moved by the x and y inputs, drawn between a low and a high colour (see [Noise](#noise)) |
| Shape | A soft-edged circle, rectangle, rounded rectangle, ring, polygon or star (3 to 64 points, inner radius), turned and stretched; its radius and position can follow control inputs (see [Shapes and patterns](#shapes-and-patterns)) |
| Pattern | A repeating grid, checkerboard, stripes, rings or dots between a back and a front colour: repeats, line width, turn, move and scroll, edges smoothed over a set number of pixels |
| Test Card | A test picture to line up outputs and projectors: colour bars at a level, a grey ramp, grey steps, a grid chart with a centre cross and circle, or red, green and blue ramps |
| Text | Draws typed text, or text from a Data wire, in one of the app's fonts (by family name) or a font file: size in pixels, alignment, position, letter and line spacing, colour (see [Text](#text)) |
| Blend | Composites b over a with a blend mode and amount: over, add, multiply, screen, difference, overlay, soft light, hard light, lighten, darken, subtract, colour dodge or colour burn |
| Shader | Runs a WGSL function `shade(uv: vec2<f32>) -> vec4<f32>` for every pixel on the graphics card. It can read `u.time`, `u.frame`, `u.size`, four numbers `u.p` (the P1 to P4 parameters, or control inputs when wired) and two input pictures through `sample_a(uv)` and `sample_b(uv)`. The shader is checked as it is typed: a mistake marks the node with its line and the last good shader keeps running. Without a graphics card the node says so |
| Composite | Stacks up to four layers, each over the ones below by its own transparency and an opacity |
| Transform | Moves, scales and rotates a texture |
| Levels | Brightness, contrast, saturation and hue |
| Curves | Remaps tones of all colours, one colour or the alpha: input black and white points, a gamma, a smooth curve through shadow, middle and highlight levels, and output black and white |
| Blur | A smooth blur of a set radius in pixels (up to 256, the radius can follow an input), both ways or along one axis |
| Crop | Cuts the edges off a texture, giving the smaller picture or keeping the size with the edges cleared |
| Tile | Repeats a texture across and down with an offset; every other copy can be mirrored |
| Mirror | Reflects the left, right, top or bottom half onto the other, or the top-left quarter into all four, about a centre line; or flips the picture |
| Key | Makes part of a picture transparent by its brightness or by closeness to a key colour, with tolerance, soft edge and invert; also gives the matte |
| Threshold | White above a brightness and black below, or the picture cut out where it is darker; with a soft edge and a level input |
| Displace | Shifts each pixel by a map: the map's red and green move it across and down, or its brightness pushes along the slope; edges hold or repeat |
| Feedback | Mixes each frame with the last one, moved and faded: trails and tunnels |
| Scope | Draws the latest audio block as a waveform |
| Spectrum View | Draws a spectrum as bars on a log frequency axis |
| Texture Out | The document's video output |
| Live Camera In | Pictures from one of eight live video sources (a webcam or USB camera), newest frame each tick; the last frame holds; can mirror |

Limit: texture nodes other than Shader draw on the processor; the graphics-card texture path is
not built yet. A shader that never finishes (an endless loop) is stopped after 20 seconds and the
graphics device is opened again.

### Text

The **Text** node draws its **Text** (several lines with line breaks), or the text on its Data
input when one is wired (from Value to Text, say, to show a number). **Font family** picks one of
the fonts built into the app by the start of its name (Inter when empty); **Font file** reads a
TrueType or OpenType file of your own instead, up to 64 MB, and the node's mark names a file it
cannot read. A build without the suite's fonts, such as the command line, needs a font file and
marks the node until it has one. **Size** is the font size in pixels, **Align** left, centre or
right about **X** and **Y** (a share of the picture), **Letter spacing** and **Line spacing** are
shares of the size. The drawing is kept until the text or a setting changes, so still text costs
nothing per frame.

### Shapes and patterns

The **Shape** node (it was called Circle) draws one soft-edged shape: Circle, Rectangle, Rounded
rectangle (**Corner radius**), Ring (**Inner radius**), Polygon (**Points** sides) or Star
(**Points** and **Inner radius**). **Radius** is its size, **Rotate** turns it, **Stretch**
widens it, **Softness** blurs its edge, and x, y and radius can follow control inputs.

The **Pattern** node fills the picture with a repeating Grid, Checker, Stripes, Rings or Dots,
between a back and a front colour. **Repeats** is how many cells fit across the shorter side,
**Line width** the line, stripe or dot size as a share of a cell, **Rotate** turns the pattern
(also from the rotate input), **Move X** and **Move Y** shift it (or the x and y inputs), and the
scroll speeds move it by cells a second. **Edge softness** smooths edges over that many pixels so
fine patterns do not shimmer.

The **Gradient** node ramps between two colours horizontally, vertically, from the centre
(radial), around the centre (angular) or as a diamond; **Angle** turns it and **Ends** says what
happens past the To colour: repeat, mirror back or hold.

### LFOs

The LFO's **Wave** is one of seven: Sine, Triangle, Saw, Square, Random (a new random value
each cycle), Smooth random (glides from one random value to the next) and Sample and hold (reads
its **in** input once a cycle and holds it; with nothing wired it holds a random value). The
value is **Offset** plus **Depth** times the wave; **Range** 0 to 1 makes the wave unipolar.
**Phase** shifts the wave within the cycle and **Pulse width** sets how long the square stays
high.

With **Tempo sync** on, **Length** locks one cycle to a note length at the document's tempo: 4, 2
or 1 bars, 1/2 down to 1/32, dotted 1/4 and 1/8, and triplet 1/4 and 1/8 (a bar is four beats).
The cycle counts beats from the start or the last trigger on the **reset** input, so the wave
stays on the beat as the tempo changes. Length "Rate per beat" keeps the older behaviour: the
Rate is then in cycles per beat.

### Noise

The Noise texture, the Noise Channel and the Noise Field and Displace geometry nodes share one
noise, so a pattern on screen, a wandering value and a cloud of points can come from the same
field:

- **Kind**: *Value* (soft blobs), *Gradient* (smooth hills and valleys), *Simplex* (like
  Gradient, with fewer grid-shaped streaks), *Cellular* (the distance to the nearest of scattered
  cell points: cells and bubbles) and *Cell edges* (bright lines where two cells meet).
- **Layering** adds octaves, each smaller and fainter by **Lacunarity** and **Roughness**:
  *Smooth* sums them, *Ridged* turns each into sharp ridges, *Turbulence* folds them into billows.
- **Seed** picks another noise of the same kind; the same seed always gives the same noise.
- **Speed** moves through the noise over time; the Noise texture's x and y inputs pan it, and the
  Noise Field's x, y, z inputs read the field at a point as a control.

The Noise Field keeps at most a 64 × 64 × 64 lattice. To make a value wander in time with the
music, turn on Tempo sync on the Noise Channel: its rate is then in cycles per beat.

### Geometry (15 nodes)

| Node | Does |
|---|---|
| Shape Path | A 2D path as points in order: polygon, star, circle, spiral or line, with radius, rotation and a turn input |
| Path Resample | Spaces a path's points evenly, trimmed from a start to an end fraction, and gives the point a fraction of the way along as x and y |
| Grid | A flat grid of points |
| Sphere | Points spread evenly over a sphere |
| Transform 3D | Rotates, scales and moves points, each one sized by a named attribute if given; the spin input turns them about Y |
| Attribute Create | Gives every point a named value: a constant, its number along the set (0 to 1 mapped to a range), a random value, animated noise at the point, or its distance from the centre |
| Attribute Math | Works out a named value for every point from two others or a constant: add, subtract, multiply, divide, min, max, power, modulo, average, step and distance. Names can be attributes or the built-ins `x`, `y`, `z`, `r`, `g`, `b`, `a`, `index` and `radius`; writing `x`, `y`, `z` or a colour moves or tints the points |
| Move by Attribute | Moves every point along X, Y, Z or away from the centre by its attribute times an amount |
| Delete by Attribute | Removes the points whose attribute is less than, at most, equal to, at least, more than or between values, or keeps only those |
| Instance | Copies a shape to every point of a point set, sized and turned by the points' `scale` and `turn` attributes, coloured by either |
| Merge | Joins up to four point sets; an attribute missing from one set reads 0 there |
| Colour by Attribute | Colours points along a two-colour ramp by an attribute between a low and a high end |
| Displace | Pushes points along their direction from the origin by animated noise of any [noise](#noise) kind |
| Noise Field | A 3D noise field: a lattice of points (or the input points) coloured by the noise, those below a threshold left out, and the field's value at the x, y, z probe as a control |
| Render Points | Draws points through a perspective camera |

Points carry up to 16 named attributes, one number per point, which travel through every geometry
node; Particles give each point its `age`. Attribute Math, Move by Attribute and Transform 3D run
on the graphics card when their Run on is Graphics card, or on Automatic from 20,000 points up,
with the same arithmetic on the processor when there is no card (a node set to Graphics card says
so in its mark). Instance sizes each copy by its point's `scale`
attribute and turns it about Y by its `turn` attribute in turns, and gives the copies their
point's attributes and a `copy` attribute naming the point.

### Splat (10 nodes)

| Node | Does |
|---|---|
| Splat Dissolve | Breaks splats into particles drifting under wind, turbulence and gravity, stopped by a ground plane and a **Collider** (none, a sphere or a box, at **Collider X**, **Y**, **Z** with **Collider radius or half size**) that they flow around, as its amount rises; each splat leaves at its own moment |
| Splat Cross-dissolve | Turns scene A into scene B splat by splat, each fading and growing at its own moment |
| Splat Cloud | A cloud of coloured Gaussians in a sphere, for testing and looks |
| Points to Splats | One round Gaussian per point, in the point's colour |
| Splat Transform | Rotates, scales and moves splats, turning each Gaussian with them |
| Splat Crop | Keeps the splats inside (or outside) a box |
| Remove Floaters | Drops faint, oversized and far-away splats |
| Render Splats | Draws splats through a perspective camera that can orbit; on the graphics card, falling back to the processor |
| 4D Splat Clip | Plays a 4D splat clip (.4dgs) as splats with the transport or a time input: loop, once or ping-pong, any speed, from an offset |
| Splat File | Reads a `.ply`, `.compressed.ply`, `.spz` or `.glb` splat file as splats (and their **count**), and again when the file changes on disk; a missing or damaged file marks the node and gives no splats |

### Spectral (8 nodes)

| Node | Does |
|---|---|
| Analyse | The signal's spectrum, for viewers and spectral control, and its brightness |
| Spectral Gate | Turns down every frequency bin below a threshold: broadband noise reduction |
| Spectral Freeze | Holds the spectrum while frozen and resynthesises it as an endless pad |
| Pitch Detect | Follows the pitch of a monophonic signal and how clear it is |
| Delta (Removed Sound) | Plays exactly what a process took away: the sound before it minus the sound after it |
| Live Denoise | Removes steady background noise from live input as it plays |
| Live Dialogue | Keeps the voice in live input and turns the background around it down |
| Live Split | Splits live input into its sustained (harmonic) and struck (percussive) parts |

### Track (23 nodes)

| Node | Does |
|---|---|
| Lens by Zoom and Focus | Gives k1, k2, k3, p1 and p2 at the current focal length and focus, blended from a table of measured rows (focal mm, focus m, coefficients), to wire or link into Lens Distortion |
| Find Features | Finds the strongest corners in a frame |
| Point Tracker | Follows one point from frame to frame by matching the patch around it |
| Auto Track | Finds and follows many features; points hidden by something in front coast on their motion and are picked up again. Its `cut` input (from a Footage Chain) starts it over at a new shot, with new point numbers |
| Plane Tracker | Follows a flat region through perspective motion; regions wired to Front are ignored, so planes can be layered |
| Mesh Warp Tracker | Follows a bending or stretching surface (cloth, skin, paper) with a mesh of vertices |
| Face Tracker | Follows a face in a box you draw, live or on footage, as control values; finds it again after losing it. With **Find faces (AI)** on, AI Face Tracking boxes the face for you and boxes it again when the region followed strays from it; without that model it says so and follows the box drawn by hand |
| Head Tracker | Solves a head's position and turn from six landmark tracks and deforms a head mesh to follow them; with AI Faces' **surface** wired to its **surface** input, the mesh is the face's own surface (478 points) placed by the solved pose |
| Corner Pin | Puts an image onto four tracked corners over the frame |
| Track Overlay | Draws tracks over a frame |
| Tracking Prep | Makes a frame easier to track (high-pass, contrast, grade); the pass output is the untouched frame |
| Carry Through Occlusion | Keeps a track alive across lost frames by extrapolating its motion; its score fades as the gap grows |
| Track Error Browser | Ranks tracks by how badly they jump from frame to frame; its tracks output can drop the bad ones |
| Marker Finder | Finds printed square markers: each one's centre, scale from its known size, and angle; its `corners` output gives the Camera Solve the ground and the scale |
| Camera Solve | Collects a shot's tracks, solves the moving camera and a point cloud, and plays the camera back with the solve drawn over the footage. Its `camera` input (from a Footage Chain) gives each frame's camera: each camera gets its own lens, and a camera whose picture size changes stops the solve with that reason. Its `object` input solves a moving object against the camera; Refinements refines the kept solve; the Survey text gives known positions and distances; `report` lists each track's reprojection error. |
| Lens Distortion | Removes or adds lens distortion with the solver's lens model, and outputs an ST-map |
| Camera Sensor | Looks up a camera's sensor size and turns a focal length in millimetres into the lens node's input |
| Stabilise | Removes camera shake: smooths the move, or locks the shot to its first frame. With **Whole shot (frames, 0 = live)** set to the shot's length, the first pass records the move and from then on every frame is smoothed both ways (no lag) |
| Clean Plate | Builds a clean plate from the frames, leaving out what the matte covers, and paints it over the matte |
| Matte to Shapes | Refines a matte's edges and traces it into Bézier shapes whose points are moved on the footage (kept as its Point edits); a plane track makes them follow, Keep traced shapes holds them without one |
| Track Corrections | Moves tracks (or shape points) by hand corrections keyed over frames, made on the Tracks panel's curves |
| Prompted Cut-out | Cuts out the region around a point by its colour (no model needed): a point on the subject, one on the background and a box |
| Matte Layers | Gathers up to four mattes into coloured layers, ready to export as one multi-layer EXR |

**AI Select** (in the AI family) is also opened first in the Track workspace's Browser (see
[AI](#ai)).

### Physics (2 nodes)

| Node | Does |
|---|---|
| Bouncing Ball | A ball dropped under gravity; each landing is a contact event whose value is the impact speed |
| Particles | Emits particles from a point, line, disc, sphere or the emitter input's points, steadily (rate) or in bursts (a trigger on burst adds Burst count); gravity, wind, drag, turbulence and an attractor move them; they fade over their life in fire colours or from a start to an end colour; at most 20,000 live at once |

### Foley (9 nodes)

| Node | Does |
|---|---|
| Impact | A struck object of wood, metal, glass or stone; each trigger hits it as hard as its value |
| Footsteps | Heel-and-toe steps on a surface, one per trigger |
| Wind | Wind with gusts |
| Rain | Raindrops over a soft hiss |
| Whoosh | Air rushing past: each trigger is one pass; the speed input sweeps it by hand |
| Engine | Firing pulses at its revs through the body's resonance; load makes it bark |
| Debris | A shower of small pieces per trigger, or one piece per hit on its pieces input |
| Fire | A low roar with crackles and the odd pop |
| Water | Running water: bubbles over a wash; flow sets how many |

### Data (7 nodes)

| Node | Does |
|---|---|
| WebSocket | Talks to a `ws://` server: sends its text and number inputs, gives the latest message, a number read from it and whether it is connected (see [MIDI and OSC](#midi-and-osc)) |
| Key-Value Store | Talks to a key-value server that speaks RESP: reads a key every so often, writes a key, publishes to a channel or follows one, and gives the latest text and a number from it (see [MIDI and OSC](#midi-and-osc)) |
| Serial Port | Reads lines of text from a serial device and gives the latest line and a number from it; writes its text or number input as a line when it changes (see [MIDI and OSC](#midi-and-osc)) |
| Microcontroller Board | Talks to a board running Firmata over a serial device: analog inputs 0 to 3 as controls (0 to 1), one PWM pin and one digital pin driven from controls (see [MIDI and OSC](#midi-and-osc)) |
| Make Record | Builds a record (a JSON object on a Data wire) from up to four named numbers and a named nested record |
| Read Field | Reads a record's property by its dotted path (`light.colour.r`, `points.2.x`) as a number and as text, and whether it was found |
| DMX Out | Sends DMX levels over Art-Net, E1.31 (sACN) or a USB DMX widget: a grid of colour fixtures sampled from a picture (row by row or snaking, RGB, GRB or BGR) and four channels from controls, at a set packet rate |
| RDM Discover | Lists the RDM devices behind Art-Net nodes on a universe by their unique ids (see [Pixel mapping](#pixel-mapping)) |
| Stage Tracking Out | Sends points as tracked positions over PosiStageNet (tracker 1 is the first point), for media and lighting servers to follow (see [MIDI and OSC](#midi-and-osc)) |
| Stage Tracking In | Receives tracked positions over PosiStageNet as points, in tracker order (see [MIDI and OSC](#midi-and-osc)) |
| Pixel Map Out | Sends a picture to LED grids, strips and lamps over as many as 64 DMX universes by a fixture patch (see [Pixel mapping](#pixel-mapping)) |
| Laser Out | Draws its points as one path on a network laser projector over the ILDA Digital Network (IDN, UDP port 7255), at a set scan rate, with the beam off on the way back to the start (see [MIDI and OSC](#midi-and-osc)) |
| Value to Text | Shows a control value as text |
| Text | Sends the text typed into it on a Data wire: a prompt, a label, a line of lyrics |

### AI (7 nodes)

**AI Depth**, **AI Select**, **AI Image**, **AI Image Server**, **AI Cloud Image**, **AI Cloud
Text** and **AI Faces**; see [AI](#ai).

## AI

![AI nodes added to the visuals template, with the Models Needed window asking before anything downloads](images/weavecraft-ai-light.png)

WeaveCraft runs AI models on your own machine. It ships no model weights: each model downloads
only when you ask, after you agree to it. In the app every AI feature is called "AI …".

### The AI nodes

AI nodes run on the AI clock: when their input changes they hand a job to the model and carry on;
the result arrives later and is held until the next one. They never hold up the sound or the
picture. An offline render waits for each result, so it is complete. A missing model, a licence
not accepted or a failed job is the node's problem mark, never a quiet fallback.

| Node | Model choice | Does | Parameters |
|---|---|---|---|
| AI Depth | AI Depth | How near each pixel is, as a grey picture | **Detail (px)**, **Show** (Near is bright or Near is dark), **At most every (s)** |
| AI Select | AI Select (fast), AI Select | The object under a click, or under tracked points wired to **points**: a soft **mask** and a **cutout**; the picture's analysis is kept between clicks | **Click X**, **Click Y**, **Hard edge at**, **At most every (s)** |
| AI Image | AI Image (cats) | A picture made from noise, or a repaint of its input picture; the seed makes it repeatable | **Steps**, **Repaint strength**, **Seed**, **At most every (s)** |
| AI Faces | AI Face Tracking | The faces in a picture or a live camera, each followed as a layer: **faces** has one track point per face (its id stays with the face), **landmarks** the followed face's six head landmarks (ids 0-5, ready for the Head Tracker), **surface** its 478 points, and **count**, **x**, **y**, **size** and **roll** as control values | **Faces to find**, **Face to follow**, **At most every (s)** |

Limits: the only built-in image model makes 256 × 256 pictures of cats with no text prompt (for
text prompts use **AI Image Server** below). AI Select works on single pictures; it does not follow
an object through a shot by itself (wire tracked points to follow one).

**Text prompts through an image server.** **AI Image Server** makes a picture from a text prompt
with an image server you run yourself, on this computer by default: type the server's port (`8080`
means this computer) or address, and a prompt (or wire a **Text** node into **prompt**). It speaks
the widely used JSON API for image generation (`POST /v1/images/generations`, the picture returned
as base64), which many local model servers offer. **Width**, **Height** and **Seed** go with the
request; **Model name on the server** is sent when filled in. A new prompt or setting asks once;
the picture is held until the next answer, and **busy** is 1 while a request is out. The server's
own model and its licence are yours to choose: WeaveCraft downloads nothing for this node.

**Cloud models (optional).** **AI Cloud Image** (a picture from a prompt) and **AI Cloud Text** (an
answer to a prompt, with optional **Instructions**, as text on a Data wire) use a hosted model
service through the same JSON API. They share **one** endpoint and **one** key, entered under
**Cloud models** in the **Devices** pane (**Use cloud key**) or set with `WEAVECRAFT_CLOUD_URL` and
`WEAVECRAFT_CLOUD_KEY`. The key stays in memory: it is never saved in a document or a settings file
and never shown again; **Forget cloud key** drops it. The endpoint must be `https://`. Until a key
is set the nodes do nothing and say so; the network switch turns them off with everything else.

### The model catalogue

| Id | Shown as | Family | Licence | Download |
|---|---|---|---|---|
| `depth-small` | AI Depth | Depth | Apache-2.0 | 99 MB |
| `select-fast` | AI Select (fast) | Segmentation | Apache-2.0 | 112 MB |
| `select` | AI Select | Segmentation | Apache-2.0 | 375 MB |
| `image-cats` | AI Image (cats) | Image generation | Apache-2.0 | 455 MB |
| `sep-song4` | AI Stem Separation | Audio and music | research only · LicenseRef-Unclear-Weights | 85 MB |
| `faces` | AI Face Tracking | Video | Apache-2.0 | 4 MB |

[models.md](models.md) has each model's source, pinned revision, SHA-256 and paper.

### Agreement and licences

- **Every download needs your agreement** to that model, once. The agreement is kept in the model
  folder (`consent.json`), one per model.
- **Restricted models** are those whose weight licence is outside the suite's allowlist or limits
  use (non-commercial, research-only, use-based or custom terms). They are listed with their
  licence label, link and key restrictions, and download only after you accept that licence for
  that model in the app; the acceptance is recorded with who, when and the licence version
  (`model-licences.json` in the settings folder). Accept it in **File ▸ AI Models…** (see
  below). The command line and the MCP server never
  accept a licence for you.
- Models whose host requires an account are not offered.
- Every file is pinned by URL and SHA-256, checked after the download and again before each load.

Models live in `$WEAVECRAFT_MODELS`, or else in the data folder's `WeaveCraft/models`. They run
on any graphics card through wgpu, or on the processor when no card answers;
`WEAVECRAFT_AI_DEVICE=cpu` forces the processor.

### Models Needed

When a document uses models that are not ready on this machine, the **Models Needed** window opens
(once per document; **File ▸ Check Models…** opens it again). It lists each model once with its
size or why it cannot run (**no model folder**, **licence not accepted**, **no engine in this
build**, **not offered: …**), its licence and its source. **Nothing is downloaded until you say
so.** **Download (… MB)** fetches the missing files in the background and records your agreement;
**Cancel** stops it (a later download resumes); **Not Now** closes the window. When a model waits
for its licence, **AI Models…** opens the window below.

### AI Models

**File ▸ AI Models…** lists every model in the catalogue with its status (ready, not downloaded
and its size, licence not accepted, no model folder, no engine in this build, or why it is not
offered), its licence and its source. A restricted model also shows its key restrictions and a
link to read its licence. Tick **I have read this licence and accept it for this model** and
press **Accept Licence** to record the acceptance (who and when, in `model-licences.json` in the
settings folder); **Withdraw** takes it back. **Download (… MB)** fetches one model in the
background with **Cancel**; nothing is downloaded unasked.

### On the command line

```
weavecraft-cli models                       # every model and its status, as JSON
weavecraft-cli models song.weave            # the models a document needs
weavecraft-cli models get depth-small --agree
weavecraft-cli models remove depth-small    # delete the files and withdraw the agreement
weavecraft-cli check-models song.weave      # what the document needs and lacks; never downloads
```

`models get` without `--agree` says the size and licence and stops. For a restricted model it
refuses and says to accept the licence in the app first. A status is one of `ready`, `needs
agreement`, `not downloaded`, `licence not accepted`, `no model folder`, `no engine in this
build` or a refusal.

### AI Stem Separation (research only)

**AI Stem Separation** splits a song into vocals, drums, bass and other. Its card reads:
"research use only; the weights' licence is unclear (their training data included research-only
sets)". The code it implements is MIT, but the weights' licence is unclear, so WeaveCraft treats
the model as **research use only**: it is a restricted model, listed with its licence link, and
it downloads only after you accept that licence for this model. Nothing is bundled. Without it,
separation uses signal processing.

To use it, open **File ▸ AI Models…**, read its licence, tick **I have read this licence and
accept it for this model**, press **Accept Licence**, then **Download**. After that the command
line's `models get sep-song4 --agree` downloads it too; the command line still never accepts the
licence itself.

### AI in the Spectral tools

The Spectral clip tools ask for a model by name and say when they fall back to signal processing.
In this build only the Song preset has a model card. Dialogue isolation, inpainting and the drum
and dialogue presets name models that are not in the catalogue, so they always use signal
processing, and `spectral transcript` (which has no signal-processing method) always reports
that no speech model is available.

## Hands mode

Play and edit a patch with bare hands in front of a camera: pinch to grab, turn the wrist to turn
a value, draw a trigger in the air, grip the whole graph to move it. Every gesture ends in a
command the app already has, so the keyboard and the mouse keep working, History names each step
and one undo takes it back.

Hands are read by **AI Hand Tracking**, a local model (8 MB, Apache-2.0; see [AI](#ai) and
[models.md](models.md)). Like every model it is downloaded once, after you agree: when Hands is
turned on and the model is not there, the **Models Needed** window opens by itself with its
size, licence and source and a **Download** button (**Not Now** puts it away; **File ▸ Check
Models…** and the **Check Models…** button in the Devices pane's Hands part open it again). Until
the model is there, the status bar, the strip and the Devices pane say so, and no hands are read.
Nothing leaves the computer: the camera picture goes to the model on this machine and nowhere
else.

Turning Hands on also finds a camera when none is picked for hands: the hands camera becomes the
first live video source that has a camera (Source 1 when none has), a source with no camera takes
the first camera the computer lists, and that camera is started. The choices are saved with the
document and can be changed in the Devices pane. Starting the hands camera does not start the
patch.

### Turning it on

**View ▸ Hands** (Ctrl+Shift+H), or **Hands mode** in the Devices pane. A strip appears under the
toolbar: it says whether the hands are **asleep** or **awake** and whether the mode is **Edit** or
**Show lock**, and carries the **Lock** switch and the **Hold to play** and **Hold to rewind**
chips. While Hands is on the node editor is drawn 1.4 times larger, so ports and rows are large
enough to pinch. The camera inset in the bottom left shows the hands as the tracker sees them and
the work box; **Show skeleton** in the Devices pane hides it.

Hands start asleep: nothing they do acts. An open palm held still towards the camera for 0.6 s
wakes them (a ring fills round the palm). They go back to sleep after three seconds with no hand
in the work box, or when the back of a hand is shown for a second.

### The cursor

Each hand has a cursor, and it is where the hand is: the work box is laid over the whole window,
so a hand at a corner of the box has its cursor at that corner of the window, whatever its pose
(an open palm moves the cursor like a pointing finger does). A hand a little past an edge of the
box keeps its cursor on that edge. Near a port the cursor snaps to it. Moving the real mouse takes
the pointer back for a second.

A pinch is the mouse button: whatever a mouse can click or drag, a pinch can (nodes, wires,
Perform controls, the Morph Pad, buttons, menus).

### Gestures

| Gesture | Pose and motion | What it does | Tier |
|---|---|---|---|
| Wake | Open palm toward the camera, held 0.6 s | Hands wake | Free |
| Sleep | Hands down for 3 s, or the back of the hand for 1 s | Hands sleep | Free |
| Show lock | Both palms up toward the camera, held 1.5 s | Switches Edit and Show lock (also Ctrl+Shift+K) | Guarded |
| Clutch | The other hand's open palm, low at the side; or Space held; or a pedal | Allows edits in Show lock | Free |
| Aim | Index finger out | Aims the cursor: near a port it snaps to it (a hand in any pose moves its cursor) | Free |
| Pinch tap | Thumb to index and apart | Clicks | Free |
| Grab and move | Pinch a node and drag | Move Node on release | Edit |
| Wire | Pinch an output, drag to an input | Connect; on empty canvas, the list of nodes that fit | Edit |
| Snip | Two fingers in a V, closed across a wire | Disconnect | Edit |
| Pull apart | Two pinches on empty canvas, pulled apart | The ring of node families between the hands; the node picked through it lands there | Edit |
| Push together | Two pinches pushed together | Closes a search or a menu (Escape) | Free |
| Copy off | Hold a node, pinch it with the other hand and pull | Duplicates it where the second hand lets go | Edit |
| Throw away | Hold a node over the bin at the bottom of the editor for 0.8 s | Delete Node | Guarded |
| Grab and turn | Pinch a parameter in the Inspector, roll the wrist | Change Parameter on release | Edit |
| Fader | Pinch a Perform control, move the hand | Change Parameter or Move Macro | Edit, plays |
| Steer the pad | Pinch the Morph Pad's point, move the hand | Move Morph Point | Edit, plays |
| Pen | Index and middle fingers out together | Draws; a closed loop or a straight line becomes a Hand Zone | Edit |
| Stretch a string | Two pinches away from the graph, pulled apart and let go | A Hand Zone string | Edit |
| Grip the world | One or both fists, moved | Pans the graph; two fists also zoom | Free |
| Part the curtain | Both palms swept apart fast | Fit View | Free |
| Swipe | Open hand swept to one side | The next or previous bookmark | Free |
| Wipe | Open hand swept there and back | Escape; also throws away a ghost zone | Free |
| Rewind circle | Index finger circles anticlockwise; clockwise to redo | Undo or Redo | Edit |
| Play, Stop, Rewind | Pinch and hold a chip of the strip for 1 s | Play, Stop or Rewind | Guarded |

The shortcut overlay (F1) lists them too while Hands is on, and names the gesture beside each command it runs. One gesture of the design is not
read yet: **Push and pull** (a node pushed to a deeper layer) waits for the layered 3D view.

**Grab and turn.** A dial appears where the pinch started. A quarter turn of the wrist sweeps the
whole range; pulling the hand away from the dial makes the steps finer (×0.5 past the first ring,
then ×0.25 down to ×0.1). The value is heard as it moves, a grey tick marks where it started, and
letting go is one undo step.

**Drawing zones.** With index and middle fingers out together the fingertip draws in the camera
picture, wherever the cursor is; folding the middle finger lifts the pen. Coming back to the
start closes the loop. A closed loop becomes a ghost region and a straight line a ghost string;
the ghost is kept after 0.8 s, and a wipe or a fist of the other hand throws it away first. Kept
zones are **Hand Zone** nodes and stay drawn, faint, with their names, while the hands are awake.

### Show lock, the clutch and what cannot go wrong

A performer waves, dances and points at the audience, so the mode is built to ignore all of it.

- **Tiers.** *Free* gestures change nothing in the document. *Edit* gestures are one undo step.
  *Guarded* gestures are destructive or heard by the audience, and need a hold: the ring must
  fill, and moving away empties it.
- **Show lock** (the Lock switch, Ctrl+Shift+K, or both palms held up). Only Free gestures and
  the ones that play the patch (Perform controls, the Morph Pad) are live. Every other edit
  needs the **clutch** while it is made: the other hand's open palm held low at the side, Space
  held down, or a MIDI pedal learned with **Learn clutch pedal** in the Devices pane. A tap still
  selects. Without the clutch the cursor wears a lock and the status bar says which gesture was
  refused.
- **Cancel.** A fist of the other hand drops an unfinished drag or turn, as Escape does. So does
  a hand lost for 300 ms, and letting the clutch go in Show lock. None of them commits anything.
- **A pinch has two thresholds** (it closes at 0.25 palm widths and opens at 0.40), so a hand
  that is nearly pinching does not flicker, and only hands inside the work box count.
- A closed hand is never a click, so gripping the view cannot edit.

### One hand, no pinch, left hand

The Devices pane's **Hands profile**: **Two hands** (the default); **One hand**, where the clutch
is Space or the pedal and a pinch held still on empty canvas opens the node search; and **Dwell
(no pinch)**, where holding the cursor still for 0.8 s clicks. **Editing hand** picks left or
right; **Reduce motion** turns off trails and the glide after a pan.

### Setting up

In the Devices pane, under **Hands**: **Hands camera** picks which of the eight live video sources
the hands are read from (the same source a Live Camera In node can show, or a second camera aimed
at the hands), **Mirror** shows left and right as in a mirror, and **Calibrate work box** sets the
box to where both hands are now, so hold them at two opposite corners of the space you want to
work in. Keep the box low, between waist and chest, elbows near the body: raised arms are for the
show. All of it is saved with the document.

### Hands in the patch

The same tracked hands feed two nodes, so a hand can steer the app and play the patch at once:
**AI Hands** gives both hands' points, and for each hand its pinch amount (0 open to 1 closed)
and its palm's place in the picture (x from the left, y from the bottom, as shown on screen).
**Hand Zone** is a region or a string in the camera picture: a palm entering the region, or
crossing the string, fires its **enter** trigger; **inside**, **x** and **y** follow the palm;
**note** is a MIDI note number that drops an octave for each doubling of the string's length (or
the region's width). They also run on the audio clock while audio is on.

Limits: up to two hands are followed; on a graphics card reading one hand takes about 9 ms and two
about 19 ms, and on the processor five to ten times as long, which is too slow to steer by (see
[performance.md](performance.md));
no layered 3D view; the pen does not draw Curve Editor keys;
pull apart opens the ring of node families and then the ordinary node search, not yet large tiles, and does not open a subgraph; no interface
sounds; one performer (the first left and right hands in the work box).

## Live input devices

### Audio

The **Devices** pane (in the Live workspace, under the graph):

- **Output device** (or **System default**), **Live input** on or off, **Input device**, **Input
  channels** (1 to 64) and **Buffer (frames)** (64 to 2048; 256 when the document names none).
  The choices are greyed while audio runs.
- **Start audio** plays the document on the output device and feeds its **Live Audio In** nodes;
  **Stop audio** stops it. **Refresh devices** lists the devices and cameras again.
- While it runs: the sample rate and the **latency (input buffer, engine ring and output buffer)**
  in milliseconds, the counts of **dropouts**, **input overruns** and **late blocks** with the
  load (in the warning colour once there is a dropout or a late block), and level meters for the
  input and the output.

The device choices are the document's (one undo step, **Change Devices**), so a saved show opens
on the same hardware. With a Live Audio In node in the graph and **Live input** off, the pane
warns that those nodes are silent. A **Live Audio In** node takes one channel, a pair summed to
mono, or every channel mixed; **Gain (dB)**; **Monitor** on to hear the input directly.

Latency is the sum of the input buffer, the engine's ring (two blocks ahead of the device by
default) and the output buffer. A smaller buffer lowers it and raises the risk of dropouts.

### Cameras

The **Cameras** part of the Devices pane works on one of eight live video **Source**s at a time:
pick a **Camera** (or **None**) and its **Size, rate and format** (or **Fastest**), then **Start
camera**. With no camera picked, **Start camera** takes the first one the computer lists and the
document keeps it. While it runs it shows the mode and the counts of frames, dropped and unreadable frames.
A **Live Camera In** node shows the source its **Source** parameter names. Webcams and USB (UVC)
cameras work through the platform's camera interface (Video4Linux, Media Foundation,
AVFoundation), in MJPEG, YUYV, NV12, grey, RGB or BGR.

### MIDI devices

The **MIDI** part of the Devices pane picks a **MIDI input** and a **MIDI output** port (each may
be **None**) and starts both with **Start MIDI** (**Stop MIDI** closes them). The choices are greyed
while MIDI runs and are saved with the document like the audio devices. While it runs the pane
shows the last message that came in and the last one sent, in words ("Note on 60, velocity 100,
channel 1"), with a count and the messages per second. With no port present it says **No MIDI
ports found**; when the computer has no MIDI system at all it says why. A port that cannot open
gives **MIDI could not start:** and the reason in the status bar, and the pane stays usable.

- **MIDI In** (MIDI family) gives the notes of the input port on a MIDI wire, so a keyboard plays
  the **Poly Synth**; it also gives one **controller** (its **Controller number**, 0 to 1), **bend**
  (-1 to 1), the last **note** number, its **velocity** and a **gate** (1 while a key is held). Its
  **Channel (0: all)** filters one MIDI channel. "All notes off" and "all sound off" let go of
  held notes.
- **MIDI Out** sends the notes wired into it, its **controller** input (as **Controller number**,
  only when the value changes) and its **bend** input on its **Channel**, and, with **Send time
  code** set to a frame rate, MIDI time code quarter frames following the transport. Its **sent**
  output counts the messages.
- With no port open, both nodes are silent and their error mark says so; a MIDI In whose port
  goes away lets go of its held notes so none hangs.

**Learning a controller:** right-click a parameter in the Inspector (or press Shift+F10 or the Menu
key on it) and choose **Link to MIDI controller**, then turn a knob or move a fader on the MIDI
input: the parameter is linked to that controller and channel (one undo step, **Link Parameter**)
and from then on follows it across its whole range, on its own scale. **Unlink** in the same menu
removes the link. The link is saved with the document as a link source of its own (MIDI
controller, channel 1 to 16 or any, number 0 to 127), so it also works from files and agents.
Without a MIDI input running the menu entry says to start one first.

**Learning an OSC control:** the same menu's **Link to OSC message** waits for the next OSC
message any **OSC In** node in the graph hears: move a fader in a control app or a lighting desk
that sends OSC to that node's port. The OSC In node that heard it narrows its address pattern to
that message's address (when it had none) and the parameter follows its first number across the
parameter's range: two undo steps, the pattern and the link. With no OSC In node in the graph the
entry says to add one first.

Incoming MIDI is read by the device's own thread into a lock-free queue and reaches the engine at
the next block, on the audio clock when audio is on (no window involved), or with the window's
frames when audio is off. What MIDI Out makes is sent from a thread of its own, one block late at
most. A port that goes away is reopened when it is back while MIDI runs; **Refresh devices** lists
the ports again.

Limits: these nodes have been tested with messages made by the tests, never with a real
instrument; nothing here has been played or heard on hardware. MIDI Out sends short messages
only: no system exclusive, so no MIDI show control cues, and time code is quarter frames only
(no full-frame message on a jump). There is no MIDI clock in or out, no MPE, no MIDI 2.0, and
channel and polyphonic pressure are read but not given as outputs. Virtual ports are not offered
in the pane.

### When a device vanishes

The device list is refreshed every two seconds, so a plugged-in device appears. When an audio
device or a camera goes away, the graph keeps running: the status bar says **An audio device went
away; the show keeps running and reconnects when it is back.** (or the same for a camera), the
pane shows **Waiting for the audio device to come back; the graph keeps running.**, and the
device is reopened with its saved settings as soon as it is back. A device saved in the document
but not connected shows as "(not connected)".

### MIDI and OSC

**OSC In**, **OSC Out**, **Touch In** (TUIO), **DMX Out** (Art-Net and E1.31) and the two
timecode nodes talk to other programs and devices. A network node is off until its address is
filled in; a bare port number (`9000`) means the loopback interface of this computer only, and
another machine is reached only when its address is typed in (`192.168.1.20:9000`). A node that
cannot open its socket or send says why on its error mark.

The **Laser Out** node (Data) draws its points on a laser projector that speaks the ILDA Digital
Network: connect a shape, a text outline or any points, type the projector's address, and the
points are scanned in order as one path at **Points per second** (the beam is off for **Blanked
points between passes** on the return to the start). Each point keeps its colour and alpha; **Size**
and **Brightness** scale the whole drawing. The node sends only the samples due since its last tick,
so the projector always holds the next stretch of the path, and closes the channel (the projector
blanks) when its input empties. It was checked against the published IDN-Hello and IDN-Stream
layouts on the loopback interface, not on a physical projector.

**Stage Tracking Out** and **Stage Tracking In** (Data) speak PosiStageNet, the open protocol stage
trackers, media servers and lighting desks share performers' positions with. Out sends its points
as trackers (tracker 1 is the first point, up to 40) at **Packets per second**, with an info
packet naming the system and each tracker once a second; **Metres per unit** scales them. In gives
the trackers it hears as points, scaled by **Units per metre**, and how many. PSN's usual address
is the multicast group `236.10.10.10:56565`: type that into Out, and `0.0.0.0:56565` into In to
join the group. Limits: speed, orientation and target positions are not sent or read.

From outside, `weavecraft-cli serve` lets other programs play and build the graph: an HTTP server
on `127.0.0.1:7700` describes every parameter and dashboard macro as an OSCQuery-style tree
(`GET /`, `GET /node/3/freq`, `GET /?HOST_INFO`), applies engine commands (`POST /command`) and
runs any agent tool (`POST /tool/add_node`, `POST /tool/render` with `{"seconds": 4, "wav":
"take.wav"}`, or with `"markers": [1.5, 3.2, 4.0]` to render once and cut it into
`take_01.wav`, `take_02.wav`, … one per stretch between markers, the first from the start), and OSC on port 7701 sets parameters (`/node/3/freq 440`) and moves macros
(`/macro/Energy 0.5`) and channels (`/channel/Energy 0.8 2`, the last number a glide in seconds).
Each change is one undo step.

**Host scripts.** The `hosts/` folder of the source has scripts that drive `weavecraft-cli serve`
from other programs (each folder's header says how to install it). **Blender** (`hosts/blender`,
an add-on: Sequencer > Add > WeaveCraft Sound, or `blender -b --python` for batch use) renders the
patch to the scene's length, or one file per stretch between timeline markers, and lays the files
into the Video Sequencer at their frames. **Godot** (`hosts/godot`, the `WeaveCraftRemote` class)
renders to a length or to markers and hands back `AudioStreamWAV` streams for an
`AudioStreamPlayer`, and sets parameters while the game runs. **REAPER** (`hosts/reaper`, a Lua
ReaScript) renders to the time selection, or one file per project marker inside it, and inserts
them on the selected track. Start the server with the folder the sounds go to as its
`--automation-write-root`; the scripts ask for that folder. The Blender and Godot scripts were run
against the server (Blender 5.0, Godot 4.7); the REAPER script has not been run yet.

**Remote control from the app.** The **Remote** panel (Live lower tabs) serves the open document
the same way from the window itself: tick **Serve remote control**. A browser on this machine opens
the address the panel shows (`http://127.0.0.1:7700/remote`) to get the **web remote**: plain forms
(no scripts) with a slider and **Set** for each Perform control, macro and channel (channels with
a glide), and **Go**, **Back** and a button per cue. Control apps read the OSCQuery tree at `/` and
send OSC to the OSC port; scripts post engine commands to `/command`. Each change is applied in the
window as one undo step, as if made in a panel. With **Other devices** ticked (before starting) it
takes requests from other machines on the network, and the panel shows the address a phone uses;
**Announce** then makes it discoverable on the local network as an OSCQuery service (DNS-SD,
`_oscjson._tcp`), so control apps list it without an address typed in. Ports are set in the panel.
`weavecraft-cli serve` has the same web remote at `/remote` and takes `--lan` and `--announce`.
Limits: the app serves the document's controls, not the agent tools (`/tool/…` and `/mcp` stay with
`weavecraft-cli serve`); there is no password, so use **Other devices** only on a network you trust;
the network switch turns all of it off.

The **WebSocket** node (Data) talks to a WebSocket server over plain `ws://` (no `wss://`): it
sends its text input and its number input as messages when they change, and gives the latest
message it received, a number read from it (the first number in the text, or a JSON field such as
`sensor.level`) and whether it is connected. A bare port connects to this computer. All its
network work runs on its own thread, so a slow server never stalls the graph; messages over 1 MB
close the connection.

The **Key-Value Store** node (Data) talks to a key-value server that speaks RESP (the protocol of
Redis-compatible servers): by its **Mode** it reads a key every **Read every (s)** seconds, writes
its input to a key when the input changes, publishes its input to a channel, or follows a channel
and gives each message as it comes. It gives the latest text, a number read from it (the first
number, or a JSON field) and whether it is connected; a bare port connects to this computer
(RESP's usual port is 6379). Its network work runs on its own thread, and replies over 1 MB are
refused. There is no password or TLS (use a server on this computer or a trusted network).

The **Serial Port** node (Data) reads a serial device: a microcontroller or sensor that prints lines
of text over USB. Type the device (`/dev/ttyUSB0` or `/dev/ttyACM0` on Linux,
`/dev/cu.usbmodem…` on macOS, `COM3` on Windows) and pick the **Speed**; it gives the latest
line, a number from it and whether the device is open, and writes its text or number input as a
line when it changes. On Linux and macOS the port is set to raw mode with the system's `stty`
tool, on Windows with `mode`. The **Microcontroller Board** node talks to a board running
Firmata, the open protocol many boards ship as an example sketch (57 600 bits per second by
default): it asks for analog inputs 0 to 3 and gives them as controls from 0 to 1, sets **PWM pin**
to PWM and drives it from its **pwm** input, and sets **Digital pin** to an output that is high
while its **digital** input is 0.5 or more. Both read and write on their own threads, so a device
that stalls or is unplugged shows its reason on the node and never holds up the graph. They were
checked against a file standing in for the device, not against a physical board.

`weavecraft-cli projector <address> power
on` switches a PJLink projector (the password comes from `WEAVECRAFT_PJLINK_PASSWORD`).

MIDI keyboards and controllers come in through **MIDI In** and go out through **MIDI Out**, and a
parameter can learn a MIDI controller (see [MIDI devices](#midi-devices)); MIDI Out can send MIDI
time code. Limits: there is no OSC learn (an OSC In node's value can drive a parameter through a
node link instead), and MIDI show control cues (system exclusive) are written and read by the
engine's library but cannot be sent to a port. Capture cards with
embedded audio, network streams, screen capture and files as live sources are planned
([live-input-plan.md](live-input-plan.md)).

### On the command line

```
weavecraft-cli devices                      # audio devices as JSON
weavecraft-cli devices --midi               # MIDI input and output ports as JSON
weavecraft-cli live show.weave --midi-in "Keyboard" --midi-out "Synth"
weavecraft-cli cameras --modes              # cameras and the modes each offers
weavecraft-cli live show.weave --seconds 60 --buffer 128 --inputs 2
weavecraft-cli live-bench --block 128 --seconds 2
```

- `devices` lists each device's id, name, input and output channels, whether it is the default
  and its sample rates.
- `cameras` lists the cameras; `--modes` opens each briefly to list its sizes, rates and formats.
- `live` plays a document on the audio devices (`--output` and `--input` by id; the system
  default otherwise), with live input, for `--seconds` (10 by default, up to a day). It prints
  the devices, sample rate and latency, then one JSON status line a second (dropouts, overruns,
  late blocks, load, peaks). It exits with 4 when the device ran dry (any dropout) and with 1 when
  the device went away. It does not read the document's saved device choices and does not feed
  cameras. `--midi-in` and `--midi-out` open MIDI ports by name (as `devices --midi` lists them)
  for the MIDI In and MIDI Out nodes, played on the audio clock; the status lines then count the
  MIDI messages in and out.
- `devices --midi` lists the MIDI ports (`id`, `name`) and, when the computer has no MIDI system,
  why (`error`).
- `live-bench` runs every audio node that takes audio on live input and reports what each costs
  per block against the block's time, as JSON. Results are recorded in
  [performance.md](performance.md).

## The command line

`weavecraft-cli` works on documents without a window. Unless a command lists its own exit codes,
it exits with 0 on success and 1 on an error, with the error on standard error. JSON goes to
standard output.

| Command | Does |
|---|---|
| `new <file.weave> [--title T] [--template ID]` | Create an empty document, or one from a template |
| `templates` | List the templates as JSON |
| `nodes [family]` | List the node types as JSON |
| `info <file.weave>` | The document's title, workspace, transport and node and wire counts |
| `run <file.weave> <commands.jsonl> [--out F]` | Apply engine commands, one JSON object per line, then save |
| `render <file.weave> [--seconds S] [--wav W] [--png P] [--no-graph] [--frames F --format png\|exr\|prores --fps N]` | Run the graph offline (4 s by default, up to 600) and write its sound and last frame, or with `--frames` every frame as a picture sequence or ProRes movie |
| `extract <render.png\|wav> <out.weave>` | Restore the graph a render carries |
| `variations <file.weave> --dir D …` | Batch-render named, tagged variations |
| `package <file.weave> <out.zip>` | A project and its media in one zip |
| `unpackage <package.zip> <dir>` | Unpack a package; prints the project's path |
| `check-models <file.weave>` | Which models the document needs and lacks |
| `models …` | The AI models (see [AI](#ai)) |
| `headless <file.weave> …` | Run with no window, with JSON status lines |
| `track <file.weave>… …` | Track documents headless |
| `track <frames-dir> --out <dir> …` | Track and solve a folder of frames |
| `marker <id> <out.png>` | Write printable marker 0 to 31 |
| `devices`, `cameras [--modes]`, `live …`, `live-bench …` | Devices (see [Live input devices](#live-input-devices)) |
| `foley match …`, `foley fit …` | Foley by example |
| `spectral <tool> …` | The Spectral clip tools |
| `audio info\|mark …` | Wide audio files with markers (see [Wide audio files](#wide-audio-files)) |
| `queue <file.weave>… --dir D …` | The run queue (see [Run queue](#run-queue)) |
| `--no-network` | All network access off (see [Turning the network off](#turning-the-network-off)) |
| `splat4d info\|render\|edit\|simplify\|mix …` | 4D splat clips |
| `splat-train <folder or movie> …` | Pose photos, or frames of a movie, and train splats |
| `mcp --automation-read-root R --automation-write-root W [file.weave]` | The MCP server (see [The MCP server](#the-mcp-server)) |

### Documents

```
weavecraft-cli new set.weave --template synth --title "Opening set"
weavecraft-cli info set.weave
weavecraft-cli run set.weave edits.jsonl --out set-2.weave
weavecraft-cli render set.weave --seconds 8 --wav set.wav --png set.png
weavecraft-cli extract set.wav restored.weave
weavecraft-cli package set.weave set.zip
weavecraft-cli unpackage set.zip unpacked/
```

A command file for `run` holds one engine command per line, such as
`{"cmd":"set_param","id":0,"key":"freq","value":440}`; blank lines and lines starting with `#`
are skipped. The first refused command stops the run, names its line, and nothing is saved. The
MCP `commands` tool lists every command with an example.

### Variations

```
weavecraft-cli variations hit.weave --dir takes --count 8 --seconds 1.5 --spread 0.3 \
    --name "steel hit" --category IMPACT --subcategory METAL --creator Me
```

Defaults: 4 takes of 2 seconds, seed 1, spread 0.25. `--plain` leaves out the sound-library names
and metadata; `--peak` sets a peak limit; `--source` the source tag.

`--manifest` also writes `<Name>_manifest.csv` and `<Name>_manifest.json` beside the takes, for
game audio tools: one row per take with the file, the event, the random container that groups the
takes as alternatives of one event, the category and subcategory, the take's number and seed, its
length and its peak and RMS level in dBFS. Limit: it is a sheet such tools import beside the files,
not a project file of any of them.

### Run queue

```
weavecraft-cli queue set.weave other.weave --dir renders --count 4 --seconds 8 --free-models
weavecraft-cli queue set.weave --dir renders --watch --stop-file stop
```

Each document renders `--count` takes (take 1 as the document plays, the others with their own
seeds) as `<name>_001.wav` and, when it has a picture, `<name>_001.png`, one JSON line per finished
job. A `--stop-file` that appears cancels the job running (between audio blocks) and drops the rest;
the exit code is then 3. `--watch` renders a document again each time its file is saved, until the
stop file appears. `--free-models` lets the AI models go after each job. Limit: command line only.

### Wide audio files

```
weavecraft-cli audio info take.wav
weavecraft-cli audio mark take.wav marked.wav --at 1.5:Door --at 3.2:Hit --bits 24
```

`audio info` gives the channels, sample rate, length, markers and metadata of any file the app
reads (WAV, AIFF and the compressed formats). `audio mark` writes a WAV with every channel (up to
64) at its own rate (up to 384 kHz), 16-, 24- or 32-bit or float, adding markers as cue points
named in the file, which other audio editors show as markers. Limits: markers are kept from WAV
files only; `audio mark` writes markers but not the source file's other metadata; the app's
Spectral workspace still works on a mono or stereo clip.

### Turning the network off

`WEAVECRAFT_NO_NETWORK=1` (for the app and the command line) or `--no-network` anywhere on a
`weavecraft-cli` command line turns off all network access: the OSC, DMX, touch and WebSocket nodes
close their sockets and say why on their error marks, `serve` and `projector` refuse to start, the
editor bridge stays quiet and models do not download. Loopback counts too, so no socket opens at
all. In the app the same switch is **Network access** in the **Devices** pane (under **Network**):
untick it and every network node closes its socket at once, the remote control, image servers and
cloud models refuse, and models do not download; tick it to turn the network back on (a node opens
its socket again when its address is next edited). The switch belongs to the running app, not to a
document.

### Playing a patch inside a game

The `weavecraft-runtime` library crate loads a `.weave` patch (from a file or from bytes packed into
a game's data) and renders its sound from the game's own audio callback, any buffer size, with
`Player::set("Node name", "parameter", value)` to turn parameters from game code:

```rust
let mut player = weavecraft_runtime::Player::open(std::path::Path::new("footsteps.weave"))?;
player.set("Impact", "size", 0.4)?;
player.render(&mut buffer); // mono, at player.sample_rate()
```

For variations at play time, `Container::new(doc, takes, amount, seed, Pick::Random)` is a random
playback container: each `container.play()` picks a take (at random without repeating the last,
in shuffled rounds, or in order), nudges the patch by that take's seed exactly as the batch and the
app's **Play Next Take** do, and starts it; `container.render(&mut buffer)` plays it.

Limits: a Rust API only; a C interface for engines in other languages would need `unsafe` code,
which WeaveCraft does not allow. The sound is mono, a parameter change is heard from the next
128-sample block, and nodes that need devices, a window or models give silence.

### Headless runs

```
weavecraft-cli headless install.weave --realtime --stop-file /tmp/stop --reload --status-every 5
weavecraft-cli headless test.weave --seconds 30 --strict --wav out.wav
```

Without `--seconds`, `--realtime` or `--stop-file` it runs 10 seconds. `--realtime` keeps to the
wall clock (a service); without it the run goes as fast as it can. `--reload` watches the file and
applies edits to the running graph, keeping each node's state; a file that does not load is
reported and the old graph stays. Sound goes to the `--wav` file, not to a device (use `live` for
that).

| Exit code | Meaning |
|---|---|
| 0 | ran |
| 2 | the document or the options are wrong |
| 3 | `--strict` and a node was in trouble |
| 4 | `--strict` and a block took longer than it plays for |

### Footage bin and chain

```
weavecraft-cli footage shot.weave add plates/A001_####.exr --name plate --chain
weavecraft-cli footage shot.weave add pickup.mov --camera 2
weavecraft-cli footage shot.weave chain plate:1-120 pickup plate:200-240+
weavecraft-cli footage shot.weave list
```

`footage` edits a document's footage bin and chain and saves it; each change is one engine
command. `add` reads the footage first (`--name` names the clip, `--camera` sets its camera from
1, `--chain` also puts it at the end of the chain); `remove`, `move FROM TO` and `camera NAME K`
change the bin; `chain` replaces the chain with entries `NAME`, `NAME:IN-OUT` (frames from 1, both
included) and a trailing `+` for an entry that continues the shot before it; `chain --clear`
empties it. `list` prints the bin, the chain's segments, its length and its problems as JSON.
`footage help` lists them. Through MCP, the `footage` tool reads the same, `footage_add` adds
footage (inside the automation read root), and the `remove_footage`, `move_footage`,
`set_footage_camera` and `set_footage_chain` commands (0-based frames) go through `apply`.

### Tracking

```
weavecraft-cli track shots/*.weave --seconds 10 --max-bad 2 --report tracking.json
weavecraft-cli track shot.weave --exr mattes.exr --stmap stmap.exr
weavecraft-cli track frames/ --out solve/ --fov 50 --features 400 --distortion --max-error 2
weavecraft-cli marker 7 marker-7.png
```

With documents, each runs for `--seconds` (default 4) and its Track Error Browser nodes report.
`--exr` writes the Matte Layers node's layers as one multi-layer EXR, `--stmap` the first Lens
Distortion node's ST-map; both need one document. With several documents the exit code is the
highest one any gave. [batch-tracking.md](batch-tracking.md) has the details.

| Exit code | Meaning |
|---|---|
| 0 | tracked; no more bad tracks than `--max-bad` (default 0) |
| 1 | a file could not be read, an output could not be written, or the arguments were wrong |
| 3 | more bad tracks than `--max-bad` |
| 4 | nothing was tracked: no Track Error Browser node, or it saw no tracks |
| 5 | the graph reported warnings and `--strict` was given |

With a folder of frames, `track` follows features through the frames, solves the camera and
writes the cameras as a COLMAP text model to `--out`; it exits with 0 when the camera solved and
1 otherwise.

### Foley by example

```
weavecraft-cli foley match door.wav --top 5
weavecraft-cli foley fit door.wav --out door-fitted.weave
weavecraft-cli foley fit door.wav --start "metal plate"
```

Recordings up to 512 MB are read, mixed to mono.

### Spectral clip tools

`weavecraft-cli spectral help` prints them all:

```
weavecraft-cli spectral notes vocal.wav --ops edits.jsonl --json notes.json --midi notes.mid --wav tuned.wav
weavecraft-cli spectral separate song.wav --preset song --out stems/ --mix mix.wav --mute drums
weavecraft-cli spectral module take.wav --module gain --set gain=-6 --from 1.5 --to 3 --out take-edited.wav --result part.wav --removed delta.wav
weavecraft-cli spectral isolate interview.wav --out dialogue.wav --background bed.wav --strength 0.8
weavecraft-cli spectral transcript interview.wav --srt interview.srt
weavecraft-cli spectral diagnose take.wav
weavecraft-cli spectral declip take.wav --out fixed.wav
weavecraft-cli spectral inpaint take.wav --from 3.20 --to 3.45 --out filled.wav
weavecraft-cli spectral align guide.wav dub.wav --out aligned.wav --tightness 0.7
weavecraft-cli spectral double vocal.wav --out double.wav --amount 1
weavecraft-cli spectral eq-match reference.wav take.wav --out matched.wav --amount 0.8
weavecraft-cli spectral loudness mix.wav --target -14 --ceiling -1 --out mastered.wav
```

`separate` presets are `song`, `drums`, `dialogue` and `harmonic_percussive`; the stems sum back to
the source. `--mix` also writes their mix, leaving out the stems named in `--mute`. `module` runs
one of the Modules pane's modules (`gain`, `normalise`, `shorten`, settings by `--set key=value`)
on a time selection (the whole file by default) and writes the file with the edit applied
(`--out`), the selection's result (`--result`) and what the module removed (`--removed`). `transcript` needs a speech model, which this build does not have (see
[AI in the Spectral tools](#ai-in-the-spectral-tools)).

**Search by words** works without a speech model when the words and their times come from a file:
SubRip subtitles (`.srt`) or label lines (`start<TAB>end<TAB>text`, in seconds). A cue of several
words shares its time among them by their length.

```
weavecraft-cli spectral words interview.srt "left turn" --audio interview.wav --out cut.wav --pad 0.05
```

It prints every place the phrase is said (start, end, words) and, with `--audio` and `--out`, writes
the audio those places cover, one after another. Limits: command line only; nothing is drawn on a
timeline in the app, and word times inside a subtitle cue are estimates.

### Splats

```
weavecraft-cli splat-train photos/ --preset balanced --iterations 7000 --budget 500000 --png check.png --out scene.spz
weavecraft-cli splat-train clip-frames/ --video --background sky --exposure --vignette
weavecraft-cli splat4d info clip.4dgs
weavecraft-cli splat4d render clip.4dgs --png t2.png --time 2 --orbit 30
weavecraft-cli splat4d edit clip.4dgs --out cut.4dgs --trim 1 4 --speed 0.5
weavecraft-cli splat4d simplify clip.4dgs --out small.4dgs --ratio 0.5
weavecraft-cli splat4d mix clip.4dgs --wav clip.wav --seconds 10
```

`splat-train` prints progress as JSON lines; other options are `--strategy adaptive|relocate`,
`--background black|white|learned|sky`, `--max-side N` and `--cpu`. `--out <file>` saves the
trained splats as `.ply`, `.compressed.ply` or `.spz` (by the file name) and prints a `saved`
line; `--png` writes a check picture (the first photo's view of the result beside the photo).

The agent tool `splat_render` (also `POST /tool/splat_render` through `serve`) renders more than the
viewer's picture: `"projection": "equirect"` gives a 360° picture from the view's target, twice as
wide as high (y up); `aperture` (lens radius in scene units), `focus` (sharp distance) and
`shutter_deg` (degrees the orbit turns while the shutter is open) give depth of field and motion
blur, averaged over `samples` (default 32); `frames` with `turn_deg` writes a numbered image
sequence (`name_0001.png`, …) turning the orbit over the range. Limits: on the processor only, so
it is slow; no video file is written (there is no video encoder), and nothing in the Splat View
offers it yet. There are no meshes, lights or shadow catchers in a splat scene.

## The MCP server

`weavecraft-cli mcp` is a Model Context Protocol server on standard input and output, for agent
clients. Its tools drive the same document and commands as the app, so an agent's edits land in
the same undo history.

```
weavecraft-cli mcp --automation-read-root ~/weave/in --automation-write-root ~/weave/out ~/weave/in/set.weave
```

- **It refuses to start without both roots**, and both must be existing folders.
- **Every tool that reads or writes a file refuses paths outside them.** Paths are resolved first
  (relative paths, `..` and symbolic links), so they cannot leave a root. Files are read from the
  read root or the write root and written only to the write root. This covers opening, saving,
  rendering, variations, packaging (and every media file a package would copy) and the splat
  tools' files. The document named on the command line must be inside a root too.
- Without a document it starts on an empty, untitled one.

| Tool | Does |
|---|---|
| `document` | The open document as JSON |
| `describe` | The graph at a glance: nodes, parameters, where each input comes from, macros, snapshots and bookmarks |
| `node_types` | The node types with ports and parameter ranges |
| `templates`, `new_from_template` | The templates; replace the document with one (unsaved) |
| `add_node` | Add a node of a registered type; returns its id |
| `set_param`, `connect`, `disconnect`, `remove_node`, `move_node` | Edit the graph (one undo step each) |
| `apply` | Apply any engine command |
| `commands` | Every engine command with an example |
| `undo`, `redo`, `history` | The undo history |
| `render` | Run the graph offline (up to 60 s) and report peak, RMS, frames and warnings; optionally write WAV and PNG |
| `probe` | Run a few seconds and read every node output (value, lowest, highest), with the nodes in trouble |
| `profile` | Run a few seconds and report each node's cost per tick and the engine's budget used |
| `variations` | Render named, tagged variations into a folder |
| `package` | Write the document, its media and a manifest to a zip |
| `check_models` | Which models the document needs and lacks; never downloads |
| `open_file` | Replace the document with a `.weave` file or the graph a render carries |
| `save` | Save the document, to a path or its own file |
| `splat_open` | Open a PLY, compressed PLY or SPZ file as the working splat scene |
| `splat_info` | The scene's objects, bounds, cameras and edit history |
| `splat_select` | Select splats of one object by shape (replace, add or remove) |
| `splat_transform` | Rotate, scale and move the selected splats about their centre |
| `splat_apply` | Any splat command: select, transform, delete, hide, lock, split, duplicate, remove_object, set_visible, rename, set_opacity, add_camera, remove_camera |
| `splat_undo`, `splat_redo` | The splat edit history |
| `splat_export` | Write the drawn splats, or the selection, to .ply, .compressed.ply or .spz |
| `splat_measure` | Distance, path length and angle for given points |
| `splat_collision` | Write collision voxels (.wcvx) |
| `splat_web` | Write a standalone web viewer page |
| `splat_render` | Render the scene to a PNG from an orbit camera |
| `splat_cameras_import` | Add the camera poses of a COLMAP text model (a folder with cameras.txt and images.txt, as photogrammetry tools and `weavecraft-cli track` write) to the scene, one camera per image |

The server also answers `splat_sample` (load the sample scene), though it is not in its tool
list.

Limits: `weavecraft-cli mcp` on its own works on its own copy of a document; to edit the graph
open in a window, turn on Agent tools in the Remote panel and connect with `weavecraft-cli mcp
--connect` (see [Agent tools and WebSocket](#agent-tools-and-websocket)). It has no tools for the Spectral
clip tools, tracking, devices or downloading models, and it never accepts a model licence.

## Known limits

What 0.3.0 does not do yet, or does only in part. Each is also stated where it applies.

**Files and the window**

- The interface is in English only; translations come with the suite's language packs.
- There is no timeline of clips or of parameter lanes. Seeking reruns the graph up to the time
  asked (at most three seconds of work per seek); sound already playing on a device keeps its
  own clock. The Perform panel lays its controls out in a grid, with no custom layouts.
- The edit histories (the document's, the Splat workspace's, the note edits') are not saved.

**Engine and nodes**

- Texture and geometry nodes run on the processor; only the Shader node and the Splat View (with
  a graphics card) use the graphics card.
- The Movie File node reads ProRes and Motion JPEG in QuickTime and MP4 files; H.264, HEVC and
  other codecs are not read. Movie pictures are taken as video-range BT.709 (or the matrix the
  frame names) with the sRGB curve, not colour-managed.
- Camera raw frames are developed plainly: demosaiced, balanced to the camera's recorded white
  and put through its colour matrix, with no tone curve, lens correction or noise reduction, and
  slowly (a frame is developed when the playhead reaches it). A picture larger than a texture
  (4096 a side) is reduced.

**Live input**

- MIDI devices work through MIDI In and MIDI Out, tested with synthetic messages and a loopback
  port only, never with a real instrument. There is no system exclusive out.
  The FreeBSD build has no MIDI ports (the Devices pane says so); MIDI inside the graph works there.
  Capture cards work when they present as cameras; network video comes in as Motion JPEG over
  HTTP (Video Stream In). Other stream protocols, screen capture and files as live sources are
  not built.
- `weavecraft-cli live` plays audio only, uses the devices given on its command line rather than
  the document's, and does not feed cameras. `headless` writes sound to files, not to a device.
- The 30-minute no-dropout run on a device has not been recorded yet
  ([performance.md](performance.md)).

**Spectral**

- Spectral playback was verified by tests of the feeding logic and device opening, not by ear.
- The recording stops at two minutes. Stems and rendered clip edits are not saved with the
  document; run Separate or Render again.
- The transcript always fails for want of a speech model.

**Track**

- Footage files are picture sequences (camera raw included) and ProRes or Motion JPEG movies;
  other movie codecs are not opened. Export Shot writes a COLMAP text model, a Blender script,
  FBX and Alembic cameras and points, a Maya ASCII camera and an After Effects script.

**Foley**

- The material and object editors are not built.

**Splat**

- Saved trained splats carry one colour per splat; the trainer does not learn view-dependent
  colour.
- The open 4D clip is not saved with the document; save it as a `.4dgs` file.

**AI**

- Downloadable models: depth, two segmentation models, one unconditional 256 × 256 image model
  (cats, no text prompt), hand tracking, face tracking, optical flow (AI Motion) and AI Stem
  Separation. Text-prompted pictures come from AI Image Server (an image server you run) or the
  cloud nodes.
- Dialogue isolation and drum and dialogue separation have no model in the catalogue and use
  signal processing; gaps are rebuilt by Learned Rebuild, which learns from the clip itself. The
  transcript has no speech model, so it fails.

**Agents**

- Agents reach an open window only through Agent tools in the Remote panel; there are no tools
  for the Spectral, Track or device features.
