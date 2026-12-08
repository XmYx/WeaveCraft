//! The network part of the Devices pane: the one switch that turns all network access off, and
//! the one cloud endpoint and key the cloud model nodes share.
//!
//! The switch and the key are the running app's, not the document's: neither is saved in a
//! document, and the key is never written anywhere (it lives in memory until the app quits, or
//! comes from `WEAVECRAFT_CLOUD_KEY`). Without the window, `--no-network` (CLI) or
//! `WEAVECRAFT_NO_NETWORK=1` turns the network off, and the two environment variables set the cloud.

use egui::Ui;
use weavecraft_ai::remote;

use crate::app::WeaveApp;

/// Text kept between frames for the cloud fields (egui's memory, not the document).
#[derive(Clone, Default)]
struct Fields {
    endpoint: String,
    key: String,
}

/// The network section of the Devices pane.
pub fn section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Network")).strong().color(pal.text));
    let mut on = !weavecraft_core::network::is_off();
    if ui
        .checkbox(&mut on, tl!("Network access"))
        .on_hover_text(tl!("Off: no node, server, projector control, model download or cloud model opens a socket"))
        .changed()
    {
        weavecraft_core::network::set_off(!on);
        app.status = if on { tl!("Network access is on").to_string() } else { tl!("Network access is off: every socket is closed").to_string() };
    }
    ui.add_space(4.0);
    ui.label(egui::RichText::new(tl!("Cloud models")).strong().color(pal.text));
    let id = egui::Id::unique("weavecraft-cloud-fields");
    let mut f: Fields = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Cloud endpoint"));
        ui.add(egui::TextEdit::singleline(&mut f.endpoint).hint_text("https://…").desired_width(260.0)).labelled_by(l.id);
    });
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Cloud key"));
        ui.add(egui::TextEdit::singleline(&mut f.key).password(true).desired_width(260.0)).labelled_by(l.id);
    });
    ui.horizontal(|ui| {
        if ui
            .button(tl!("Use cloud key"))
            .on_hover_text(tl!("Every cloud model node uses this endpoint and key until the app quits; it is never saved"))
            .clicked()
        {
            remote::set_cloud(Some(remote::Cloud { endpoint: f.endpoint.clone(), key: f.key.clone() }));
            f.key.clear();
            app.status = match remote::cloud() {
                Ok(c) => tlf!("Cloud models use {endpoint}", endpoint = c.endpoint),
                Err(e) => tlf!("Cloud models are off: {error}", error = e),
            };
        }
        if ui.button(tl!("Forget cloud key")).clicked() {
            remote::set_cloud(None);
            app.status = tl!("The cloud key is forgotten").to_string();
        }
    });
    let state = match remote::cloud() {
        Ok(c) => tlf!("Cloud models: on ({endpoint})", endpoint = c.endpoint),
        Err(e) => tlf!("Cloud models: off ({reason})", reason = e),
    };
    ui.label(egui::RichText::new(state).color(pal.weak));
    ui.data_mut(|d| d.insert_temp(id, f));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cli;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    /// Focuses the text field labelled `label` and types `text` into it.
    fn type_into(h: &mut Harness<'static, WeaveApp>, label: &str, text: &str) {
        h.get_all_by_label(label).find(|n| matches!(n.accesskit_node().role(), Role::TextInput | Role::PasswordInput)).expect("a text field").focus();
        h.run();
        h.get_all_by_label(label).find(|n| matches!(n.accesskit_node().role(), Role::TextInput | Role::PasswordInput)).expect("a text field").type_text(text);
        h.run();
    }

    #[test]
    fn the_cloud_key_is_entered_in_the_devices_pane_and_never_saved() {
        if std::env::var(remote::CLOUD_KEY_ENV).is_ok() {
            return;
        }
        let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
        let mut h = crate::framework::kittest()
            .with_size(egui::vec2(900.0, 700.0))
            .with_accessibility_check(true)
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut WeaveApp| section(app, ui), app);
        h.run();
        assert!(h.query_all_by_label_contains("Network access").next().is_some());
        type_into(&mut h, "Cloud endpoint", "https://models.example/v1");
        type_into(&mut h, "Cloud key", "test-key-1");
        h.get_by_label("Use cloud key").click();
        h.run();
        let c = remote::cloud();
        remote::set_cloud(None);
        let c = c.unwrap();
        assert_eq!((c.endpoint.as_str(), c.key.as_str()), ("https://models.example/v1", "test-key-1"));
        let status = h.state().status.clone();
        assert!(status.contains("models.example") && !status.contains("test-key-1"), "{status}");
    }
}
