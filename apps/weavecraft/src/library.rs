//! The component library and the Components panel (the package palette).
//!
//! The library is a folder of this user's: `components/` holds the modules saved from documents
//! (`.weavecomp` files), and `packages/<name>/` holds installed packages, each a folder with a
//! `package.json` (`{"name", "version", "about"}`) and its component files. The panel lists them
//! all, searchable, grouped by package; **Insert** puts one into the document (an engine command,
//! one undo step, every node inside it with a fresh id). **Install Package** copies a package
//! folder into the library; **Remove** takes an installed package out after asking.
//!
//! A selected module (subgraph node) shows its panel in the Inspector, and **Save as Component**
//! there writes it to the library.

use std::path::{Path, PathBuf};

use egui::Ui;
use serde::{Deserialize, Serialize};
use weavecraft_engine::Command;
use weavecraft_graph::component::{EXTENSION, MAX_COMPONENT_BYTES};
use weavecraft_graph::{Component, NodeId, PanelParam};

use crate::app::WeaveApp;

/// Component files one package or the own folder may hold, at most.
pub const MAX_FILES: usize = 256;
/// Packages listed, at most.
pub const MAX_PACKAGES: usize = 128;

/// A package's manifest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub about: String,
    /// What its components may reach beyond the graph ([`Permission`] names): declared by the
    /// package, checked against its nodes when it is installed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// Other packages it needs, each at one exact version (`"name": "=1.2.0"`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub dependencies: std::collections::BTreeMap<String, String>,
    /// The permissions this user granted (written at install, changed in the panel).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub granted: Vec<String>,
}

/// What a package's nodes may reach beyond the graph. Packages hold graphs only (no code), so a
/// package can do exactly what its node types do: these permissions are checked against every
/// node inside its components when it is installed and when one is inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    /// Sockets: OSC, DMX, WebSocket, streams, anything with a host, port or address to reach.
    Network,
    /// Files on this machine: movies, sequences, LUTs, fonts, models.
    Files,
    /// Devices: MIDI ports, live audio and camera input, tracked hands.
    Devices,
}

impl Permission {
    pub const ALL: [Permission; 3] = [Permission::Network, Permission::Files, Permission::Devices];

    pub fn key(self) -> &'static str {
        match self {
            Permission::Network => "network",
            Permission::Files => "files",
            Permission::Devices => "devices",
        }
    }

    pub fn from_key(k: &str) -> Option<Permission> {
        Permission::ALL.into_iter().find(|p| p.key() == k.trim().to_ascii_lowercase())
    }

    pub fn label(self) -> String {
        match self {
            Permission::Network => tl!("the network").to_string(),
            Permission::Files => tl!("files on this machine").to_string(),
            Permission::Devices => tl!("devices (MIDI, audio and camera input)").to_string(),
        }
    }
}

/// The permission a node type needs, if any: from what it is (live inputs, MIDI ports, AI
/// models) and from its text settings (an address to send to or listen on, a file or folder).
pub fn needs(kind: &str) -> Result<Vec<Permission>, String> {
    let Some(def) = weavecraft_nodes::def(kind) else {
        // a subgraph node is a container: its inside is checked node by node
        if kind == weavecraft_graph::subgraph::SUBGRAPH || kind.starts_with("graph.") {
            return Ok(Vec::new());
        }
        return Err(format!("unknown node type `{kind}`"));
    };
    let mut out = Vec::new();
    let devices = [
        weavecraft_nodes::live::AUDIO_INPUT,
        weavecraft_nodes::live::CAMERA_INPUT,
        weavecraft_nodes::hands::HANDS_INPUT,
        weavecraft_nodes::hands::HAND_ZONE,
        weavecraft_nodes::midi_io::MIDI_INPUT,
        weavecraft_nodes::midi_io::MIDI_OUTPUT,
    ];
    if devices.contains(&kind) {
        out.push(Permission::Devices);
    }
    let keys: Vec<&str> = def.texts.iter().map(|t| t.key.as_str()).collect();
    if keys.iter().any(|k| ["listen", "target", "server", "url", "host"].contains(k))
        || ["data.dmx_out", "texture.stream_out", "data.websocket"].contains(&kind)
    {
        out.push(Permission::Network);
    }
    if keys.iter().any(|k| ["file", "font_file", "frames", "folder"].contains(k)) || def.family == weavecraft_nodes::Family::Ai {
        out.push(Permission::Files);
    }
    Ok(out)
}

