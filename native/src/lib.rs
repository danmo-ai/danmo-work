//! danmo-work native desktop shell.
//!
//! This crate is product UI: it composes shared components from `danmo-ui` and
//! consumes the existing `/api/v1` control plane. It never changes the engine.

pub mod api;
pub mod app;
pub mod attach;
pub mod browser_live;
pub mod i18n;
pub mod modules;
pub mod plan;
pub mod prefs;
pub mod terminal;
pub mod trajectory;
pub mod widgets;

pub use app::NativeApp;

/// Run the native desktop shell.
pub fn run() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 860.0])
        .with_min_inner_size([980.0, 640.0])
        .with_title("Danmo Work · Native");
    // macOS keeps its native traffic lights and transparent titlebar; the app
    // titlebar row is drawn underneath them. Other platforms are borderless and
    // draw their own caption buttons.
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        .with_titlebar_buttons_shown(true);
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport.with_decorations(false);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Danmo Work · Native",
        options,
        Box::new(|cc| Ok(Box::new(NativeApp::new(&cc.egui_ctx)))),
    )
}
