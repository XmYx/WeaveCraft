//! The Sound Library panel (Foley workspace): every Foley model with its named choices, the voice
//! racks' presets and the patches the user saved, with a search, tag filters and a map that
//! places similar-sounding entries close together; and Foley by example, which ranks the library
//! by how close each entry sounds to a recording and fits the best one's parameters to it.
//!
//! The library is not the document: saving a patch writes a file into the library folder. Adding
//! an entry to the graph is one `AddNode` command (one undo step). Rendering for the map, the
//! ranking and the fit run on background threads with a progress bar.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use egui::{Sense, Ui, pos2, vec2};
use weavecraft_engine::{Applied, Command};
use weavecraft_foley_match::catalog::{self, Entry, Origin};
use weavecraft_foley_match::{Patch, describe, distance, onsets, read_recording, render};

use crate::app::WeaveApp;
use crate::state::Job;

/// The most tags offered as filters.
const SHOWN_TAGS: usize = 18;

/// The panel's state: the entries, the filters, the map and the running jobs.
#[derive(Default)]
pub struct LibraryUi {
    pub entries: Vec<Entry>,
    pub loaded: bool,
    pub query: String,
    pub tags: Vec<String>,
    pub selected: Option<usize>,
    /// Each entry's place on the map, once it is worked out.
    pub map: Vec<[f32; 2]>,
    pub map_job: Option<Job<Vec<[f32; 2]>>>,
    /// The folder saved patches live in.
    pub dir: String,
    pub save_tags: String,
    /// The example recording's path.
    pub recording: String,
    /// Entries ranked by the example: (entry, distance), closest first.
    pub ranked: Vec<(usize, f64)>,
    pub find_job: Option<Job<Vec<(usize, f64)>>>,
    pub fit_job: Option<Job<Patch>>,
}

/// The library folder: `sound-library` in the user's WeaveCraft folder.
pub fn default_dir() -> String {
    crate::store::dir().map(|d| d.join("sound-library")).unwrap_or_else(|| PathBuf::from("sound-library")).display().to_string()
}

/// Reads the library again (built-in entries and the saved patches) and starts the map.
pub fn reload(app: &mut WeaveApp) {
    let lib = &mut app.ui.sound_library;
    if lib.dir.trim().is_empty() {
        lib.dir = default_dir();
    }
    let (saved, bad) = catalog::read_dir(Path::new(lib.dir.trim()));
    lib.entries = catalog::builtin();
    lib.entries.extend(saved);
    lib.loaded = true;
    lib.selected = None;
    lib.ranked.clear();
    lib.map.clear();
    let entries = lib.entries.clone();
    lib.map_job = Some(Job::spawn(entries.len(), move |progress| {
        let descs = catalog::describe_all(&entries, || {
            progress.fetch_add(1, Ordering::Relaxed);
        });
        Ok(catalog::layout(&descs))
    }));
    if bad > 0 {
        app.status = tlf!("{count} saved patches could not be read", count = bad);
    }
}

/// The entries the search and the tag filters let through, in the order shown: by the example's
/// ranking when there is one, else as listed.
pub fn visible(lib: &LibraryUi) -> Vec<usize> {
    let pass = |i: &usize| lib.entries.get(*i).is_some_and(|e| catalog::matches(e, &lib.query, &lib.tags));
    if lib.ranked.is_empty() { (0..lib.entries.len()).filter(pass).collect() } else { lib.ranked.iter().map(|(i, _)| *i).filter(pass).collect() }
}

/// Adds entry `i` to the graph as one step and selects it.
pub fn add_entry(app: &mut WeaveApp, i: usize) {
    let Some(entry) = app.ui.sound_library.entries.get(i).cloned() else { return };
    add_patch(app, &entry);
}

fn add_patch(app: &mut WeaveApp, entry: &Entry) {
    let pos = app.graph.next_pos(app.session.document().graph.node_count());
    let Some(spec) = entry.spec(pos) else {
        app.status = tl!("That patch's node type is not in this version").to_string();
        return;
    };
    if let Some(Applied::Node(id)) = app.apply(Command::AddNode { node: spec }) {
        app.selected = Some(id);
        app.status =
            if entry.is_source() { tlf!("Added {name}", name = entry.patch.name) } else { tlf!("Added {name}: wire a sound into it", name = entry.patch.name) };
    }
}

