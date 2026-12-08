//! The Foley panels: batch variations into named files, and the picture that plays in sync with
//! the transport.

use std::path::{Path, PathBuf};

use egui::{Color32, Rect, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::{MediaKind, MediaRef};
use weavecraft_media::{sfx, variations};

use crate::app::WeaveApp;

/// The folder a batch goes to unless the user picks one: `variations` beside the document, or in
/// the user's home when the document has no file yet.
pub fn default_dir(app: &WeaveApp) -> String {
    default_dir_for(app.session.path())
}

/// Starts rendering the batch the panel describes.
pub fn start_batch(app: &mut WeaveApp) {
    let doc = app.session.document().clone();
    let v = &mut app.ui.variations;
    let mut plan = v.plan.clone();
    if plan.name.trim().is_empty() {
        plan.name = doc.title.clone();
    }
    if !v.category.trim().is_empty() {
        plan.category = Some(sfx::Category::new(&v.category, &v.subcategory));
    } else {
        plan.category = None;
    }
    if let Err(e) = variations::check(&plan) {
        app.status = e;
        return;
    }
    let dir = PathBuf::from(if v.dir.trim().is_empty() { default_dir_for(app.session.path()) } else { v.dir.trim().to_string() });
    v.job = Some(crate::state::Job::spawn(plan.count, move |progress| variations::render_batch_counting(&doc, &plan, &dir, &progress)));
    app.status = tl!("Rendering variations").to_string();
}

fn default_dir_for(path: Option<&Path>) -> String {
    let base = path
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from))
        .unwrap_or_default();
    base.join("variations").display().to_string()
}

/// Plays the next take of the batch the panel describes, live, the way a game's random container
/// would choose it: the document is not changed, only what the engine plays until the next edit
/// or rewind.
pub fn audition_next(app: &mut WeaveApp) {
    use weavecraft_sched::variation::{Picker, take_seed, vary};
    let v = &mut app.ui.variations;
    let key = (v.plan.count.max(1), v.plan.seed, v.pick);
    if v.picker.as_ref().is_none_or(|(_, k)| *k != key) {
        v.picker = Some((Picker::new(key.0, key.2, key.1), key));
    }
    let Some((picker, _)) = v.picker.as_mut() else { return };
    let take = picker.next_take();
    let seed = take_seed(v.plan.seed, take);
    v.playing_take = Some(take);
    let (count, spread) = (v.plan.count, v.plan.spread);
    let varied = vary(app.session.document(), seed, spread);
    app.runner = weavecraft_sched::Runner::with_seed(&varied, weavecraft_sched::DEFAULT_BLOCK, seed);
    app.runner.set_capture(false);
    if let Some(live) = &app.audio.live {
        live.clock.update(&varied);
    }
    app.playing = true;
    app.status = tlf!("Playing take {take} of {count}", take = take, count = count);
}

/// Polls the running batch; call every frame.
pub fn poll_batch(app: &mut WeaveApp, ctx: &egui::Context) {
    let Some(job) = app.ui.variations.job.as_mut() else { return };
    match job.poll() {
        Some(Ok(takes)) => {
            app.status = tlf!("Rendered {count} variations", count = takes.len());
            app.ui.variations.last = takes;
            app.ui.variations.job = None;
        }
        Some(Err(e)) => {
            app.status = tlf!("Variations failed: {error}", error = e);
            app.ui.variations.job = None;
        }
        None => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
    }
}