/// What a set of components needs: every permission, and the node that needs each first.
pub fn audit(components: &[Component]) -> Result<Vec<(Permission, String)>, String> {
    let mut out: Vec<(Permission, String)> = Vec::new();
    for c in components {
        let mut nodes = vec![&c.node];
        if let Some(sub) = &c.node.subgraph {
            nodes.extend(sub.graph.all_nodes());
        }
        for n in nodes {
            for p in needs(&n.kind).map_err(|e| format!("{}: {e}", c.name))? {
                if !out.iter().any(|(q, _)| *q == p) {
                    out.push((p, format!("{} ({})", n.name, n.kind)));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Checks a package before it is installed: its nodes need nothing it does not declare, and every
/// dependency is installed at the exact version it names. Returns what it needs.
pub fn check_package(root: &Path, m: &Manifest, components: &[Component]) -> Result<Vec<(Permission, String)>, String> {
    let declared: Vec<Permission> = m
        .permissions
        .iter()
        .map(|k| Permission::from_key(k).ok_or_else(|| format!("`{k}` is not a permission (network, files, devices)")))
        .collect::<Result<_, _>>()?;
    let needed = audit(components)?;
    for (p, by) in &needed {
        if !declared.contains(p) {
            return Err(format!("{by} reaches {}, which the package does not declare (add \"{}\" to its permissions)", p.label(), p.key()));
        }
    }
    let (_, installed) = list(root);
    for (name, want) in &m.dependencies {
        let want = want.trim().trim_start_matches('=').trim();
        if want.is_empty() || want.contains(['*', '^', '~', '>', '<']) {
            return Err(format!("the dependency {name} needs one exact version (for example \"=1.0.0\")"));
        }
        match installed.iter().find(|i| &i.name == name) {
            Some(i) if i.version == want => {}
            Some(i) => return Err(format!("needs {name} {want}, but {name} {} is installed", i.version)),
            None => return Err(format!("needs the package {name} {want}; install it first")),
        }
    }
    Ok(needed)
}

/// One component the library holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub about: String,
    pub path: PathBuf,
    /// The package it came in, or `None` for the user's own.
    pub package: Option<String>,
}

/// What the Components panel keeps.
#[derive(Default)]
pub struct LibraryUi {
    /// The library folder; `None` when there is nowhere to keep one (tests set their own).
    pub root: Option<PathBuf>,
    pub search: String,
    /// The folder typed for Install Package.
    pub install_from: String,
    /// The package whose removal waits for Yes.
    pub confirm_remove: Option<String>,
    /// The library as last read, and whether it must be read again.
    pub entries: Vec<Entry>,
    pub packages: Vec<Manifest>,
    /// The package last checked for installing: what it needs, or why it cannot go in.
    pub checked: Option<Result<Vec<(Permission, String)>, String>>,
    /// The user allowed what the checked package reaches.
    pub allow: bool,
    pub stale: bool,
    read: bool,
}

/// A name safe as one file or folder name.
fn file_name(name: &str) -> String {
    let s: String = weavecraft_core::clean_name(name).chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
    let s = s.trim().chars().take(64).collect::<String>();
    if s.is_empty() || s.starts_with('.') { "component".into() } else { s }
}

/// Reads and checks one component file.
pub fn read_component(path: &Path) -> Result<Component, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_COMPONENT_BYTES {
        return Err(format!("{}: not a component file this version reads", path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let c: Component = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    c.checked().map_err(|e| format!("{}: {e}", path.display()))
}

fn components_in(dir: &Path, package: Option<&str>, out: &mut Vec<Entry>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> =
        rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == EXTENSION)).take(MAX_FILES).collect();
    files.sort();
    for path in files {
        if let Ok(c) = read_component(&path) {
            out.push(Entry { name: c.name, about: c.about, path, package: package.map(str::to_string) });
        }
    }
}

/// Every component in the library at `root`, the user's own first, and the installed packages.
pub fn list(root: &Path) -> (Vec<Entry>, Vec<Manifest>) {
    let mut entries = Vec::new();
    components_in(&root.join("components"), None, &mut entries);
    let mut packages = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root.join("packages")) {
        let mut dirs: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).take(MAX_PACKAGES).collect();
        dirs.sort();
        for dir in dirs {
            let Ok(m) = manifest(&dir) else { continue };
            components_in(&dir, Some(&m.name), &mut entries);
            packages.push(m);
        }
    }
    (entries, packages)
}

fn manifest(dir: &Path) -> Result<Manifest, String> {
    let path = dir.join("package.json");
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > 64 << 10 {
        return Err(format!("{}: too long", path.display()));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut m: Manifest = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    m.name = weavecraft_core::clean_name(&m.name);
    m.version = weavecraft_core::clean_name(&m.version);
    m.about = m.about.chars().filter(|c| !c.is_control()).take(1024).collect();
    if m.name.is_empty() {
        return Err(format!("{}: the package has no name", path.display()));
    }
    Ok(m)
}

/// Saves `c` among the user's own components; returns where.
pub fn save_component(root: &Path, c: &Component) -> Result<PathBuf, String> {
    let dir = root.join("components");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.{EXTENSION}", file_name(&c.name)));
    let bytes = serde_json::to_vec_pretty(c).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Reads a package folder for installing: its manifest, components and what it needs.
pub fn inspect(root: &Path, from: &Path) -> Result<(Manifest, Vec<(Permission, String)>), String> {
    let m = manifest(from)?;
    let mut found = Vec::new();
    components_in(from, Some(&m.name), &mut found);
    if found.is_empty() {
        return Err(format!("{}: the package holds no component this version reads", from.display()));
    }
    let comps: Vec<Component> = found.iter().filter_map(|e| read_component(&e.path).ok()).collect();
    let needed = check_package(root, &m, &comps)?;
    Ok((m, needed))
}

/// Copies the package folder `from` (its `package.json` and component files, each checked) into
/// the library, with the permissions its nodes need granted (the panel asks first); returns its
/// manifest. A package whose nodes need a permission it does not declare, or whose dependencies
/// are not installed at their exact versions, is refused.
pub fn install(root: &Path, from: &Path) -> Result<Manifest, String> {
    let (mut m, needed) = inspect(root, from)?;
    m.granted = needed.iter().map(|(p, _)| p.key().to_string()).collect();
    let mut found = Vec::new();
    components_in(from, Some(&m.name), &mut found);
    let to = root.join("packages").join(file_name(&m.name));
    std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
    let json = serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(&to.join("package.json"), &json).map_err(|e| e.to_string())?;
    for e in found {
        let bytes = std::fs::read(&e.path).map_err(|x| format!("{}: {x}", e.path.display()))?;
        let name = e.path.file_name().map_or_else(|| format!("component.{EXTENSION}"), |n| n.to_string_lossy().into_owned());
        craft_atomic::atomic_write(&to.join(name), &bytes).map_err(|x| x.to_string())?;
    }
    Ok(m)
}

/// Grants or takes back one permission of an installed package.
pub fn set_granted(root: &Path, name: &str, p: Permission, on: bool) -> Result<(), String> {
    let dir = root.join("packages").join(file_name(name));
    let mut m = manifest(&dir)?;
    m.granted.retain(|k| k != p.key());
    if on {
        m.granted.push(p.key().to_string());
    }
    let json = serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(&dir.join("package.json"), &json).map_err(|e| e.to_string())
}

/// Takes an installed package out of the library.
pub fn remove(root: &Path, name: &str) -> Result<(), String> {
    let dir = root.join("packages").join(file_name(name));
    if !dir.join("package.json").is_file() {
        return Err(format!("no installed package {name}"));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The component a module (subgraph node) makes, with its panel.
pub fn component_of(app: &WeaveApp, id: NodeId) -> Option<Component> {
    let doc = app.session.document();
    let node = doc.graph.node(id).filter(|n| n.subgraph.is_some())?.clone();
    let panel: Vec<PanelParam> = doc.extras.panels.iter().find(|p| p.node == id).map(|p| p.params.clone()).unwrap_or_default();
    Some(Component { name: node.name.clone(), about: String::new(), node, panel })
}

fn refresh(app: &mut WeaveApp) {
    let lib = &mut app.ui.library;
    if let Some(root) = &lib.root {
        (lib.entries, lib.packages) = list(root);
    }
    lib.stale = false;
    lib.read = true;
}

/// Saves the selected module to the library.
pub fn save_selected(app: &mut WeaveApp, id: NodeId) {
    let (Some(root), Some(c)) = (app.ui.library.root.clone(), component_of(app, id)) else {
        app.status = tl!("No library folder to save components in").to_string();
        return;
    };
    match save_component(&root, &c) {
        Ok(p) => {
            app.status = tlf!("Saved component {name} to {file}", name = c.name, file = p.display());
            app.ui.library.stale = true;
        }
        Err(e) => app.status = tlf!("Could not save the component: {error}", error = e),
    }
}

/// Why a component from an installed package may not go in: a permission its nodes need that
/// the user has not granted. `None` when it may.
pub fn refused(app: &WeaveApp, path: &Path, c: &Component) -> Option<String> {
    let entry = app.ui.library.entries.iter().find(|e| e.path == path)?;
    let package = entry.package.as_ref()?;
    let m = app.ui.library.packages.iter().find(|m| &m.name == package)?;
    match audit(std::slice::from_ref(c)) {
        Err(e) => Some(e),
        Ok(needed) => needed
            .iter()
            .find(|(p, _)| !m.granted.iter().any(|g| g == p.key()))
            .map(|(p, by)| tlf!("{by} needs {what}, which the package {name} is not allowed", by = by, what = p.label(), name = package)),
    }
}

/// Puts a library component into the document where the editor is looking.
pub fn insert(app: &mut WeaveApp, path: &Path) {
    match read_component(path) {
        Ok(c) if refused(app, path, &c).is_some() => {
            app.status = tlf!("Not inserted: {reason}", reason = refused(app, path, &c).unwrap_or_default());
        }
        Ok(c) => {
            let pos = app.graph.next_pos(app.session.document().graph.node_count());
            if let Some(weavecraft_engine::Applied::Node(id)) = app.apply(Command::InsertComponent { component: Box::new(c), pos }) {
                app.selected = Some(id);
            }
        }
        Err(e) => app.status = tlf!("Could not read the component: {error}", error = e),
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if app.ui.library.stale || !app.ui.library.read {
        refresh(app);
    }
    let Some(root) = app.ui.library.root.clone() else {
        ui.label(egui::RichText::new(tl!("No library folder: components cannot be kept on this machine.")).color(pal.weak));
        return;
    };
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Search components")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.library.search).hint_text(tl!("Name or package")).desired_width(160.0)).labelled_by(l);
        if ui.button(tl!("Refresh")).on_hover_text(tl!("Read the library folder again")).clicked() {
            app.ui.library.stale = true;
        }
    });
    let needle = app.ui.library.search.to_lowercase();
    let entries: Vec<Entry> = app
        .ui
        .library
        .entries
        .iter()
        .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle) || e.package.as_deref().is_some_and(|p| p.to_lowercase().contains(&needle)))
        .cloned()
        .collect();
    let mut insert_path: Option<PathBuf> = None;
    egui::ScrollArea::vertical().id_salt("library-list").max_height((ui.available_height() - 110.0).max(60.0)).auto_shrink([false, true]).show(ui, |ui| {
        if entries.is_empty() {
            ui.label(
                egui::RichText::new(tl!("No components yet. Select a module (a subgraph) and Save as Component in the Inspector, or install a package."))
                    .color(pal.weak),
            );
        }
        let mut group: Option<Option<String>> = None;
        for e in &entries {
            if group.as_ref() != Some(&e.package) {
                group = Some(e.package.clone());
                let title = e.package.clone().unwrap_or_else(|| tl!("My components").to_string());
                ui.label(egui::RichText::new(title).strong().color(pal.text));
            }
            ui.horizontal(|ui| {
                if ui.small_button(tl!("Insert")).on_hover_text(tlf!("Put {name} into the document", name = e.name)).clicked() {
                    insert_path = Some(e.path.clone());
                }
                ui.label(egui::RichText::new(&e.name).color(pal.text));
                if !e.about.is_empty() {
                    ui.label(egui::RichText::new(&e.about).color(pal.weak));
                }
            });
        }
    });
    if let Some(p) = insert_path {
        insert(app, &p);
    }
    ui.separator();
    ui.label(egui::RichText::new(tl!("Packages")).strong().color(pal.text));
    let packages = app.ui.library.packages.clone();
    for m in &packages {
        // wrapped, so the question and its answers stay inside a narrow panel
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!("{} {}", m.name, m.version)).color(pal.text));
            for p in m.permissions.iter().filter_map(|k| Permission::from_key(k)) {
                let mut on = m.granted.iter().any(|g| g == p.key());
                if ui.checkbox(&mut on, p.key()).on_hover_text(tlf!("Let {name} reach {what}", name = m.name, what = p.label())).changed() {
                    match set_granted(&root, &m.name, p, on) {
                        Ok(()) => app.ui.library.stale = true,
                        Err(e) => app.status = e,
                    }
                }
            }
            if !m.dependencies.is_empty() {
                let deps: Vec<String> = m.dependencies.iter().map(|(n, v)| format!("{n} {v}")).collect();
                ui.label(egui::RichText::new(tlf!("needs {list}", list = deps.join(", "))).color(pal.weak));
            }
            if app.ui.library.confirm_remove.as_deref() == Some(m.name.as_str()) {
                ui.label(egui::RichText::new(tl!("Remove it and its components from the library?")).color(pal.warn));
                if ui.small_button(tl!("Yes, Remove")).clicked() {
                    app.ui.library.confirm_remove = None;
                    match remove(&root, &m.name) {
                        Ok(()) => app.status = tlf!("Removed package {name}", name = m.name),
                        Err(e) => app.status = e,
                    }
                    app.ui.library.stale = true;
                }
                if ui.small_button(tl!("Keep")).clicked() {
                    app.ui.library.confirm_remove = None;
                }
            } else if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Remove package {name}", name = m.name)).clicked() {
                app.ui.library.confirm_remove = Some(m.name.clone());
            }
        });
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Package folder")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.library.install_from).hint_text(tl!("A folder with package.json")).desired_width(200.0)).labelled_by(l);
        crate::browse::button(ui, "package-folder", crate::browse::Pick::Folder, &mut app.ui.library.install_from);
        let can = !app.ui.library.install_from.trim().is_empty();
        if ui.add_enabled(can, egui::Button::new(tl!("Check Package"))).on_hover_text(tl!("Read the package and say what it needs before installing")).clicked()
        {
            let from = PathBuf::from(app.ui.library.install_from.trim());
            app.ui.library.checked = Some(inspect(&root, &from).map(|(_, needed)| needed));
        }
    });
    let mut allow = app.ui.library.allow;
    match &app.ui.library.checked {
        Some(Ok(needed)) if needed.is_empty() => {
            ui.label(egui::RichText::new(tl!("It needs nothing beyond the graph: no network, files or devices.")).color(pal.weak));
        }
        Some(Ok(needed)) => {
            for (p, by) in needed {
                ui.label(egui::RichText::new(tlf!("Reaches {what} (first by {by})", what = p.label(), by = by)).color(pal.warn));
            }
            ui.checkbox(&mut allow, tl!("Allow what it reaches"));
        }
        Some(Err(e)) => {
            ui.label(egui::RichText::new(tlf!("Cannot install: {error}", error = e)).color(pal.bad));
        }
        None => {}
    }
    app.ui.library.allow = allow;
    ui.horizontal(|ui| {
        let can = !app.ui.library.install_from.trim().is_empty();
        if ui.add_enabled(can, egui::Button::new(tl!("Install Package"))).clicked() {
            let from = PathBuf::from(app.ui.library.install_from.trim());
            // a package is read and checked first; one that reaches beyond the graph waits for Allow
            match inspect(&root, &from) {
                Err(e) => {
                    app.status = tlf!("Could not install the package: {error}", error = e);
                    app.ui.library.checked = Some(Err(e));
                }
                Ok((_, needed)) if !needed.is_empty() && !allow => {
                    app.status = tl!("The package reaches beyond the graph: tick Allow what it reaches to install it").to_string();
                    app.ui.library.checked = Some(Ok(needed));
                }
                Ok(_) => {
                    app.ui.library.checked = None;
                    app.ui.library.allow = false;
                    match install(&root, &from) {
                        Ok(m) => {
                            app.status = tlf!("Installed package {name}", name = m.name);
                            app.ui.library.install_from.clear();
                        }
                        Err(e) => app.status = tlf!("Could not install the package: {error}", error = e),
                    }
                    app.ui.library.stale = true;
                }
            }
        }
    });
}