/// Saves the graph's selected node into the library folder with the typed tags.
pub fn save_selected(app: &mut WeaveApp) {
    let Some(node) = app.selected.and_then(|id| app.session.document().graph.node(id)).cloned() else {
        app.status = tl!("Select a sound node in the graph to save it").to_string();
        return;
    };
    let patch = Patch { kind: node.kind.clone(), name: node.name.clone(), params: node.params.clone() };
    let tags = catalog::parse_tags(&app.ui.sound_library.save_tags);
    if app.ui.sound_library.dir.trim().is_empty() {
        app.ui.sound_library.dir = default_dir();
    }
    let dir = PathBuf::from(app.ui.sound_library.dir.trim());
    match catalog::save(&dir, &patch, &tags) {
        Ok(path) => {
            reload(app);
            let lib = &mut app.ui.sound_library;
            lib.selected = lib.entries.iter().position(|e| e.origin == Origin::Saved(path.clone()));
            app.status = tlf!("Saved {name} to the library", name = node.name);
        }
        Err(e) => app.status = tlf!("Could not save the patch: {error}", error = e),
    }
}

/// Ranks the library's sound sources by how close each sounds to the example recording.
pub fn find_by_recording(app: &mut WeaveApp) {
    let path = PathBuf::from(app.ui.sound_library.recording.trim());
    let sources: Vec<(usize, Patch)> =
        app.ui.sound_library.entries.iter().enumerate().filter(|(_, e)| e.is_source()).map(|(i, e)| (i, e.patch.clone())).collect();
    app.ui.sound_library.find_job = Some(Job::spawn(sources.len(), move |progress| {
        let rec = read_recording(&path)?;
        let target = describe(&rec.samples, rec.rate);
        let times = onsets(&rec.samples, rec.rate);
        let mut ranked: Vec<(usize, f64)> = sources
            .iter()
            .filter_map(|(i, p)| {
                let d = render(p, rec.rate, rec.seconds(), &times).map(|a| distance(&target, &describe(&a, rec.rate)));
                progress.fetch_add(1, Ordering::Relaxed);
                d.map(|d| (*i, d))
            })
            .collect();
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
        Ok(ranked)
    }));
    app.status = tl!("Listening to the recording").to_string();
}

/// Fits the selected entry (or the example's best match) to the recording and adds the result.
pub fn fit_to_recording(app: &mut WeaveApp) {
    let lib = &app.ui.sound_library;
    let chosen = lib.selected.and_then(|i| lib.entries.get(i)).filter(|e| e.is_source());
    let start = chosen.or_else(|| lib.ranked.first().and_then(|(i, _)| lib.entries.get(*i))).map(|e| e.patch.clone());
    let Some(start) = start else {
        app.status = tl!("Pick a sound model, or find by recording first").to_string();
        return;
    };
    let path = PathBuf::from(lib.recording.trim());
    app.ui.sound_library.fit_job = Some(Job::spawn(1, move |progress| {
        let rec = read_recording(&path)?;
        let fitted = weavecraft_foley_match::fit(&rec, &start, 24);
        progress.fetch_add(1, Ordering::Relaxed);
        let mut patch = fitted.patch;
        patch.name = format!("{} (fitted)", patch.name);
        Ok(patch)
    }));
    app.status = tl!("Fitting the model to the recording").to_string();
}

