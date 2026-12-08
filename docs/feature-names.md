# Feature names

User-visible feature names are our own (AGENTS.md §3, craft-contrib `standards/naming.md`). This
list holds the names [user-guide.md](user-guide.md) uses, spelt as the app's `tl!` strings spell
them. AI features are labelled "AI …", never by vendor or model name.

**Check record.** On 2026-12-05 each name below was reviewed against the naming standard: it is a
plain description in common English or a common technical term, it is not a company's product or
feature name that we know of, and AI features carry the "AI …" label. "Generic" in the Check
column means a common term with no single owner. This is a wording review, not a trademark
register search; a formal search (including the app name, see AGENTS.md §3) is due before any
release. A name that fails a check is renamed, not kept.

Node and effect names are listed by family in the guide. The node names come from
`weavecraft-nodes`; the shared audio effects keep the names craft-audio-dsp gives them across the
suite and are checked there.

## Workspaces and panes

| Feature name | What it is | Check |
|---|---|---|
| Live | The workspace for patching and performing | Generic |
| Spectral | The workspace for spectrograms, notes, stems and loudness | Generic |
| Track | The workspace for tracking and camera solving | Generic |
| Foley | The workspace for procedural and modelled sound | Generic film-sound term |
| Splat | The workspace for Gaussian splat scenes | Generic technical term |
| Graph | The node editor | Generic |
| Browser | The node library | Generic |
| Inspector | The selected node's parameters | Generic |
| History | The undo history pane | Generic |
| Timeline | The transport and the run drawn against time | Generic |
| Output | The live picture and scope | Generic |
| Perform | Large controls over the running graph, saved with the document | Generic |
| Learn | Tips, example documents and node help | Generic |
| Stop at (watchpoint) | Stops the engine when an output reaches a limit | Generic words |
| Step One Block | Runs the stopped engine for one audio block | Generic words |
| Show Flow | Animates values and events moving along the wires | Generic words |
| Module, Module panel, Expose | A subgraph played from its own panel of inner parameters | Generic words |
| Components (panel), component, package, Save as Component, Install Package | The library of saved modules and installed packages | Generic words |
| Compute only what is seen | Lazy evaluation: idle unseen nodes, reuse steady results | Generic words |
| Curve Editor | Draws and edits a Curve node's keys | Generic |
| Output Window | The output picture in its own window, full screen on a chosen display | Generic |
| Outputs and Mapping | Several output windows, each with a warp, slice, soft edges and masks | Generic words; "mapping" is the field's common term (checked 2026-12-07) |
| Edit Mapping, Soft edges, Warp, Mask | The output mapping's controls | Generic technical words (checked 2026-12-07) |
| Control App View | A document shown as a small control app: its Perform controls and output | Generic words |
| In app, Export Launcher | Outputs shown in the control app, and a launcher that opens a document as one | Generic words |
| Tutorials (Start Tutorial, Stop Tutorial), User guide | Step-by-step tutorials checked in the app, and the guide in the Learn panel | Generic words |
| Dashboard | Macro controls | Generic |
| Morph Pad | Blends four parameter snapshots on a square | Generic words |
| Console | Every output's live value | Generic |
| Monitor | What the engine and each node cost | Generic |
| Devices | Audio devices and cameras | Generic |
| Spectrogram | The Spectral main view | Generic technical term |
| Notes | Note objects of a clip | Generic |
| Layers | Separated stems of a clip | Generic |
| Modules | Edit modules for a selection | Generic |
| Loudness | Loudness readings to delivery standards | Generic |
| Footage | The Track main view | Generic |
| Tracks | The track error list | Generic |
| Sound Models | The Foley main view | Generic words |
| Variations | Batch variations of a patch | Generic |
| Picture | A numbered picture sequence played with the transport | Generic |
| Splat View | The splat scene viewer | Generic words |
| Selection | Splat selection and edits | Generic |
| Capture | Photos or video frames to trained splats | Generic |
| Models Needed | The window that lists and downloads missing models | Generic words |
| Channels | Named values the document shares, with presets and glides; a panel of its own | Generic |
| Parameter modes (Constant, Expression, Follow, Export from, Bind to) | How a parameter's value is made, from its mode button in the Inspector | Generic words |
| Audio band (link source) | An octave band of the document's sound that a parameter follows | Generic technical term |
| Learn MIDI | Binds a channel to the next MIDI controller moved | Generic words |
| Cue List (Go, Back, Follow, Save State as Cue) | Numbered cues that recall snapshots and channel presets over fades | Generic show-control terms |
| Fade (snapshot recall) | A recall that glides each parameter to its new value | Generic |
| Remote (panel), web remote, Serve remote control, Announce | The document served for remote control from the app, a browser page that plays it, and its network announcement | Generic words |
| Clip Grid (panel), layer, Add layer | Every Clip Deck as a row of clips to launch on the beat, with its blend mode | Generic words |
| Tempo, Follow MIDI clock, Send MIDI clock, Share with peers, Keep | The running tempo and where it comes from | Generic words; MIDI clock is the MIDI standard's term |
| Run Queue (panel), Re-run on save, Free model memory | Offline renders run one after another in the background | Generic words |
| Sync (panel), Lead, Follow | One graph across several machines | Generic words |
| Merge (panel), Set up git | A three-way merge of documents for version control | Generic words; git is the tool's own name |
| Export (panel), Embed Kit, Device Bundle, Web Page | The document taken to other hosts | Generic words |
| Agent tools | MCP tool calls answered on the open window's session | Generic words |
| Path editor | Draws the path of a Path Curve node in the Inspector | Generic words |
| Run queue | Offline renders one after another, with cancel and re-run on save | Generic words |
| Panorama View | A flat view looked out of a 360° picture (node) | Generic words |
| Stereo Split, Stereo Join | Stereo frames split into eyes and joined (nodes) | Generic words |
| Image Sequence | Numbered picture files played as a texture (node) | Generic technical term |
| Clip Deck | Four clips launched on the beat (node) | Generic words |
| Follow action (Then, After) | A clip deck launching its next clip by itself after some bars | Generic words |
| Cue point (Play from) | A Movie File jumping to a set time and playing on | Generic film term |
| WebSocket | A WebSocket client (node); the protocol's own name | Generic technical term (open standard) |
| Key-Value Store | A node that talks to a key-value server over RESP | Generic words (checked 2026-12-08) |
| Serial Port | A node that reads and writes a serial device | Generic technical words (checked 2026-12-08) |
| Microcontroller Board | A node that talks to a board running Firmata | Generic words; Firmata is an open protocol's name (checked 2026-12-08) |
| Function, Clamp, Quantise, Compare, Logic, Select, Slew, Lag, Sample and Hold, Trigger, Change, Toggle | Operators on control values and events (nodes) | Generic maths and electronics terms |
| Curves, Blur, Crop, Tile, Mirror, Key, Threshold, Displace, Composite | Texture operators (nodes); blend mode names (overlay, soft light, colour dodge, …) | Generic image-editing terms |
| Pan, Audio Math, Crossfade, Sidechain Compressor, Meter, DC Block, Saturate, Control to Audio | Audio operators (nodes) | Generic audio-engineering terms |
| Attribute Create, Attribute Math, Move by Attribute, Delete by Attribute, Merge, Colour by Attribute | Point operators on named per-point attributes (nodes) | Generic 3D terms |
| Node Viewers | A live viewer under every node in the editor | Generic words |
| Shader | A node that runs a typed WGSL shader per pixel | Generic technical term |

