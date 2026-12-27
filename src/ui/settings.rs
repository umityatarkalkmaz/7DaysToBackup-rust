//! Settings window — the counterpart to `settings_dialog.py`.

use egui::Ui;
use std::path::Path;

use crate::core::config::Config;
use crate::core::platform;
use crate::i18n::{Strings, fill1};

/// The width of the settings window.
const WIDTH: f32 = 520.0;

/// The draft state of the settings window.
///
/// Changes are written here, not directly onto [`Config`]. If the user hits
/// Cancel, nothing has changed.
pub struct SettingsState {
    custom_save_path: String,
    /// The draft interface scale. `None` = automatic.
    ///
    /// Since the slider can't operate on an `Option`, this is managed with a
    /// separate checkbox; while the box is checked the value is written to
    /// disk as `0.0`, and [`Config::ui_scale`] reads that as automatic.
    ui_scale: Option<f32>,
    /// The automatic backup interval, in minutes. 0 = off.
    auto_backup_minutes: u32,
    /// The number of backups to keep. 0 = unlimited.
    auto_backup_keep: u32,
    /// The message shown in the window when saving fails.
    error: Option<String>,
}

/// The window's outcome for this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsOutcome {
    /// Stays open.
    Open,
    /// Saved and closed — the caller should refresh its lists.
    Saved,
    /// Closed without any change.
    Dismissed,
}