/// Polls the panel's jobs; call every frame.
pub fn poll(app: &mut WeaveApp, ctx: &egui::Context) {
    let mut busy = false;
    if let Some(job) = app.ui.sound_library.map_job.as_mut() {
        match job.poll() {
            Some(Ok(map)) => {
                app.ui.sound_library.map = map;
                app.ui.sound_library.map_job = None;
            }
            Some(Err(e)) => {
                app.status = tlf!("The sound map failed: {error}", error = e);
                app.ui.sound_library.map_job = None;
            }
            None => busy = true,
        }
    }
    if let Some(job) = app.ui.sound_library.find_job.as_mut() {
        match job.poll() {
            Some(Ok(ranked)) => {
                let lib = &mut app.ui.sound_library;
                lib.selected = ranked.first().map(|(i, _)| *i);
                let best = lib.selected.and_then(|i| lib.entries.get(i)).map(|e| e.patch.name.clone()).unwrap_or_default();
                lib.ranked = ranked;
                lib.find_job = None;
                app.status = tlf!("Closest to the recording: {name}", name = best);
            }
            Some(Err(e)) => {
                app.status = tlf!("Could not use the recording: {error}", error = e);
                app.ui.sound_library.find_job = None;
            }
            None => busy = true,
        }
    }
    if let Some(job) = app.ui.sound_library.fit_job.as_mut() {
        match job.poll() {
            Some(Ok(patch)) => {
                app.ui.sound_library.fit_job = None;
                add_patch(app, &Entry { patch, tags: Vec::new(), origin: Origin::Model });
            }
            Some(Err(e)) => {
                app.status = tlf!("Could not use the recording: {error}", error = e);
                app.ui.sound_library.fit_job = None;
            }
            None => busy = true,
        }
    }
    if busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// What the panel's buttons asked for this frame, carried out after drawing.
#[derive(Default)]
struct Asked {
    add: Option<usize>,
    save: bool,
    find: bool,
    fit: bool,
    reload: bool,
}

/// The Sound Library panel.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    if !app.ui.sound_library.loaded {
        reload(app);
    }
    let pal = app.theme.palette(app.light);
    let total = app.ui.sound_library.entries.len();
    let shown = visible(&app.ui.sound_library);
    let mut asked = Asked::default();
    egui::ScrollArea::vertical().id_salt("sound-library").auto_shrink([false, false]).show(ui, |ui| {
        let lib = &mut app.ui.sound_library;
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Search sounds")).id;
            ui.add(egui::TextEdit::singleline(&mut lib.query).hint_text(tl!("Name or tag")).desired_width((ui.available_width() - 90.0).clamp(80.0, 220.0)))
                .labelled_by(l);
            ui.label(egui::RichText::new(tlf!("{shown} of {total}", shown = shown.len(), total = total)).color(pal.weak));
        });
        // tag filters: each a toggle; an entry must carry every tag that is on
        ui.horizontal_wrapped(|ui| {
            for tag in catalog::all_tags(&lib.entries).into_iter().take(SHOWN_TAGS) {
                let on = lib.tags.contains(&tag);
                let r = ui.selectable_label(on, &tag);
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tlf!("Tag {tag}", tag = tag)));
                if r.clicked() {
                    if on {
                        lib.tags.retain(|t| *t != tag);
                    } else {
                        lib.tags.push(tag);
                    }
                }
            }
        });
        // this frame's search and tags, so the list matches what was just typed
        let shown = visible(lib);
        map(ui, lib, &shown, &pal);
        // parts that come and go sit in scopes of their own, so the controls after them keep
        // their ids and keyboard focus stays on the control it was on
        ui.scope(|ui| {
            if let Some(job) = &lib.map_job {
                ui.add(egui::ProgressBar::new(job.fraction()).desired_width(160.0).text(tl!("Placing sounds on the map")));
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("sound-library-list").max_height(220.0).show(ui, |ui| {
            for &i in &shown {
                let Some(e) = lib.entries.get(i) else { continue };
                let text = match lib.ranked.iter().find(|(k, _)| *k == i) {
                    Some((_, d)) => format!("{}  ·  {}", e.patch.name, tlf!("distance {d}", d = format!("{d:.2}"))),
                    None => e.patch.name.clone(),
                };
                let r = ui.push_id(("sound-library-entry", i), |ui| ui.selectable_label(lib.selected == Some(i), text)).inner.on_hover_text(e.tags.join(", "));
                if r.clicked() {
                    lib.selected = Some(i);
                }
                if r.double_clicked() {
                    asked.add = Some(i);
                }
            }
            if shown.is_empty() {
                ui.label(egui::RichText::new(tl!("Nothing matches the search and tags.")).color(pal.weak));
            }
        });
        ui.separator();
        ui.scope(|ui| {
            if let Some(e) = lib.selected.and_then(|i| lib.entries.get(i)) {
                ui.label(egui::RichText::new(&e.patch.name).strong());
                ui.label(egui::RichText::new(e.tags.join(", ")).color(pal.weak));
                if !e.is_source() {
                    ui.label(egui::RichText::new(tl!("A voice rack: wire a voice or any sound into it.")).color(pal.weak));
                }
                if ui.button(tl!("Add to Graph")).clicked() {
                    asked.add = lib.selected;
                }
            }
        });
        ui.separator();
        egui::Grid::new("sound-library-save").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            let l = ui.label(tl!("Tags")).id;
            ui.add(egui::TextEdit::singleline(&mut lib.save_tags).hint_text(tl!("bell, metal, short")).desired_width(180.0)).labelled_by(l);
            ui.end_row();
            let l = ui.label(tl!("Library folder")).id;
            ui.add(egui::TextEdit::singleline(&mut lib.dir).desired_width(180.0)).labelled_by(l);
            crate::browse::button(ui, "sound-library-folder", crate::browse::Pick::Folder, &mut lib.dir);
            ui.end_row();
        });
        ui.horizontal(|ui| {
            asked.save = ui.button(tl!("Save Selected Node")).on_hover_text(tl!("Save the graph's selected node into the library")).clicked();
            asked.reload = ui.button(tl!("Reload Library")).clicked();
        });
        ui.separator();
        ui.label(egui::RichText::new(tl!("Find by an example recording")).strong());
        let busy = lib.find_job.is_some() || lib.fit_job.is_some();
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Example recording")).id;
            ui.add(egui::TextEdit::singleline(&mut lib.recording).hint_text(tl!("A WAV, AIFF or MP3 file")).desired_width(200.0)).labelled_by(l);
            crate::browse::button(ui, "example-recording", crate::browse::Pick::Open, &mut lib.recording);
        });
        ui.horizontal(|ui| {
            let ready = !busy && !lib.recording.trim().is_empty();
            asked.find = ui.add_enabled(ready, egui::Button::new(tl!("Find by Recording"))).clicked();
            asked.fit = ui
                .add_enabled(ready, egui::Button::new(tl!("Fit to Recording")))
                .on_hover_text(tl!("Fit the selected model, or the closest one, to the recording and add it"))
                .clicked();
            if !lib.ranked.is_empty() && ui.button(tl!("Clear Ranking")).clicked() {
                lib.ranked.clear();
            }
        });
        if let Some(job) = &lib.find_job {
            ui.add(egui::ProgressBar::new(job.fraction()).desired_width(160.0).show_percentage());
        }
        if lib.fit_job.is_some() {
            ui.label(egui::RichText::new(tl!("Fitting…")).color(pal.weak));
        }
    });
    if asked.reload {
        reload(app);
    }
    if asked.save {
        save_selected(app);
    }
    if asked.find {
        find_by_recording(app);
    }
    if asked.fit {
        fit_to_recording(app);
    }
    if let Some(i) = asked.add {
        add_entry(app, i);
    }
}