/// Batch variations: one patch, many takes, each named and tagged for a sound library.
pub fn variations_panel(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if app.ui.variations.dir.is_empty() {
        app.ui.variations.dir = default_dir(app);
    }
    if app.ui.variations.plan.name == "Variation" && !app.session.document().title.is_empty() {
        app.ui.variations.plan.name = app.session.document().title.clone();
    }
    let inferred = sfx::infer_category(app.session.document());
    let busy = app.ui.variations.job.is_some();
    let v = &mut app.ui.variations;
    egui::Grid::new("variations-fields").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
        let text = |ui: &mut Ui, label: &str, value: &mut String, hint: &str| {
            let l = ui.label(label).id;
            // as wide as the panel leaves, so a narrow panel never cuts the field off
            let w = (ui.available_width() - 4.0).clamp(60.0, 260.0);
            ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(w)).labelled_by(l);
            ui.end_row();
        };
        text(ui, tl!("Name"), &mut v.plan.name, tl!("Sound name"));
        let l = ui.label(tl!("Variations")).id;
        ui.add(egui::DragValue::new(&mut v.plan.count).range(1..=variations::MAX_VARIATIONS)).labelled_by(l);
        ui.end_row();
        let l = ui.label(tl!("Length (s)")).id;
        ui.add(egui::DragValue::new(&mut v.plan.seconds).range(0.1..=variations::MAX_SECONDS).speed(0.1)).labelled_by(l);
        ui.end_row();
        let l = ui.label(tl!("Variation amount")).id;
        ui.add(egui::Slider::new(&mut v.plan.spread, 0.0..=1.0)).labelled_by(l);
        ui.end_row();
        let l = ui.label(tl!("Seed")).id;
        ui.add(egui::DragValue::new(&mut v.plan.seed).speed(1.0)).labelled_by(l);
        ui.end_row();
        text(ui, tl!("Folder"), &mut v.dir, tl!("Where the files go"));
        let l = ui.label(tl!("Game manifest")).id;
        ui.checkbox(&mut v.plan.manifest, tl!("Write"))
            .on_hover_text(tl!("Also write a CSV and JSON manifest (event, random container, category, seed, length, levels) for game audio tools"))
            .labelled_by(l);
        ui.end_row();
        let l = ui.label(tl!("Library tags")).id;
        ui.checkbox(&mut v.plan.ucs, tl!("On")).on_hover_text(tl!("Name and tag for sound libraries")).labelled_by(l);
        ui.end_row();
        if v.plan.ucs {
            text(ui, tl!("Category"), &mut v.category, &inferred.category);
            text(ui, tl!("Subcategory"), &mut v.subcategory, &inferred.subcategory);
            text(ui, tl!("Creator"), &mut v.plan.creator, "WeaveCraft");
            text(ui, tl!("Source"), &mut v.plan.source, "Patch");
        }
    });
    ui.add_space(4.0);
    let mut start = false;
    ui.horizontal(|ui| {
        if ui.add_enabled(!busy, egui::Button::new(tl!("Render Variations"))).clicked() {
            start = true;
        }
        if let Some(job) = &app.ui.variations.job {
            ui.add(egui::ProgressBar::new(job.fraction()).desired_width(140.0).show_percentage());
        }
    });
    if start {
        start_batch(app);
    }
    // the game's view: a random container over the takes, heard live
    let mut next = false;
    ui.horizontal(|ui| {
        use weavecraft_sched::variation::Pick;
        let v = &mut app.ui.variations;
        let name = |p: Pick| match p {
            Pick::Random => tl!("Random, no repeats"),
            Pick::Shuffle => tl!("Shuffled rounds"),
            Pick::Sequence => tl!("In order"),
        };
        egui::ComboBox::from_label(tl!("Playback")).selected_text(name(v.pick)).show_ui(ui, |ui| {
            for p in [Pick::Random, Pick::Shuffle, Pick::Sequence] {
                ui.selectable_value(&mut v.pick, p, name(p));
            }
        });
        next = ui.button(tl!("Play Next Take")).on_hover_text(tl!("Hear the next take as a game would pick it")).clicked();
        if let Some(t) = v.playing_take {
            ui.label(egui::RichText::new(tlf!("take {take}", take = t)).color(pal.weak));
        }
    });
    if next {
        audition_next(app);
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for t in &app.ui.variations.last {
            let name = t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.label(egui::RichText::new(format!("{name}  ·  {}", tlf!("peak {peak}", peak = format!("{:.2}", t.peak)))).color(pal.weak));
        }
    });
}

// --- picture ---

const PICTURE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "bmp", "tga", "webp"];
/// The most decoded frames kept as textures.
const MAX_TEXTURES: usize = 24;
/// The largest picture file read, in bytes.
const MAX_FRAME_BYTES: u64 = 48 << 20;