## Commands and tools

| Feature name | What it is | Check |
|---|---|---|
| New from Template | Start from a ready-made document | Generic |
| Render to Files | Offline render to WAV and PNG | Generic words |
| Record Live Picture, PNG sequence, OpenEXR sequence (HDR), ProRes movie | Live recording and the render's picture formats | Generic words; ProRes and OpenEXR are format names, kept as compatibility names (standards/naming.md rule 3), checked 2026-12-07 |
| Package Project | The document and its media in one zip | Generic words |
| Check Models | Open Models Needed | Generic words |
| Send Back to Host | Return an edited file to the program that opened it | Generic words |
| Reset Panels | Restore a workspace's arrangement | Generic |
| Fit View, Minimap, Bookmarks | Graph navigation | Generic |
| Macro | One control that moves many parameters | Generic |
| Snapshot | A saved copy of every parameter | Generic |
| Watch (an output) | Show an output's value as it runs | Generic |
| Subgraph | A node that holds a graph of its own | Generic technical term |
| Collapse to Subgraph, Expand Subgraph | Move selected nodes into a subgraph, and back out | Generic words |
| Inputs, Outputs (subgraph ports) | The nodes inside a subgraph that stand for its exposed ports | Generic |
| Open Subgraph, Leave Subgraph | Show a subgraph's inside in the node editor, and go back out | Generic words |
| Favourites | Starred node types | Generic |
| Hands | The mode that reads hand gestures from a camera | Generic word |
| Show Lock, Lock | Hands mode's performance lock: edits need the clutch | Generic words |
| Clutch | What is held to allow an edit in Show lock (a palm, Space, a pedal) | Generic (mechanical term) |
| Work box | The part of the camera picture where hands count | Generic words |
| Hand Zone | A region or string in the camera picture that fires when a hand enters or crosses it (node) | Generic words |
| AI Hands | The tracked hands as a signal (node) | "AI …" label; generic word |
| AI Hand Tracking | The local model that finds hands and their 21 points in the camera picture | "AI …" label; generic words |
| AI Faces | The faces found in a picture as tracked layers, head landmarks and surface points (node) | "AI …" label; generic word |
| AI Face Tracking | The local model that finds faces and their 478 points in a picture | "AI …" label; generic words |
| Find faces (AI) | The Face Tracker's switch that boxes the face with AI Face Tracking | Generic words; "AI" marked |
| Wake, Sleep, Aim, Pinch tap, Grab and move, Wire, Snip, Pull apart, Push together, Copy off, Throw away, Grab and turn, Fader, Steer the pad, Pen, Stretch a string, Grip the world, Part the curtain, Swipe, Wipe, Push and pull, Rewind circle | Hand gesture names | Plain descriptions of the motion; reviewed 2026-12-07 |
| Save Selection, Select Similar | Spectrogram selection tools | Generic words |
| Gain | Module: turn a selection up or down | Generic |
| Loudness Normalise | Module: set a selection's integrated loudness | Generic technical words |
| Shorten Silence and Breaths | Module: cut long silences and breaths | Generic words |
| Loudness Optimise | Module: reach a loudness target with a peak limiter | Generic technical words |
| De-clip | Module: rebuild clipped waves | Generic technical term |
| Spectral Repair | Module: fill or turn down a time and frequency box | Generic technical words |
| Dialogue Isolate | Module: keep the voice, lower the background | Generic words |
| De-click, De-hum, Denoise, Noise Suppression, De-ess, De-reverb | Modules: the shared restoration effects | Generic technical terms |
| Pitch Shift | Module: the shared pitch shifter | Generic technical term |
| EQ Match | Module: match a reference's tonal balance | Generic technical term; see the note below |
| Ambience Match | Module: match a reference's room tone | Generic words |
| Learned Rebuild, Rebuild (learned) | Module and Spectral Repair mode: rebuild a long gap with a model learned from the clip | Generic words |
| Fade In, Fade Out, Peak Normalise, Reverse, Phase Rotate, DC Offset | Modules: edits | Generic technical terms |
| De-rumble, De-wind, De-hiss, De-crackle, De-rustle, De-tone | Modules: restoration | Generic audio-editing terms |
| Room Tone Fill, Leveller | Modules: fill with room tone, ride the level | Generic words |
| Three-band EQ, Graphic EQ, Spectral Filter, Maximiser, Polarity Invert | Module names for shared effects | Generic technical terms |
| Only the selected frequencies | Switch: limit a module to the selection's band | Generic words |
| Batch | Run a repair over many files | Generic word |
| Open File, Channel, Add Marker, Write File | Wide files in the Spectrogram | Generic words |
| Box, Lasso, Brush, Harmonics, Transients | Spectrogram selection tools | Generic words |
| Correct Pitch to Scale, Level Notes, Quantise to Beats | Note macros | Generic words |
| Tracks and guide, Match Pitch to Guide, Quantise to Guide, Align to Guide, Make Double | Several takes against a guide | Generic words |
| One voice, Chords | The Notes pane's two editors | Generic words |
| Assign as Overtone, Free Overtone, Overtone levels | Chord note corrections and timbre | Generic words |
| Detect Tempo, Tempo lane | The recording's beats, edited | Generic words |
| Import Transcript, Find words, Export Subtitles | Words on the Spectrogram's timeline | Generic words |
| AI Transcribe | Speech to words with times by an installed model | Generic word with the AI label |
| Cut to Layer, Copy to Layer, Merge Back | Lift a selection into a layer and put it back | Generic words |
| Repair Assistant | Finds problems and proposes a chain of fixes | Generic words; see the note below |
| Bypass, Listen to removed, Loop | Module preview choices | Generic words |
| Detect notes, Render edits, Export MIDI | Note tools | Generic words |
| Correct pitch to key, Correct pitch to semitones | Pitch correction of every note | Generic words |
| Separate | Split a clip into stems | Generic |
| Isolate dialogue | Split a clip into dialogue and background | Generic words; see note below |
| Export cameras | Write the solve as a COLMAP text model | Generic words; COLMAP named as a file format only |
| Add Track Error Browser | Add the error-ranking node | Generic words |
| Refine Solve | Refine the kept camera solve | Generic words |
| Survey, Survey Track, Add Distance | Known track positions and measured distances for the solve | Generic words |
| Tracker jumps, Solve error | The error list's two sources | Generic words |
| Track Curves, Add Track Corrections, Track Corrections | Hand corrections of tracks keyed over frames | Generic words |
| Point edits, Keep traced shapes | Moved roto shape points | Generic words |
| FBX camera and points, Alembic camera and points, Maya camera (.ma), After Effects camera (script) | Export Shot presets | Generic words; FBX, Alembic, Maya and After Effects named as file formats and target apps only |
| Export Shot, Sensor width (mm) | The Track page's export presets | Generic words; Blender, USD, Nuke, COLMAP, PLY and EXR named as target apps and file formats only |
| Choose lens model, Zooming lens | Camera Solve lens options | Generic words |
| Footage: 360° (equirectangular) | Camera Solve on 360° footage | Generic words; equirectangular is the projection's name |
| Second camera: Witness camera, Fixed to the main camera, Stereo pair (measured baseline) | A second camera solved with the main one | Generic words |
| Articulated Solve, Articulated Chain, Add Joint, Tie Track | Jointed objects fitted to tracks, and their chain editor | Generic words |
| Render Variations | Render the variations batch | Generic words |
| Foley match, Foley fit | Rank and fit Foley models to a recording (CLI) | Generic words |
| Whoosh, Engine, Debris, Fire, Water | Foley models | Generic words |
| Orbit Tool, Select Tool, Measure Tool, Note Tool | Splat View tools | Generic |
| Place in the World | Scale, level, origin and location of a splat scene | Generic words |
| Export Scene, Export Collision Voxels, Export Web Viewer | Splat exports | Generic words |
| Pose and train | Structure from motion then splat training | Generic words |
| Rename Object, Merge Objects, Remove Object, Add as Object | Splat scene objects | Generic words |
| Adjust Colour, Apply Colour | Splat colour adjustment | Generic words |
| Import Cameras | Camera poses from a COLMAP text model | Generic words |
| 4D Clip, Open 4D Clip, Build from Frame Folder, Play Clip, Delete in Range, Hide in Range, Move in Range, Set In Here, Set Out Here, Set Speed, Simplify, Compare Over Time, Save 4D Clip, Save and Add to Graph | 4D splat clip editing | Generic words |
| 4D Splat Clip, 4D Clip Audio | 4D clip playback nodes | Generic words |
| Splat File | Node that reads a splat file into the graph | Generic words |
| Web form: One HTML file, Page and level files, Zip of page and level files | Web viewer export forms | Generic words |
| Draw on the graphics card, Transparency (Sorted, Stochastic, Automatic), Anti-aliased splats, Graphics card budget | Splat View graphics-card drawing | Generic words |
| Box Select, Lasso Select, Polygon Select, Brush Select, Sphere Select, Colour Select, Close Polygon | Splat selection kinds | Generic words |
| Move Handles, Turn Handles, Scale Handles | Splat transform handles | Generic words |
| Crop to Selection, Remove Floaters | Splat clean-up edits | Generic words |
| Start Render, Stop Render, Fly through the cameras, Play Camera Path, Focus on Last Point | Splat View renders and camera paths | Generic words |
| Splat Data, Select Range | Splat property histogram and range selection | Generic words |
| Draw splats as: Splats, Centres, Rings | Splat View draw styles | Generic words |
| Start audio, Start camera | Open the devices | Generic |
| Command Search | Finds and runs any command, node type, template, workspace or pane by name | Generic words |
| Add Node | The node search that drops a node at the pointer | Generic |
| Find Node at Pointer | Tab over the node editor: a search box at the pointer that places the picked node type there | Generic words |
| Add Wired Node | A node picked after letting go of a wire on empty canvas, added and wired as one undo step | Generic words |
| Drag a node type in | Dragging a node type from a list onto the node editor, with a ghost preview | Generic words |
| Node icons | The suite icon each node type wears in its header, the library and the searches | Generic |
| Keyboard Shortcuts | The shortcut overlay: the keys of the current context, grouped and searchable (F1) | Generic |
| Radial Menu | A ring of the current panel's tools around the pointer (Q, middle click) | Generic words |
| Keys to Next Panel | Moves the panel shortcuts to another panel (F6) | Generic words |
| Duplicate Node, Delete Node, Disconnect All Wires | Node editor commands on the selected node | Generic words |
| Select All Nodes, Select None, Cut Nodes, Copy Nodes, Paste Nodes | Node editor selection and clipboard commands | Generic words |
| Selection box | Dragging a rectangle on the editor's background to select nodes | Generic words |
| Make Wider, Make Narrower, Make Taller, Make Shorter, Resize Node | Sizing nodes in the editor | Generic words |
| Align Left Edges, Align Right Edges, Align Top Edges, Align Bottom Edges, Align Horizontal Centres, Align Vertical Centres | Lining the selected nodes up | Generic words |
| Distribute Horizontally, Distribute Vertically | Even gaps between the selected nodes | Generic words |
| Match Largest Width, Match Smallest Width, Match Largest Height, Match Smallest Height, Fit to Content | Sizing the selected nodes alike or to their text | Generic words |
| Arrange | The menu that holds the align and size commands | Generic |
| Group, Group Selection, Ungroup, Select Nodes in Group | Titled, coloured frames around nodes in the editor | Generic |
| Fit View, Frame Selected, Actual Size, Snap to Grid | Node editor view commands | Generic |
| Output Backdrop | The live output drawn behind the node graph | Generic words |
| Fit Picture, Fill View, Actual Pixels, Framing Guides, Picture Info, Show Scope | How the Output picture is shown | Generic words |
| Follow Playhead, Show Less Time, Show More Time | Timeline view switches | Generic words |
| Track Numbers, Track Trails, Track Layers, Fit Footage | Footage view switches | Generic words |
| Panels | The View menu's list of panes to show or close | Generic |
| Save As | Writes the document to a file you name, which becomes its file | Generic |
| Unsaved Changes (Save Changes, Discard Changes, Keep Editing) | The question asked before unsaved work would be lost | Generic words |
| Footage File, Open Footage | Brings a movie or a picture sequence into the Track workspace's graph | Generic words |
| Footage Bin, Add to Bin, Remove from Bin, Move Up, Move Down | The Track workspace's list of the shot's footage and its buttons | Generic words |
| Chain, Add to Chain, Use Chain, Copy Entry, Remove from Chain, Earlier, Later, In, Out, Continues the shot | The footage chain: clips played one after the other, and its buttons | Generic words |
| Chain strip | The bar under the footage that spans the chain | Generic words |
| Footage Chain | The node that plays the footage chain as one texture | Generic words |
| Movie File | The node that plays a QuickTime or MP4 movie as a texture | Generic words |
| Save Splats, Open in Splat View | Keep the Capture panel's trained splats as a file or as the viewer's scene | Generic words |
| Photos or movie | The Capture panel's field for a photo folder or a movie file | Generic words |
| Play Recording, Play Selection, Play Preview, Play Clip, Play Edit, Play Mix, Play (a stem) | Spectral workspace playback buttons | Generic words |
| Compare with original | Switches between a clip and its rendered edit while it plays | Generic words |
| Export Recording, Export Selection, Export Result, Export Edit, Export Mix, Export Stems (fields Export to, Result file, Edit file, Mix file, Stems folder) | Spectral workspace WAV exports | Generic words |
| Fulldome Master | Equirectangular to dome fisheye | Generic words; "fulldome" and "dome master" are the field's common terms (checked 2026-12-07) |
| Video Stream Out | Motion JPEG over HTTP from a texture | Generic words (checked 2026-12-07) |
| Video Stream In | Motion JPEG or JPEG stills over HTTP into a texture | Generic words (checked 2026-12-08) |
| Colour Space | Converts between colour spaces of an OpenColorIO config | Generic term; OpenColorIO is the open format's own name, used only to name the file format (checked 2026-12-08) |
| Pixel Map Out, Fixture patch | Pixel mapping to DMX over many universes | Generic words; "pixel mapping" is the field's common term (checked 2026-12-07) |
| MIDI In, MIDI Out | Nodes that read and send MIDI on the ports chosen in the Devices pane | Open protocol name |
| MIDI input, MIDI output, Start MIDI, Stop MIDI | The Devices pane's MIDI section | Open protocol name; generic words |
| Output channels; Channels (All, One, Pair), First channel | Output channel count and Audio Out routing | Generic words (checked 2026-12-07) |
| Link to OSC message | A parameter's menu entry that learns the next OSC address | Open protocol name; generic words (checked 2026-12-07) |
| Link to MIDI controller, Unlink | A parameter's menu entries that learn a hardware knob or fader, or remove the link | Open protocol name; generic words |
| Send time code | The MIDI Out setting that sends MIDI time code quarter frames | Generic technical words |
| OSC In, OSC Out | Nodes that receive and send OSC messages | Open protocol name |
| Touch In | A node that reads a TUIO touch surface | Generic words |
| DMX Out | A node that sends DMX levels over Art-Net or E1.31 | Open protocol names |
| RDM Discover, USB DMX widget | A node that lists RDM devices through Art-Net; DMX Out's USB protocol choice | Open protocol names; generic words (checked 2026-12-08) |
| Stage Tracking Out, Stage Tracking In | Nodes that send and receive PosiStageNet positions | Generic words (checked 2026-12-08) |
| Laser Out | A node that draws points on a network laser projector (ILDA Digital Network) | Generic words; open protocol name (checked 2026-12-08) |
| Timecode Signal, Timecode Reader | Nodes that write and read linear time code as audio | Generic technical words |
| De-plosive, Mouth De-click, Breath Control | Voice repair nodes | Generic audio-editing terms |
| Creature Voice | A voice effect rack node | Generic words |
| Play Next Take, Game manifest | Audition a batch as a random container; write the manifest from the app | Generic words |
| Value range | The Curve Editor's drawing range | Generic words |
| Machine Voice | A robot/radio voice effect rack node | Generic words |
| Sound Library, Similarity map | The Foley patch library panel and its map of similar sounds | Generic words |
| Find by Recording, Fit to Recording | Rank the library by an example recording; fit a model to it | Generic words |
| Save Selected Node, Reload Library | Save a node as a library patch; read the library folder again | Generic words |
| Shape Path, Path Resample, Draw Path | 2D path nodes | Generic words |
| Make Record, Read Field | Record nodes on Data wires | Generic words |
| Splat Dissolve, Splat Cross-dissolve | Splat effect nodes | Generic words |
| Lens by Zoom and Focus | A node giving lens coefficients for the current zoom and focus | Generic words |
| Import cameras (`splat_cameras_import`) | Camera poses from a photogrammetry model | Generic words |
| Remote control (`serve`) | The HTTP and OSC server over a session | Generic words |
| Noise Channel, Noise Field | Noise as a wandering control value and as a 3D field of points (nodes) | Generic words |
| Smooth random, Sample and hold, Pulse width, Length (note lengths, dotted, triplet) | LFO waves and settings | Generic synthesis and music terms |
| Shape (was Circle), Pattern | Texture generator nodes | Generic words |
| Test Card, Test Signal | Test picture and test sound nodes | Generic broadcast and audio terms |
| Synth Voice, Drum Hit, Granular | Audio generator nodes | Generic synthesis terms |
| Emitter, Burst count, Turbulence, Attractor pull | Particle settings | Generic simulation terms |
| Text, Font family, Font file, Letter spacing, Line spacing | The text generator node and its settings | Generic typography terms |
| Colour bars, Grey ramp, Grey steps, Grid chart, Colour ramps; Sweep, Impulses | Test card and test signal kinds | Generic technical terms |
| Rounded rectangle, Ring, Polygon, Star; Grid, Checker, Stripes, Rings, Dots; Angular, Diamond | Shape, pattern and gradient kinds | Generic geometry words |
| Value, Gradient, Simplex, Cellular, Cell edges; Smooth (fBm), Ridged, Turbulence | The noise kinds and layerings | Generic technical terms (published noise algorithms) |

