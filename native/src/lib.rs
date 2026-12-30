//! danmo-work native desktop shell.
//!
//! This crate is product UI: it composes shared components from `danmo-ui` and
//! consumes the existing `/api/v1` control plane. It never changes the engine.

pub mod api;
pub mod app;
pub mod attach;
pub mod backend;
pub mod browser_live;
pub mod i18n;
pub mod material;
pub mod modules;
pub mod plan;
pub mod prefs;
mod settings;
pub mod terminal;
pub mod trajectory;
pub mod updater;
pub mod widgets;

pub use app::NativeApp;

/// Product icon embedded from the native packaging assets.
///
/// Packaged `.app` bundles get the icon from `Info.plist`; `make dev` runs the
/// bare binary from `cargo run`, so eframe must apply the same icon at runtime
/// for the macOS Dock / Windows taskbar.
fn app_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../packaging/icons/128x128@2x.png"))
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Some(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}

/// Run the native desktop shell.
pub fn run() -> eframe::Result {
    // Support path: apply an already-downloaded update archive and restart.
    // Restricted to the temp dir (where the updater stages downloads) so this
    // is not a general "install any bundle" switch.
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).map(String::as_str) == Some("--apply-update") {
        let Some(path) = argv.get(2).map(std::path::PathBuf::from) else {
            eprintln!("usage: danmo-work-native --apply-update <artifact>");
            std::process::exit(2);
        };
        // Temp on macOS is /var/folders/…/T; /tmp is the usual hand-off spot.
        let allowed = path.starts_with(std::env::temp_dir()) || path.starts_with("/tmp");
        if !allowed {
            eprintln!(
                "refusing to apply an update outside the temp directory: {}",
                path.display()
            );
            std::process::exit(2);
        }
        if let Err(error) = updater::apply(&path) {
            eprintln!("update failed: {error}");
            std::process::exit(1);
        }
    }

    // A packaged build ships its own Rust backend; dev builds usually already have
    // one on :7801 (BACKEND_URL / WORK_EXTERNAL_BACKEND skip the spawn).
    backend::start();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 860.0])
        .with_min_inner_size([980.0, 640.0])
        .with_title("Danmo Work · Native");
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    }
    // macOS keeps its native traffic lights and transparent titlebar; the app
    // titlebar row is drawn underneath them. Other platforms are borderless and
    // draw their own caption buttons. A system material needs a transparent
    // surface; Linux stays opaque.
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        .with_titlebar_buttons_shown(true)
        .with_transparent(true);
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport
        .with_decorations(false)
        .with_transparent(material::SUPPORTED);
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    material::configure(&mut options);
    let result = eframe::run_native(
        "Danmo Work · Native",
        options,
        Box::new(|cc| Ok(Box::new(NativeApp::with_window(cc)))),
    );
    // Stop the sidecar (process group + pidfile) once the window is gone.
    backend::shutdown();
    result
}
