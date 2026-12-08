//! Wide files in the Spectrogram: open a file of any channel count (up to 64) and sample rate
//! (up to 384 kHz, and compressed formats), edit one channel at a time with every Spectral tool,
//! see and add markers, edit the title and description, and write the file back with all its
//! channels, its rate, its markers and its metadata.

use std::collections::BTreeMap;

use egui::Ui;
use weavecraft_media::sfx::{Category, Metadata};
use weavecraft_media::wide_wav::{self, Marker};

use crate::app::WeaveApp;

/// The largest file opened, bytes.
const MAX_FILE: u64 = 4 << 30;

/// An opened wide file: its channels as last edited.
pub struct Source {
    pub name: String,
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
    /// Markers in seconds.
    pub markers: Vec<(f64, String)>,
    pub info: BTreeMap<String, String>,
    pub title: String,
    pub description: String,
}

/// The Spectrogram's wide-file state.
#[derive(Default)]
pub struct Wide {
    pub path: String,
    pub out_path: String,
    pub src: Option<Source>,
    /// The channel in the Spectrogram.
    pub channel: usize,
    pub marker_name: String,
}

/// Channel names for the common layouts (SMPTE order), else numbers.
pub fn channel_name(n: usize, i: usize) -> String {
    const SURROUND: [&str; 10] = ["L", "R", "C", "LFE", "Ls", "Rs", "Lrs", "Rrs", "Ltf", "Rtf"];
    match n {
        1 => tl!("Mono").to_string(),
        2 | 6 | 8 | 10 => SURROUND.get(i).map_or_else(|| (i + 1).to_string(), |s| (*s).to_string()),
        _ => tlf!("Channel {n}", n = i + 1),
    }
}

impl Wide {
    /// Reads the typed file and puts its first channel in the Spectrogram.
    pub fn open(&mut self, view: &mut crate::spectral::SpectralView) -> Result<String, String> {
        let p = std::path::PathBuf::from(self.path.trim());
        if self.path.trim().is_empty() {
            return Err(tl!("Type the path of an audio file").to_string());
        }
        let len = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?.len();
        if len > MAX_FILE {
            return Err(tl!("The file is too large to open").to_string());
        }
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
        let w = wide_wav::read(&bytes, ext.as_deref())?;
        let n = usize::from(w.channels.max(1));
        let sr = w.sample_rate.max(1);
        let channels: Vec<Vec<f32>> = (0..n).map(|c| w.samples.iter().skip(c).step_by(n).copied().collect()).collect();
        let markers = w.markers.iter().map(|m| (m.frame as f64 / f64::from(sr), m.name.clone())).collect();
        let title = w.info.get("INAM").cloned().unwrap_or_default();
        let description = w.info.get("ICMT").cloned().unwrap_or_default();
        let name = p.file_name().map(|s| weavecraft_core::clean_name(&s.to_string_lossy())).unwrap_or_default();
        let frames = channels.first().map_or(0, Vec::len);
        let src = Source { name: name.clone(), sample_rate: sr, channels, markers, info: w.info, title, description };
        self.channel = 0;
        view.load(src.channels.first().cloned().unwrap_or_default(), sr);
        self.out_path = p.with_file_name(format!("{} edited.wav", p.file_stem().and_then(|s| s.to_str()).unwrap_or("audio"))).display().to_string();
        self.src = Some(src);
        let cut = (frames as f64 / f64::from(sr)) > crate::spectral::MAX_SECS;
        let mut msg = tlf!("Opened {name}: {channels} channels at {rate} Hz", name = name, channels = n, rate = sr);
        if cut {
            msg.push_str(&format!(" {}", tl!("(the Spectrogram holds the first two minutes of each channel)")));
        }
        Ok(msg)
    }

    /// Keeps what the Spectrogram holds as the current channel's sound.
    fn commit(&mut self, view: &crate::spectral::SpectralView) {
        if let Some(c) = self.src.as_mut().and_then(|s| s.channels.get_mut(self.channel)) {
            let edited = view.mix();
            // a channel longer than the Spectrogram holds keeps its tail
            let tail: Vec<f32> = c.get(view.clip().len()..).map(<[f32]>::to_vec).unwrap_or_default();
            *c = edited;
            if view.clip().len() >= crate::spectral::MAX_SECS as usize * view.sample_rate as usize {
                c.extend(tail);
            }
        }
    }

    /// Edits channel `i` next; the current one keeps its edits.
    pub fn switch(&mut self, i: usize, view: &mut crate::spectral::SpectralView) {
        self.commit(view);
        let Some(src) = &self.src else { return };
        let Some(c) = src.channels.get(i) else { return };
        let (c, sr) = (c.clone(), src.sample_rate);
        self.channel = i;
        view.load(c, sr);
    }

    /// Writes every channel with the edits, the rate, the markers and the metadata.
    pub fn export(&mut self, view: &crate::spectral::SpectralView) -> Result<std::path::PathBuf, String> {
        self.commit(view);
        let src = self.src.as_ref().ok_or_else(|| tl!("Open a file first").to_string())?;
        let frames = src.channels.first().map_or(0, Vec::len);
        if src.channels.iter().any(|c| c.len() != frames) {
            return Err(tl!("An edit changed one channel's length; every channel must stay as long as the others").to_string());
        }
        if self.out_path.trim().is_empty() {
            return Err(tl!("Type a file path to export to").to_string());
        }
        let n = src.channels.len();
        let inter: Vec<f32> = (0..frames).flat_map(|i| src.channels.iter().map(move |c| c.get(i).copied().unwrap_or(0.0))).collect();
        let markers: Vec<Marker> =
            src.markers.iter().map(|(t, name)| Marker { frame: (t * f64::from(src.sample_rate)).round().max(0.0) as u64, name: name.clone() }).collect();
        let genre = src.info.get("IGNR").cloned().unwrap_or_default();
        let (cat, sub) = genre.split_once('-').unwrap_or((genre.as_str(), ""));
        let mut meta = Metadata::now(&src.title, Category::new(cat, sub));
        meta.description = src.description.chars().filter(|c| !c.is_control()).take(1000).collect();
        if let Some(a) = src.info.get("IART") {
            meta.creator = a.clone();
        }
        if let Some(k) = src.info.get("IKEY") {
            meta.keywords = k.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(64).collect();
        }
        let bytes = wide_wav::write(&inter, n as u16, src.sample_rate, craft_audio::pcm_export::SampleFormat::Float32, &markers, Some(&meta))?;
        let mut path = std::path::PathBuf::from(self.out_path.trim());
        if path.extension().is_none() {
            path.set_extension("wav");
        }
        craft_atomic::atomic_write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }
}