/// The map: each shown entry a dot where its sound places it, the selected one ringed and named.
/// A click picks the nearest dot; the list is the keyboard's way to the same entries.
fn map(ui: &mut Ui, lib: &mut LibraryUi, shown: &[usize], pal: &crate::theme::Palette) {
    let w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 150.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Similarity map")));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    if lib.map.len() != lib.entries.len() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, tl!("Listening to every sound…"), egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        return;
    }
    let inner = rect.shrink(8.0);
    let at = |p: [f32; 2]| pos2(inner.left() + p[0] * inner.width(), inner.top() + p[1] * inner.height());
    for (i, p) in lib.map.iter().enumerate() {
        let on = shown.contains(&i);
        painter.circle_filled(at(*p), if on { 3.0 } else { 2.0 }, if on { pal.text } else { pal.line });
    }
    // the example's three closest are numbered
    for (rank, (i, _)) in lib.ranked.iter().take(3).enumerate() {
        if let Some(p) = lib.map.get(*i) {
            painter.text(at(*p) + vec2(5.0, -5.0), egui::Align2::LEFT_BOTTOM, format!("{}", rank + 1), egui::TextStyle::Small.resolve(ui.style()), pal.accent);
        }
    }
    if let Some((i, p)) = lib.selected.and_then(|i| lib.map.get(i).map(|p| (i, *p))) {
        painter.circle_stroke(at(p), 6.0, egui::Stroke::new(2.0, pal.accent));
        if let Some(e) = lib.entries.get(i) {
            let (align, off) = if p[0] > 0.6 { (egui::Align2::RIGHT_CENTER, vec2(-9.0, 0.0)) } else { (egui::Align2::LEFT_CENTER, vec2(9.0, 0.0)) };
            painter.text(at(p) + off, align, &e.patch.name, egui::TextStyle::Small.resolve(ui.style()), pal.text);
        }
    }
    if resp.clicked()
        && let Some(click) = resp.interact_pointer_pos()
    {
        lib.selected = shown
            .iter()
            .filter_map(|i| lib.map.get(*i).map(|p| (*i, at(*p).distance(click))))
            .filter(|(_, d)| *d < 24.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
    }
}
