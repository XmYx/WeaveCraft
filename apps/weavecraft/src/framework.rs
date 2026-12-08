//! The craft-ui runtime, hosted from WeaveCraft's own eframe `App` (craft-libs
//! docs/craft-framework.md §2.2), as the other ArtCraft apps host it: [`install`] once when the
//! window is created, [`WeaveApp::before_input`] in `raw_input_hook`, [`WeaveApp::close_path`]
//! last in `logic`, and [`before_ui`] first in `ui`. Tests install with [`install_headless`].

use std::sync::{Arc, OnceLock};

use craft_host::target::ShellInfo;
use craft_host::{AppInfo, Host};
use craft_ui::fonts::{I18nScripts, SystemFonts, UiFonts};
use craft_ui::runtime::env::{RootEnv, Scale};
use craft_ui::runtime::frame::{FrameInput, FrameOutput};
use craft_ui::shell::embed::{self, CloseDecision};
use craft_window::system::WindowSystem;

use crate::app::WeaveApp;

/// Each pass of the root window, first in `App::ui`.
pub use craft_ui::shell::embed::before_ui;

static SCRIPTS: I18nScripts = I18nScripts;

fn ui_fonts() -> UiFonts<'static> {
    UiFonts::new(&SCRIPTS).system_fonts(SystemFonts::Off)
}

fn install_with(ctx: &egui::Context, shell: ShellInfo, windows: Arc<dyn WindowSystem>) -> Result<(), String> {
    let spec = craft_ui::InstallSpec::new(shell, windows).app_id(crate::APP_ID);
    embed::install(ctx, spec, &ui_fonts()).map(drop).map_err(|error| format!("the UI runtime could not be installed: {error}"))
}

/// Installs the runtime on the desktop window's context, once, before the first pass.
pub fn install(ctx: &egui::Context) -> Result<(), String> {
    let shell = ShellInfo::default().backend(craft_host::target::Backend::from_env());
    install_with(ctx, shell, Arc::new(craft_window::system::SystemWindows))
}

/// Installs the runtime on a context with no native window (tests).
#[cfg(test)]
pub fn install_headless(ctx: &egui::Context) {
    if let Err(error) = install_with(ctx, ShellInfo::default(), Arc::new(craft_window::system::NoWindows)) {
        log::debug!("{error}");
    }
}

/// The kittest harness builder every UI test starts from.
#[cfg(test)]
pub fn kittest<State>() -> egui_kittest::HarnessBuilder<State> {
    egui_kittest::Harness::builder().with_context_setup(install_headless)
}

/// Who WeaveCraft is to the framework: its id names its section of a suite theme
/// (`apps.weavecraft`) and its name shows in the framework's dialogs.
/// Its file service shows the system's file panels for the Browse… buttons (`browse.rs`).
pub(crate) fn host() -> Arc<Host> {
    static HOST: OnceLock<Arc<Host>> = OnceLock::new();
    HOST.get_or_init(|| {
        Arc::new(
            Host::builder(AppInfo { id: crate::theme::APP_ID, name: "WeaveCraft", version: env!("CARGO_PKG_VERSION") }).files(crate::browse::service()).build(),
        )
    })
    .clone()
}

impl WeaveApp {
    /// The framework's part of `App::raw_input_hook`, once per frame before the first pass.
    pub fn before_input(&mut self, ctx: &egui::Context) {
        let scale = ctx.zoom_factor();
        embed::before_input(ctx, |output| self.frame_input(output, scale));
    }

    /// The theme and mode WeaveCraft shows, so the framework's components (the dock's tabs and
    /// menus) match WeaveCraft's own widgets.
    fn frame_input(&mut self, _output: FrameOutput, scale: f32) -> FrameInput {
        let mode = if self.light { craft_theme::Mode::Light } else { craft_theme::Mode::Dark };
        let mut root = RootEnv::new().mode(mode).scale(Scale::new(scale));
        if let Some(def) = self.theme.def(self.light) {
            root = root.library_theme(Arc::new(def.clone()));
        }
        FrameInput::new(root).host(host())
    }

    /// The framework's part of `App::logic`: the root window's close path.
    pub fn close_path(&mut self, ctx: &egui::Context) {
        // the panel arrangements are written before the window can go
        if ctx.input(|i| i.viewport().close_requested()) {
            self.docks.flush(true);
        }
        embed::logic(ctx, || if self.wants_to_hold_close() { CloseDecision::Hold } else { CloseDecision::Close });
    }
}