## AI features

| Feature name | What it is | Check |
|---|---|---|
| AI Depth | Depth from a picture with a local model | "AI …" label; generic word |
| AI Select | The object under a click, with a local model | "AI …" label; generic word |
| AI Select (fast) | The smaller segmentation model | "AI …" label; generic words |
| AI Image | A picture from a local diffusion model | "AI …" label; generic word |
| AI Image (cats) | The one image model in the catalogue | "AI …" label; generic words |
| AI Image Server | A node that asks a local image server for a picture from a text prompt | "AI …" label; generic words (checked 2026-12-08) |
| AI Cloud Image, AI Cloud Text | Nodes that use a hosted model service with the one cloud key | "AI …" label; generic words (checked 2026-12-08) |
| Network access, Cloud models, Use cloud key, Forget cloud key | The network switch and the cloud key in the Devices pane | Generic words (checked 2026-12-08) |
| AI Stem Separation | Song separation into four stems (research use only) | "AI …" label; generic technical words |
| AI Motion, AI motion (Auto Track switch) | Optical flow between frames with a local model, seeding the feature tracker | "AI …" label; generic word |

## Notes

- "Isolate dialogue" (the button) and the command-line `spectral diagnose`, `spectral eq-match`
  are close to module names some audio products use. The guide uses the button's own words and
  the command names, and calls the diagnose output "problems and a proposed chain of fixes"
  rather than coining a name. Recheck these before release.
- "EQ Match", "Ambience Match" and "Repair Assistant" (2026-12-07) are plain descriptions, but
  close to module names some restoration products use; recheck them with the others before release.
- The shared effect name "GuitarSuite" comes from craft-audio-dsp; its check belongs there.