/// The picture files of a folder, in name order.
pub fn sequence_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| PICTURE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Which picture shows at `time` seconds: one per frame of the document's frame rate, looping.
pub fn frame_at(time: f64, fps: f64, count: usize) -> usize {
    if count == 0 || !time.is_finite() || !fps.is_finite() || fps <= 0.0 {
        return 0;
    }
    ((time.max(0.0) * fps).floor() as usize) % count
}

fn load_texture(ctx: &egui::Context, file: &Path, name: String) -> Result<egui::TextureHandle, String> {
    let len = std::fs::metadata(file).map_err(|e| e.to_string())?.len();
    if len > MAX_FRAME_BYTES {
        return Err(tl!("A picture file is too large").to_string());
    }
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let img = craft_image_codecs::decode(&bytes).map_err(|e| e.to_string())?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let rgba = img.to_rgba8();
    if w == 0 || h == 0 || rgba.len() != w * h * 4 {
        return Err(tl!("A picture could not be read").to_string());
    }
    Ok(ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba), egui::TextureOptions::LINEAR))
}

/// Whether a media reference is a picture the panel plays: a folder of pictures or a movie file.
fn is_picture(m: &MediaRef) -> bool {
    m.kind == MediaKind::Sequence || (m.kind == MediaKind::File && weavecraft_nodes::footage::is_movie(&m.path))
}

/// A movie frame as a texture.
fn movie_texture(ctx: &egui::Context, movie: &weavecraft_nodes::movie::Movie, k: usize, name: String) -> Result<egui::TextureHandle, String> {
    let img = movie.frame(k)?;
    let (w, h) = (img.width as usize, img.height as usize);
    let rgba = img.to_rgba8();
    if w == 0 || h == 0 || rgba.len() != w * h * 4 {
        return Err(tl!("A picture could not be read").to_string());
    }
    Ok(ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba), egui::TextureOptions::LINEAR))
}