/// The wide-file strip of the Spectrogram.
pub fn strip(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let (mut open, mut export, mut add, mut switch, mut go, mut remove) = (false, false, false, None, None, None);
    ui.horizontal_wrapped(|ui| {
        crate::browse::path_row(ui, tl!("Audio file"), tl!("Path of a WAV, FLAC, MP3 or other audio file"), &mut app.wide.path, crate::browse::Pick::Open);
        open = ui.button(tl!("Open File")).on_hover_text(tl!("Open a file of any channel count and rate to edit, channel by channel")).clicked();
        let Some(src) = &mut app.wide.src else { return };
        crate::toolbar::rule(ui);
        let n = src.channels.len();
        let shown = channel_name(n, app.wide.channel);
        egui::ComboBox::from_label(tl!("Channel")).selected_text(shown).show_ui(ui, |ui| {
            for i in 0..n {
                if ui.selectable_label(i == app.wide.channel, channel_name(n, i)).clicked() {
                    switch = Some(i);
                }
            }
        });
        ui.label(egui::RichText::new(tlf!("{name}: {rate} Hz, {count} channels", name = src.name, rate = src.sample_rate, count = n)).color(pal.weak));
        let l = ui.label(egui::RichText::new(tl!("Title")).color(pal.weak));
        ui.add(egui::TextEdit::singleline(&mut src.title).desired_width(120.0)).labelled_by(l.id);
        let l = ui.label(egui::RichText::new(tl!("Description")).color(pal.weak));
        ui.add(egui::TextEdit::singleline(&mut src.description).desired_width(160.0)).labelled_by(l.id);
    });
    if app.wide.src.is_some() {
        ui.horizontal_wrapped(|ui| {
            let l = ui.label(egui::RichText::new(tl!("Marker name")).color(pal.weak));
            ui.add(egui::TextEdit::singleline(&mut app.wide.marker_name).desired_width(100.0)).labelled_by(l.id);
            add = ui.button(tl!("Add Marker")).on_hover_text(tl!("A marker at the selection's start, or the playhead")).clicked();
            if let Some(src) = &app.wide.src
                && !src.markers.is_empty()
            {
                egui::ComboBox::from_label(tl!("Markers")).selected_text(tlf!("{count} markers", count = src.markers.len())).show_ui(ui, |ui| {
                    for (k, (t, name)) in src.markers.iter().enumerate() {
                        if ui.selectable_label(false, format!("{name} ({t:.2} s)")).clicked() {
                            go = Some(k);
                        }
                    }
                });
                if ui.button(tl!("Remove Last Marker")).clicked() {
                    remove = Some(src.markers.len() - 1);
                }
            }
            crate::toolbar::rule(ui);
            crate::browse::path_row(ui, tl!("Write to"), tl!("Path of a WAV file"), &mut app.wide.out_path, crate::browse::Pick::Save);
            export = ui.button(tl!("Write File")).on_hover_text(tl!("Write every channel with its edits, the rate, the markers and the title")).clicked();
        });
    }
    if open {
        app.status = match app.wide.open(&mut app.spectral) {
            Ok(m) => m,
            Err(e) => tlf!("Not opened: {error}", error = e),
        };
    }
    if let Some(i) = switch {
        app.wide.switch(i, &mut app.spectral);
        app.status = tlf!("Editing {channel}", channel = channel_name(app.wide.src.as_ref().map_or(1, |s| s.channels.len()), i));
    }
    if add && let Some(src) = &mut app.wide.src {
        let at = app.spectral.selection.as_ref().map(|s| s.start).or(app.spectral.playback.position()).unwrap_or(0.0);
        let name = if app.wide.marker_name.trim().is_empty() {
            tlf!("Marker {n}", n = src.markers.len() + 1)
        } else {
            weavecraft_core::clean_name(app.wide.marker_name.trim())
        };
        if src.markers.len() < wide_wav::MAX_MARKERS {
            src.markers.push((at, name));
            src.markers.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
    }
    if let Some(k) = go
        && let Some((t, _)) = app.wide.src.as_ref().and_then(|s| s.markers.get(k)).cloned()
    {
        app.spectral.marker = Some(t);
        app.spectral.follow = false;
        app.spectral.start = (t - 1.0).max(0.0);
    }
    if let Some(k) = remove
        && let Some(src) = &mut app.wide.src
        && k < src.markers.len()
    {
        src.markers.remove(k);
    }
    if export {
        app.status = match app.wide.export(&app.spectral) {
            Ok(p) => tlf!("Wrote {file}", file = p.display()),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
}

/// The markers' times and names, for the picture.
pub fn markers(app: &WeaveApp) -> Vec<(f64, String)> {
    app.wide.src.as_ref().map(|s| s.markers.clone()).unwrap_or_default()
}