impl SettingsState {
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            custom_save_path: config.custom_save_path.clone(),
            ui_scale: config.ui_scale(),
            auto_backup_minutes: config.auto_backup_minutes,
            auto_backup_keep: config.auto_backup_keep,
            error: None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        strings: &Strings,
        config: &mut Config,
        config_path: &Path,
    ) -> SettingsOutcome {
        let mut outcome = SettingsOutcome::Open;

        // `set_width` (fixed, not minimum): when only a minimum was given, the
        // long Turkish help text didn't grow the window — it got clipped on
        // the right instead.
        ui.set_width(WIDTH);
        ui.heading(strings.settings_title);
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.label(strings.advanced_settings);
            ui.add_space(4.0);
            ui.label(strings.custom_save_path_label);

            ui.horizontal(|ui| {
                // The width is computed from the remaining space: a fixed
                // value would overflow when the two buttons' text grows
                // longer (on a language change).
                let buttons = 150.0;
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_save_path)
                        .hint_text(strings.custom_save_path_placeholder)
                        .desired_width((ui.available_width() - buttons).max(120.0)),
                );

                if ui.button("...").clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title(strings.select_folder)
                        .pick_folder()
                {
                    self.custom_save_path = folder.to_string_lossy().into_owned();
                }

                if ui.button(strings.open_folder).clicked() {
                    self.open_folder(strings, config);
                }
            });

            ui.add_space(4.0);
            ui.label(egui::RichText::new(strings.custom_save_path_help).weak());
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(strings.auto_backup_label);
                ui.add(egui::DragValue::new(&mut self.auto_backup_minutes).range(0..=1440));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(strings.auto_backup_keep_label);
                ui.add(egui::DragValue::new(&mut self.auto_backup_keep).range(0..=100));
            });
            ui.add_space(4.0);
            ui.label(egui::RichText::new(strings.auto_backup_help).weak());
        });

        ui.add_space(8.0);
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.label(strings.ui_scale_label);
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                let mut automatic = self.ui_scale.is_none();
                if ui.checkbox(&mut automatic, strings.ui_scale_auto).changed() {
                    // When leaving automatic mode, the slider should start
                    // from the currently active scale; jumping to 1.0 would
                    // feel like a step backward to the user.
                    self.ui_scale = if automatic {
                        None
                    } else {
                        Some(ui.ctx().zoom_factor())
                    };
                }

                if let Some(scale) = self.ui_scale.as_mut() {
                    ui.add(egui::Slider::new(scale, 0.75..=2.0).step_by(0.05));
                }
            });

            ui.add_space(4.0);
            ui.label(egui::RichText::new(strings.ui_scale_help).weak());
        });

        if let Some(error) = &self.error {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(error).color(super::theme::STATUS_TEXT));
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button(strings.save).clicked() {
                outcome = self.save(config, config_path, strings);
            }
            if ui.button(strings.cancel).clicked() {
                outcome = SettingsOutcome::Dismissed;
            }
        });

        outcome
    }

    /// Writes the settings.
    ///
    /// If the write fails, the window **does not close**. The decision from
    /// the Python version: closing as if an unsaved setting were saved is
    /// silent data loss.
    fn save(
        &mut self,
        config: &mut Config,
        config_path: &Path,
        strings: &Strings,
    ) -> SettingsOutcome {
        let path = self.custom_save_path.trim().to_string();
        // 0.0 = automatic; that's the `Config::ui_scale` contract.
        let scale = self.ui_scale.unwrap_or(0.0);
        let previous = std::mem::replace(&mut config.custom_save_path, path.clone());
        let previous_scale = std::mem::replace(&mut config.ui_scale, scale);
        let previous_minutes =
            std::mem::replace(&mut config.auto_backup_minutes, self.auto_backup_minutes);
        let previous_keep = std::mem::replace(&mut config.auto_backup_keep, self.auto_backup_keep);

        match config.save(config_path) {
            Ok(()) => {
                log::info!(
                    "Settings saved. custom_save_path={path:?} ui_scale={scale} \
                     auto_backup_minutes={} auto_backup_keep={}",
                    self.auto_backup_minutes,
                    self.auto_backup_keep
                );
                self.error = None;
                SettingsOutcome::Saved
            }
            Err(error) => {
                // Also roll back the in-memory value: a setting that didn't
                // make it to disk shouldn't appear in effect anywhere else
                // in the app.
                config.custom_save_path = previous;
                config.ui_scale = previous_scale;
                config.auto_backup_minutes = previous_minutes;
                config.auto_backup_keep = previous_keep;
                log::error!("Could not save the settings: {error}");
                self.error = Some(strings.settings_save_failed.to_string());
                SettingsOutcome::Open
            }
        }
    }

    /// Opens the save folder in the system's file manager.
    ///
    /// Python branched by hand between `os.startfile` / `xdg-open` / `open`
    /// here; the `open` crate does the same job in a single call.
    fn open_folder(&mut self, strings: &Strings, config: &Config) {
        let typed = self.custom_save_path.trim();
        let path = if !typed.is_empty() && Path::new(typed).is_dir() {
            std::path::PathBuf::from(typed)
        } else {
            platform::saves_path(config)
        };

        if !path.exists() {
            log::warn!(
                "Could not open the folder, no such path: {}",
                path.display()
            );
            self.error = Some(fill1(strings.path_not_found, path.display()));
            return;
        }

        // Launching the file manager can fail in many ways (no xdg-open, no
        // desktop session, the OS refuses); all of them are reported to the
        // user, and the window doesn't crash.
        match open::that_detached(&path) {
            Ok(()) => log::info!("Opened folder: {}", path.display()),
            Err(error) => {
                log::error!("Could not open the folder: {error}");
                self.error = Some(fill1(strings.open_failed, error));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn starts_from_the_current_configuration() {
        let config = Config {
            custom_save_path: "/tmp/saves".to_string(),
            language: "en".to_string(),
            ..Default::default()
        };
        assert_eq!(SettingsState::new(&config).custom_save_path, "/tmp/saves");
    }

    #[test]
    fn saving_trims_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut config = Config::default();
        let mut state = SettingsState::new(&config);
        state.custom_save_path = "  /tmp/saves  ".to_string();

        let outcome = state.save(&mut config, &path, Lang::Tr.strings());

        assert_eq!(outcome, SettingsOutcome::Saved);
        assert_eq!(config.custom_save_path, "/tmp/saves");
        assert_eq!(Config::load(&path).custom_save_path, "/tmp/saves");
    }

    #[test]
    fn a_failed_save_keeps_the_dialog_open_and_rolls_back() {
        // There's a file in place of the parent directory; the write must fail.
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();

        let mut config = Config {
            custom_save_path: "/original".to_string(),
            language: String::new(),
            ..Default::default()
        };
        let mut state = SettingsState::new(&config);
        state.custom_save_path = "/new".to_string();

        let outcome = state.save(
            &mut config,
            &blocker.join("config.json"),
            Lang::Tr.strings(),
        );

        assert_eq!(outcome, SettingsOutcome::Open);
        assert!(state.error.is_some());
        // A setting that didn't make it to disk shouldn't take effect in memory either.
        assert_eq!(config.custom_save_path, "/original");
    }

    #[test]
    fn an_empty_path_is_stored_as_auto_detect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut config = Config {
            custom_save_path: "/tmp/old".to_string(),
            language: String::new(),
            ..Default::default()
        };
        let mut state = SettingsState::new(&config);
        state.custom_save_path = "   ".to_string();

        assert_eq!(
            state.save(&mut config, &path, Lang::Tr.strings()),
            SettingsOutcome::Saved
        );
        assert_eq!(config.custom_save_path, "");
    }
}