/// The module panel in the Inspector: the inner parameters a selected module shows, an Expose
/// menu to add more, and Save as Component.
pub fn module_panel(app: &mut WeaveApp, ui: &mut Ui, id: NodeId) {
    let pal = app.theme.palette(app.light);
    let doc = app.session.document();
    let Some(inner) = doc.graph.node(id).and_then(|n| n.subgraph.as_ref()) else { return };
    let params: Vec<PanelParam> = doc.extras.panels.iter().find(|p| p.node == id).map(|p| p.params.clone()).unwrap_or_default();
    let choices: Vec<(NodeId, String, String, String)> = inner
        .graph
        .nodes()
        .filter(|n| !inner.is_port_node(n.id))
        .flat_map(|n| {
            weavecraft_nodes::def(&n.kind)
                .map(|d| d.params.iter().filter(|p| p.choices.is_empty()).map(|p| (n.id, n.name.clone(), p.key.clone(), p.label.clone())).collect::<Vec<_>>())
                .unwrap_or_default()
        })
        .collect();
    let mut cmds: Vec<Command> = Vec::new();
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Module panel")).strong().color(pal.text));
    if params.is_empty() {
        ui.label(egui::RichText::new(tl!("Expose inner parameters to play the module from here.")).color(pal.weak));
    }
    for (k, p) in params.iter().enumerate() {
        let Some(n) = app.session.document().graph.node(p.node).cloned() else { continue };
        let Some(def) = weavecraft_nodes::def(&n.kind).and_then(|d| d.params.iter().find(|q| q.key == p.key)) else { continue };
        let mut v = n.params.get(&p.key).copied().unwrap_or(def.default);
        let label = if p.label.is_empty() { tl!(def.label.as_str()).to_string() } else { p.label.clone() };
        ui.horizontal(|ui| {
            let r = ui.add(egui::Slider::new(&mut v, def.min..=def.max).logarithmic(def.log).clamping(egui::SliderClamping::Always).text(&label));
            if r.changed() {
                app.param_live(p.node, &p.key, v);
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                cmds.push(Command::SetParam { id: p.node, key: p.key.clone(), value: Some(v) });
            }
            if ui.small_button(tl!("Hide")).on_hover_text(tlf!("Take {param} off the module panel", param = label)).clicked() {
                let mut rest = params.clone();
                rest.remove(k);
                cmds.push(Command::SetModulePanel { node: id, params: rest });
            }
        });
    }
    ui.horizontal(|ui| {
        ui.menu_button(tl!("Expose"), |ui| {
            if choices.is_empty() {
                ui.label(tl!("Nothing inside has a number to expose."));
            }
            for (node, name, key, label) in &choices {
                let shown = params.iter().any(|p| p.node == *node && p.key == *key);
                if ui.add_enabled(!shown, egui::Button::new(format!("{name} · {}", tl!(label.as_str())))).clicked() {
                    let mut more = params.clone();
                    more.push(PanelParam { node: *node, key: key.clone(), label: String::new() });
                    cmds.push(Command::SetModulePanel { node: id, params: more });
                    ui.close();
                }
            }
        });
        if ui.button(tl!("Save as Component")).on_hover_text(tl!("Keep this module in the library, to insert into any document")).clicked() {
            save_selected(app, id);
        }
    });
    for c in cmds {
        app.apply(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-lib-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names_from_users_never_leave_their_folder() {
        for bad in ["../../etc", "a/b\\c", "..", ".hidden", ""] {
            let n = file_name(bad);
            assert!(!n.contains('/') && !n.contains('\\') && !n.starts_with('.') && !n.is_empty(), "{bad} -> {n}");
        }
    }

    #[test]
    fn a_package_without_a_manifest_or_components_is_refused_and_a_missing_one_cannot_be_removed() {
        let root = temp("refuse");
        let src = temp("refuse-src");
        assert!(install(&root, &src).is_err(), "no package.json");
        std::fs::write(src.join("package.json"), br#"{"name": "Empty"}"#).unwrap();
        assert!(install(&root, &src).is_err(), "no components");
        std::fs::write(src.join("bad.weavecomp"), b"{not json").unwrap();
        assert!(install(&root, &src).is_err(), "a broken component is not one");
        assert!(remove(&root, "Nope").is_err());
        assert!(list(&root).0.is_empty());
    }
}
