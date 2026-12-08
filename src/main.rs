#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use maa_5771::{
    app::Maa5771App,
    config::{UiSettings, UserConfig},
    paths::AppPaths,
};

fn main() -> eframe::Result {
    let paths = AppPaths::resolve();
    install_panic_hook(&paths.crash_log_path());

    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("内嵌图标解码失败");

    let saved_ui = UserConfig::load_or_default(&paths.config_path())
        .map(|cfg| cfg.ui)
        .unwrap_or_default();
    let initial_size = saved_ui.resolved_window_size();

    // Default width (1180) intentionally exceeds `art::PORTRAIT_MIN_PANEL_WIDTH` (1000)
    // so the character portrait band is visible right out of the box.
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(initial_size)
            .with_min_inner_size(UiSettings::MIN_WINDOW_SIZE)
            .with_decorations(saved_ui.native_titlebar)
            .with_icon(icon)
            .with_title("Make 5771 Great Again · MAA"),
        ..Default::default()
    };

    eframe::run_native(
        "Make 5771 Great Again · MAA",
        options,
        Box::new(move |cc| Ok(Box::new(Maa5771App::new(cc, paths)))),
    )
}

/// Writes panic details to `crash.log` next to the project root / executable so
/// Windows GUI crashes (which have no attached console) leave a diagnostic trace.
fn install_panic_hook(log_path: &std::path::Path) {
    let log_path = log_path.to_path_buf();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<unknown>");
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "<unknown location>".to_owned());
        let line = format!(
            "{} PANIC at {location}: {payload}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );
        eprint!("{line}");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
    }));
}
