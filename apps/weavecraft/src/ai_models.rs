//! The **AI Models** window (File ▸ AI Models…): every model in the catalogue with its status,
//! licence and source. A restricted model (research-only, non-commercial, use-based or custom
//! terms) shows its licence, its link and its key restrictions; it downloads only after the box
//! "I have read this licence and accept it for this model" is ticked and **Accept Licence**
//! pressed, which records who accepted it and when (`model-licences.json` in the settings
//! folder). **Withdraw** takes the acceptance back. Nothing downloads unasked: **Download** asks
//! for each model on its own. The command line and the MCP server still never accept a licence.

use egui::Ui;
use weavecraft_ai::{LicenceBook, ModelCard, ModelStatus};

use crate::app::WeaveApp;
use crate::state::Job;

/// What the window remembers: the restricted model whose licence box is ticked.
#[derive(Debug, Default)]
pub struct AiModelsUi {
    pub ticked: Option<&'static str>,
}

/// Records that the user accepted `card`'s licence in the book at `path`.
pub fn accept(card: &ModelCard, path: &std::path::Path, who: &str) -> Result<(), String> {
    let mut book = LicenceBook::load(path);
    book.accept(card, who);
    book.save(path).map_err(|e| e.to_string())
}

/// Withdraws the acceptance of `card`'s licence from the book at `path`.
pub fn withdraw(card: &ModelCard, path: &std::path::Path) -> Result<(), String> {
    let mut book = LicenceBook::load(path);
    book.withdraw(card);
    book.save(path).map_err(|e| e.to_string())
}

fn status_words(s: &ModelStatus, card: &ModelCard) -> String {
    match s {
        ModelStatus::Ready => tl!("ready").to_string(),
        ModelStatus::Missing { .. } => tlf!("not downloaded, {size} MB", size = card.megabytes()),
        ModelStatus::NoStore => tl!("no model folder").to_string(),
        ModelStatus::NeedsLicence => tl!("licence not accepted").to_string(),
        ModelStatus::NoEngine => tl!("no engine in this build").to_string(),
        ModelStatus::Refused(why) => tlf!("not offered: {why}", why = why),
    }
}

/// The window's body. Returns whether it asked to close.
pub fn body(app: &mut WeaveApp, ui: &mut Ui) -> bool {
    let pal = app.theme.palette(app.light);
    let rt = weavecraft_ai::runtime();
    let store = rt.store();
    let book_path = store.as_ref().and_then(|s| s.licences_path().map(std::path::Path::to_path_buf));
    let book = book_path.as_deref().map(LicenceBook::load).unwrap_or_default();
    let busy = app.ui.models_job.is_some();
    let mut close = false;
    ui.label(egui::RichText::new(tl!("Nothing is downloaded until you say so. Restricted models need their licence accepted here first.")).color(pal.weak));
    egui::ScrollArea::vertical().max_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
        for card in weavecraft_ai::catalog() {
            let status = rt.status(card);
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tl!(card.label)).strong().color(pal.text));
            ui.label(egui::RichText::new(format!("{} · {} · {}", status_words(&status, card), card.licence_label(), card.source)).color(pal.weak));
            if card.restricted() {
                if !card.restrictions.is_empty() {
                    ui.label(tlf!("Restricted: {terms}", terms = card.restrictions));
                }
                ui.hyperlink_to(tlf!("Read the {licence} licence", licence = card.licence), card.licence_url);
                let accepted = book.accepted(card).cloned();
                match (&accepted, &book_path) {
                    (Some(a), Some(path)) => {
                        ui.horizontal(|ui| {
                            ui.label(tlf!("Accepted by {who} on {when}", who = a.accepted_by, when = a.accepted_at));
                            if ui
                                .add_enabled(!busy, egui::Button::new(tl!("Withdraw")))
                                .on_hover_text(tl!("Take back the acceptance; downloaded files stay until removed"))
                                .clicked()
                            {
                                app.status = match withdraw(card, path) {
                                    Ok(()) => tlf!("Withdrew the licence of {model}", model = tl!(card.label)),
                                    Err(e) => tlf!("Could not withdraw: {error}", error = e),
                                };
                                rt.refresh();
                            }
                        });
                    }
                    (None, Some(path)) => {
                        let mut ticked = app.ui.ai_models.ticked == Some(card.id);
                        if ui.checkbox(&mut ticked, tl!("I have read this licence and accept it for this model")).changed() {
                            app.ui.ai_models.ticked = ticked.then_some(card.id);
                        }
                        if ui.add_enabled(ticked, egui::Button::new(tl!("Accept Licence"))).clicked() {
                            app.status = match accept(card, path, &weavecraft_ai::licence::current_user()) {
                                Ok(()) => tlf!("Accepted the licence of {model}", model = tl!(card.label)),
                                Err(e) => tlf!("Could not record the acceptance: {error}", error = e),
                            };
                            app.ui.ai_models.ticked = None;
                            rt.refresh();
                        }
                    }
                    (_, None) => {
                        ui.label(egui::RichText::new(tl!("No settings folder: a licence cannot be accepted on this system.")).color(pal.warn));
                    }
                }
            }
            if matches!(status, ModelStatus::Missing { .. })
                && let Some(store) = store.clone()
                && ui.add_enabled(!busy, egui::Button::new(tlf!("Download ({size} MB)", size = card.megabytes()))).clicked()
            {
                let card: &'static ModelCard = card;
                app.ui.models_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
                let cancel = app.ui.models_cancel.clone();
                app.ui.models_job = Some(Job::spawn(1, move |progress| {
                    store.agree(card).map_err(|e| e.to_string())?;
                    store.download(card, &|_| {}, &|| !cancel.load(std::sync::atomic::Ordering::Relaxed)).map_err(|e| format!("{}: {e}", card.label))?;
                    progress.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    weavecraft_ai::runtime().refresh();
                    Ok(vec![card.id])
                }));
                app.status = tlf!("Downloading {model}", model = tl!(card.label));
            }
        }
    });
    ui.horizontal(|ui| {
        if busy {
            ui.spinner();
            if ui.button(tl!("Cancel")).clicked() {
                app.ui.models_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        if ui.button(tl!("Close")).clicked() {
            close = true;
        }
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepting_a_restricted_licence_lets_it_download_and_withdrawing_stops_it() {
        let restricted = weavecraft_ai::catalog().iter().find(|c| c.restricted()).expect("the catalogue has a restricted model");
        let dir = std::env::temp_dir().join(format!("weavecraft-licences-{}", std::process::id()));
        let path = dir.join("model-licences.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!LicenceBook::load(&path).allows(restricted));
        accept(restricted, &path, "tester").unwrap();
        let book = LicenceBook::load(&path);
        assert!(book.allows(restricted));
        assert_eq!(book.accepted(restricted).map(|a| a.accepted_by.as_str()), Some("tester"));
        withdraw(restricted, &path).unwrap();
        assert!(!LicenceBook::load(&path).allows(restricted));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