/// The picture that plays in time with the transport, so a sound can be performed or placed
/// against it: a folder of numbered pictures at the document's frame rate, or a QuickTime or MP4
/// movie (ProRes or Motion JPEG) at its own rate; a movie in another codec says which it is.
pub fn picture_panel(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let sequences: Vec<MediaRef> = app.session.document().extras.media.iter().filter(|m| is_picture(m)).cloned().collect();
    let mut cmds: Vec<Command> = Vec::new();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Picture folder")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.picture.add_path).hint_text(tl!("Folder of numbered pictures, or a movie")).desired_width(200.0))
            .labelled_by(l);
        crate::browse::button(ui, "picture-folder", crate::browse::Pick::Folder, &mut app.ui.picture.add_path);
        if ui.button(tl!("Add Picture")).clicked() {
            let path = app.ui.picture.add_path.trim().to_string();
            let name =
                Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| tl!("Picture").to_string());
            if weavecraft_nodes::footage::is_movie(&path) {
                match weavecraft_nodes::movie::Movie::open(Path::new(&path)) {
                    Ok(_) => {
                        app.ui.picture.chosen = Some(name.clone());
                        cmds.push(Command::AddMedia { media: MediaRef { name, path, kind: MediaKind::File } });
                        app.ui.picture.add_path.clear();
                    }
                    Err(e) => app.status = tlf!("Could not play the movie: {error}", error = e),
                }
            } else if sequence_files(Path::new(&path)).is_empty() {
                app.status = tl!("No pictures in that folder").to_string();
            } else {
                app.ui.picture.chosen = Some(name.clone());
                cmds.push(Command::AddMedia { media: MediaRef { name, path, kind: MediaKind::Sequence } });
                app.ui.picture.add_path.clear();
            }
        }
    });
    if app.ui.picture.chosen.is_none() {
        app.ui.picture.chosen = sequences.first().map(|m| m.name.clone());
    }
    let chosen = app.ui.picture.chosen.clone();
    egui::ComboBox::from_label(tl!("Picture")).selected_text(chosen.clone().unwrap_or_else(|| tl!("(none)").to_string())).show_ui(ui, |ui| {
        for m in &sequences {
            if ui.selectable_label(chosen.as_deref() == Some(m.name.as_str()), &m.name).clicked() {
                app.ui.picture.chosen = Some(m.name.clone());
            }
        }
    });
    let chosen = app.ui.picture.chosen.clone();
    let Some(media) = sequences.iter().find(|m| Some(&m.name) == chosen.as_ref()) else {
        ui.label(egui::RichText::new(tl!("Add a folder of numbered pictures or a movie to play it in time with the transport.")).color(pal.weak));
        for c in cmds {
            app.apply(c);
        }
        return;
    };
    if app.ui.picture.files_of.as_deref() != Some(media.name.as_str()) {
        let base = app.session.path().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
        let p = Path::new(&media.path);
        let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
        app.ui.picture.files_of = Some(media.name.clone());
        app.ui.picture.textures.clear();
        app.ui.picture.error = None;
        app.ui.picture.files.clear();
        app.ui.picture.movie = None;
        if media.kind == MediaKind::File {
            match weavecraft_nodes::movie::Movie::open(&full) {
                Ok(m) => app.ui.picture.movie = Some(m),
                Err(e) => app.ui.picture.error = Some(e),
            }
        } else {
            app.ui.picture.files = sequence_files(&full);
        }
    }
    // a movie plays at its own rate; pictures at the document's
    let (count, fps) = match &app.ui.picture.movie {
        Some(m) => (m.frames, m.fps),
        None => (app.ui.picture.files.len(), app.session.document().transport.frame_rate),
    };
    let at = frame_at(app.runner.time(), fps, count);
    ui.label(
        egui::RichText::new(tlf!(
            "Frame {frame} of {count} at {fps} fps",
            frame = at + 1,
            count = count,
            fps = format!("{fps:.3}").trim_end_matches('0').trim_end_matches('.')
        ))
        .color(pal.weak),
    );
    if count == 0
        && let Some(e) = &app.ui.picture.error
    {
        ui.label(egui::RichText::new(e).color(pal.bad));
    }
    let rect = ui.available_rect_before_wrap();
    let (rect, resp) = ui.allocate_exact_size(vec2(rect.width(), rect.height().max(80.0)), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Picture")));
    ui.painter().rect_filled(rect, 4.0, Color32::BLACK);
    if count > 0 {
        if !app.ui.picture.textures.contains_key(&at) {
            if app.ui.picture.textures.len() >= MAX_TEXTURES {
                app.ui.picture.textures.clear();
            }
            let loaded = match (&app.ui.picture.movie, app.ui.picture.files.get(at)) {
                (Some(m), _) => movie_texture(ui.ctx(), m, at, format!("weavecraft-picture-{at}")),
                (None, Some(file)) => load_texture(ui.ctx(), file, format!("weavecraft-picture-{at}")),
                (None, None) => Err(tl!("A picture could not be read").to_string()),
            };
            match loaded {
                Ok(t) => {
                    app.ui.picture.textures.insert(at, t);
                    app.ui.picture.error = None;
                }
                Err(e) => app.ui.picture.error = Some(e),
            }
        }
        if let Some(t) = app.ui.picture.textures.get(&at) {
            let size = t.size_vec2();
            let scale = (rect.width() / size.x).min(rect.height() / size.y).max(0.0);
            ui.painter().image(t.id(), Rect::from_center_size(rect.center(), size * scale), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        if let Some(e) = &app.ui.picture.error {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, e, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        }
    }
    if app.playing {
        ui.ctx().request_repaint();
    }
    for c in cmds {
        app.apply(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_follows_the_clock_and_loops() {
        assert_eq!(frame_at(0.0, 24.0, 10), 0);
        assert_eq!(frame_at(0.5, 24.0, 100), 12);
        assert_eq!(frame_at(1.0, 24.0, 10), 4, "24 mod 10");
        assert_eq!(frame_at(1.0, 24.0, 0), 0);
        assert_eq!(frame_at(f64::NAN, 24.0, 5), 0);
        assert_eq!(frame_at(-3.0, 24.0, 5), 0);
        assert_eq!(frame_at(1.0, 0.0, 5), 0);
    }

    #[test]
    fn a_sequence_lists_its_pictures_in_order_and_skips_the_rest() {
        let d = std::env::temp_dir().join(format!("weavecraft-seq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for n in ["f003.png", "f001.PNG", "f002.jpg", "notes.txt", "f004.exr"] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        let names: Vec<String> = sequence_files(&d).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["f001.PNG", "f002.jpg", "f003.png"]);
        assert!(sequence_files(&d.join("none")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
