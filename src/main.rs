// The console window shouldn't open in a release build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use seven_days_to_backup::core::config::Config;
use seven_days_to_backup::core::{log, paths};
use seven_days_to_backup::ui::{BackupApp, theme};

/// The startup window at scale 1.0.
const WINDOW: [f32; 2] = [900.0, 600.0];
/// The narrowest the user can shrink to; `tests/ui.rs` verifies the buttons
/// still appear at this size. Not multiplied by the scale: the minimum size
/// is a floor.
const MIN_WINDOW: [f32; 2] = [640.0, 420.0];

fn main() -> eframe::Result {
    // The handle must stay alive for the app's whole lifetime: when it's
    // dropped, flexi_logger flushes its buffer and closes the file, so
    // subsequent log entries never reach disk.
    let _logger = log::init();

    // The configuration is read here and handed off to `BackupApp`: the window
    // size is determined before the `Context` is set up, so we can't learn the
    // scale from there. Instead of reading twice, we read once and carry it
    // along.
    let config_path = paths::config_file();
    let config = Config::load(&config_path);
    // 1.0 while in automatic mode: the monitor size isn't known yet either.
    // `BackupApp` applies the real scale after the window has opened.
    let scale = config.ui_scale().unwrap_or(1.0);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([WINDOW[0] * scale, WINDOW[1] * scale])
        .with_min_inner_size(MIN_WINDOW)
        .with_title("7 Days To Backup");
    // The icon is cosmetic: if it can't be decoded, the window opens without
    // an icon and the app doesn't crash.
    if let Some(icon) = theme::icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "7DaysToBackup",
        options,
        Box::new(move |cc| {
            Ok(Box::new(BackupApp::with_config(
                &cc.egui_ctx,
                config,
                config_path,
            )))
        }),
    )
}
