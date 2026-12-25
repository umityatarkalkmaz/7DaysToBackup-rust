//! Main window.
//!
//! The counterpart of `window.py`, but immediate-mode. Since widgets aren't
//! persistent objects, there's no equivalent of Python's `_retranslate_ui()`
//! step; in exchange, the responsibility of "rescanning the disk every frame"
//! falls to us (see [`BackupApp::rescan_maps`]).

use egui::{Context, Id, RichText, Ui};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::core::config::Config;
use crate::core::ops::{self, PathKind};
use crate::core::platform;
use crate::i18n::{Lang, Strings, fill1};
use crate::task::{self, Outcome, TaskHandle, TaskKind};
use crate::ui::settings::{SettingsOutcome, SettingsState};
use crate::ui::theme;

/// Fixed width of the dialog windows.
///
/// `set_min_width` isn't enough: if the text is wider, the modal doesn't grow
/// and the overflow gets clipped. `set_width` sets both the minimum and the
/// maximum, so the text wraps instead. Long texts like the app title were
/// dropped from the windows; egui modals have no title bar, and Python's
/// `QMessageBox` title didn't live in the window body either, but in its frame.
const DIALOG_WIDTH: f32 = 420.0;

/// The action to run once confirmed.
enum PendingAction {
    Delete(Vec<PathBuf>),
    DeleteBackup(PathBuf),
    /// Restore: (backup, save, timestamp).
    ///
    /// The timestamp is captured at the moment of confirmation so the safety
    /// name doesn't drift if the user leaves the window open. The actual safety
    /// name is computed in the worker thread inside `catch_unwind`'s scope.
    Restore(PathBuf, PathBuf, String),
}

/// Windows of which at most one can be open at a time.
enum Dialog {
    Info(String),
    Error(String),
    Confirm { text: String, action: PendingAction },
    Settings(Box<SettingsState>),
}

pub struct BackupApp {
    config_path: PathBuf,
    config: Config,
    lang: Lang,

    /// The resolved save root.
    ///
    /// `platform::saves_path` makes a `stat` call (to check whether the
    /// custom path is valid) and resolves the home directory when the custom
    /// path is empty; neither belongs on the paint path. The value is kept
    /// here and refreshed only at scan time — the same refresh rule as the
    /// lists, see [`BackupApp::rescan_maps`].
    saves_root: PathBuf,

    maps: Vec<String>,
    selected_map: Option<usize>,
    /// The real saves — with backups filtered out.
    saves: Vec<String>,
    /// Indices of the selected saves.
    ///
    /// Multi-selection: backup, delete and export can operate on several
    /// saves at once. `BTreeSet` keeps them sorted, so operations proceed in
    /// list order and progress stays readable.
    selected_saves: std::collections::BTreeSet<usize>,
    /// Where the range selection with `Shift` started.
    save_anchor: Option<usize>,

    /// All backups of the selected map; which save each belongs to is in its name.
    ///
    /// Backups live in the same folder as the saves (so the game can see them
    /// as saves), so a single scan produces both lists at once.
    all_backups: Vec<(String, ops::BackupName)>,
    /// Backups of the selected save, newest first. The filtered form of `all_backups`.
    backups: Vec<(String, ops::BackupName)>,
    selected_backup: Option<usize>,

    /// The explanation shown when the save folder can't be found.
    ///
    /// Python deliberately shows this in an inline label instead of a modal:
    /// startup shouldn't be blocked by a window the user can't yet act on.
    status: Option<String>,

    task: Option<TaskHandle>,
    dialog: Option<Dialog>,

    /// The time of the next automatic backup. `None` if it's disabled.
    next_auto_backup: Option<std::time::Instant>,
    /// Whether the currently running task is automatic.
    ///
    /// An automatic backup doesn't open a modal: no window should pop up in
    /// front of the user while they're playing. The result is written to the
    /// status line instead.
    task_is_automatic: bool,

    /// The destination of the most recent export.
    ///
    /// The success message should say where the file was written. The actual
    /// path is computed in the worker thread after `unique_path` resolves
    /// conflicts, so it's stored in this shared slot and read back when
    /// reporting the result.
    last_export: Arc<Mutex<Option<PathBuf>>>,
}

impl BackupApp {
    /// The single constructor that takes the configuration from outside.
    ///
    /// There used to also be a `new(cc)` that read the configuration itself;
    /// now that `main` already has to read the file to determine the window
    /// size, a second read would be pointless. The UI tests go through the
    /// same door too: an instance can be set up without ever touching the
    /// real user directory.
    #[must_use]
    pub fn with_config(ctx: &Context, config: Config, config_path: PathBuf) -> Self {
        ctx.set_fonts(theme::fonts());
        ctx.set_visuals(theme::dark_visuals());
        ctx.set_zoom_factor(config.ui_scale().unwrap_or_else(|| auto_zoom(ctx)));
        let lang = Lang::from_code(&config.language);

        let mut app = Self {
            saves_root: platform::saves_path(&config),
            config_path,
            config,
            lang,
            maps: Vec::new(),
            selected_map: None,
            saves: Vec::new(),
            selected_saves: std::collections::BTreeSet::new(),
            save_anchor: None,
            all_backups: Vec::new(),
            backups: Vec::new(),
            selected_backup: None,
            status: None,
            task: None,
            dialog: None,
            next_auto_backup: None,
            task_is_automatic: false,
            last_export: Arc::new(Mutex::new(None)),
        };
        app.rescan_maps();
        app
    }

    fn strings(&self) -> &'static Strings {
        self.lang.strings()
    }

    // --------------------------------------------------------------- lists

    /// Rescans the map list.
    ///
    /// **This is not called from the paint function.** Since egui repaints
    /// every frame, calling it there would mean 60 `read_dir` calls per
    /// second; the app would lock up on a save folder on a network drive.
    /// The lists are kept in state and refreshed only at these moments:
    /// startup, a settings change, a map selection, and a finished task.
    pub fn rescan_maps(&mut self) {
        let previous = self.selected_map_name().map(str::to_string);
        // The only place that refreshes the root: the custom path may have
        // changed or become invalid.
        self.saves_root = platform::saves_path(&self.config);

        if !self.saves_root.is_dir() {
            self.status = Some(fill1(
                self.strings().saves_missing,
                self.saves_root.display(),
            ));
            self.maps.clear();
            self.saves.clear();
            self.all_backups.clear();
            self.backups.clear();
            self.selected_map = None;
            self.selected_saves.clear();
            self.save_anchor = None;
            self.selected_backup = None;
            return;
        }

        self.status = None;
        self.maps = read_dir_names(&self.saves_root);
        self.selected_map = previous.and_then(|name| index_of(&self.maps, &name));
        self.rescan_saves();
    }

    /// Refreshes the save list of the selected map.
    ///
    /// Preserved by selection name. Python called `load_saves()` inside
    /// `finish()` and dropped the selection; after a backup, the user had to
    /// reselect the same save. After a delete, the name is already gone, so
    /// the selection clears itself.
    pub fn rescan_saves(&mut self) {
        let previous: Vec<String> = self.selected_save_names().map(str::to_string).collect();
        self.saves.clear();
        self.all_backups.clear();
        self.selected_saves.clear();
        self.save_anchor = None;

        if let Some(map) = self.selected_map_name() {
            let path = self.saves_root.join(map);
            if path.is_dir() {
                // One scan, two lists: backups live in the same folder as the saves.
                for name in read_dir_names(&path) {
                    match ops::parse_backup_name(&name) {
                        Some(parsed) => self.all_backups.push((name, parsed)),
                        None => self.saves.push(name),
                    }
                }
            }
        }

        // Preserved by selection names: a deleted save drops out on its own,
        // the rest stay selected.
        self.selected_saves = previous
            .iter()
            .filter_map(|name| index_of(&self.saves, name))
            .collect();
        self.refresh_backups();
    }

    /// Filters the selected save's backups and sorts them newest first.
    ///
    /// Preserved by selection name, the same rule as the save list: when a
    /// backup is taken and the list refreshes, the entry the user selected
    /// shouldn't shift out from under them.
    fn refresh_backups(&mut self) {
        let previous = self.selected_backup_name().map(str::to_string);
        self.backups.clear();
        self.selected_backup = None;

        let Some(save) = self.selected_save_name() else {
            return;
        };
        self.backups = self
            .all_backups
            .iter()
            .filter(|(_, parsed)| parsed.save == save)
            .cloned()
            .collect();
        // Newest first: the most recently taken backup at the top.
        self.backups
            .sort_by_key(|(_, parsed)| std::cmp::Reverse(parsed.taken_at));

        self.selected_backup = previous.and_then(|name| {
            self.backups
                .iter()
                .position(|(dir_name, _)| *dir_name == name)
        });
    }

    fn selected_backup_name(&self) -> Option<&str> {
        self.selected_backup
            .and_then(|index| self.backups.get(index))
            .map(|(dir_name, _)| dir_name.as_str())
    }

    /// The full path of the selected backup.
    fn selected_backup_path(&self) -> Option<PathBuf> {
        let map = self.selected_map_name()?;
        Some(self.saves_root.join(map).join(self.selected_backup_name()?))
    }

    fn selected_map_name(&self) -> Option<&str> {
        self.selected_map
            .and_then(|index| self.maps.get(index))
            .map(String::as_str)
    }

    /// Names of the selected saves, in list order.
    fn selected_save_names(&self) -> impl Iterator<Item = &str> {
        self.selected_saves
            .iter()
            .filter_map(|index| self.saves.get(*index))
            .map(String::as_str)
    }

    /// Its name, if **exactly one** save is selected.
    ///
    /// The backup history belongs to a single save; with several saves
    /// selected, whose history to show would be ambiguous, so the history
    /// stays empty.
    fn selected_save_name(&self) -> Option<&str> {
        let mut names = self.selected_save_names();
        let only = names.next()?;
        names.next().is_none().then_some(only)
    }

    /// Full paths of the selected saves.
    fn selected_save_paths(&self) -> Vec<PathBuf> {
        let Some(map) = self.selected_map_name() else {
            return Vec::new();
        };
        let root = self.saves_root.join(map);
        self.selected_save_names()
            .map(|save| root.join(save))
            .collect()
    }

    /// Full path of the single selected save. For the restore destination.
    fn selected_save_path(&self) -> Option<PathBuf> {
        let map = self.selected_map_name()?;
        let save = self.selected_save_name()?;
        Some(self.saves_root.join(map).join(save))
    }

    // ------------------------------------------------------------- task text

    fn progress_text(&self, kind: TaskKind) -> &'static str {
        let strings = self.strings();
        match kind {
            TaskKind::Backup => strings.backup_progress,
            TaskKind::Delete => strings.delete_progress,
            TaskKind::Export => strings.export_progress,
            TaskKind::Import => strings.import_progress,
            TaskKind::Restore => strings.restore_progress,
        }
    }

    fn error_text(&self, kind: TaskKind) -> &'static str {
        let strings = self.strings();
        match kind {
            TaskKind::Backup => strings.backup_error,
            TaskKind::Delete => strings.delete_error,
            TaskKind::Export => strings.export_error,
            TaskKind::Import => strings.import_error,
            TaskKind::Restore => strings.restore_error,
        }
    }

    // ---------------------------------------------------------------- operations

    fn poll_task(&mut self) {
        let Some(handle) = self.task.as_mut() else {
            return;
        };
        let Some(outcome) = handle.poll() else {
            return;
        };
        let kind = handle.kind();

        self.task = None;
        // Backups come from the same folder as the save list; one scan
        // refreshes both. The history must be up to date after a restore or
        // a backup deletion.
        self.rescan_saves();

        let strings = self.strings();

        if std::mem::take(&mut self.task_is_automatic) {
            // The result of an automatic backup doesn't open a modal; not
            // even on error, because stealing focus during gameplay is more
            // disruptive than a missed backup.
            self.status = Some(match outcome {
                Outcome::Success(_) => fill1(strings.auto_backup_done, now_label()),
                Outcome::Cancelled => strings.cancelled.to_string(),
                Outcome::Error(error) => {
                    log::error!("Automatic backup failed: {error}");
                    format!(
                        "{}: {}",
                        strings.backup_error,
                        self.lang.describe_error(&error)
                    )
                }
            });
            return;
        }

        self.dialog = Some(match outcome {
            Outcome::Success(TaskKind::Backup) => Dialog::Info(strings.backup_success.to_string()),
            Outcome::Success(TaskKind::Delete) => Dialog::Info(strings.delete_success.to_string()),
            Outcome::Success(TaskKind::Export) => Dialog::Info({
                let path_str = self
                    .last_export
                    .lock()
                    .ok()
                    .and_then(|guard| guard.as_ref().map(|p| p.display().to_string()))
                    .unwrap_or_default();
                fill1(strings.export_success, path_str)
            }),
            Outcome::Success(TaskKind::Import) => Dialog::Info(strings.import_success.to_string()),
            Outcome::Success(TaskKind::Restore) => {
                Dialog::Info(strings.restore_success.to_string())
            }
            Outcome::Cancelled => Dialog::Info(strings.cancelled.to_string()),
            Outcome::Error(error) => {
                log::error!("{kind:?} failed: {error}");
                Dialog::Error(format!(
                    "{}\n\n{}",
                    self.error_text(kind),
                    self.lang.describe_error(&error)
                ))
            }
        });
    }

    fn start(
        &mut self,
        ctx: &Context,
        kind: TaskKind,
        cancellable: bool,
        work: impl FnOnce(&dyn ops::ProgressSink) -> Result<(), crate::core::OpError> + Send + 'static,
    ) {
        self.task = Some(task::spawn(kind, cancellable, &wake(ctx), work));
    }

    /// Paths of the selected saves; opens an error window if none are selected.
    fn require_selection(&mut self) -> Vec<PathBuf> {
        let paths = self.selected_save_paths();
        if paths.is_empty() {
            self.dialog = Some(Dialog::Error(self.strings().selection_error.to_string()));
        }
        paths
    }

    fn on_backup(&mut self, ctx: &Context) {
        let sources = self.require_selection();
        if sources.is_empty() {
            return;
        }

        // The timestamp is taken once: backups taken in the same operation
        // should carry the same moment, otherwise they'd scatter across the
        // history by a second's difference. Captured by value into the closure.
        let stamp = ops::timestamp_suffix();
        let sources: Vec<PathBuf> = sources;

        self.start(ctx, TaskKind::Backup, true, move |sink| {
            // unique_path is called in the worker thread, inside catch_unwind's scope.
            let pairs: Vec<(PathBuf, PathBuf)> = sources
                .into_iter()
                .map(|source| {
                    // Appended via `OsString`: going through `display()` would
                    // silently corrupt a non-UTF-8 file name.
                    let mut name = source.clone().into_os_string();
                    name.push(format!("{}{stamp}", ops::BACKUP_MARKER));
                    let destination = ops::unique_path(PathBuf::from(name), PathKind::Dir)?;
                    Ok((source, destination))
                })
                .collect::<Result<Vec<_>, crate::core::OpError>>()?;

            log::info!("Back up {pairs:?}");
            ops::copy_saves(&pairs, sink)
        });
    }

    fn on_delete(&mut self, _ctx: &Context) {
        let sources = self.require_selection();
        if sources.is_empty() {
            return;
        }
        // A single confirmation, listing everything: asking for confirmation
        // one after another trains the user to click without reading.
        let names: Vec<&str> = self.selected_save_names().collect();
        self.dialog = Some(Dialog::Confirm {
            text: fill1(self.strings().delete_confirm, names.join(", ")),
            action: PendingAction::Delete(sources),
        });
    }

    fn on_export(&mut self, ctx: &Context) {
        let sources = self.require_selection();
        if sources.is_empty() {
            return;
        }

        // Several saves go into a single archive; the name is the save
        // itself when the selection is a single one, and the map's name when
        // it's multiple.
        let name = match self.selected_save_name() {
            Some(save) => save.to_string(),
            None => self.selected_map_name().unwrap_or("saves").to_string(),
        };

        // Timestamp and export dir are captured before the worker starts; unique_path is called in worker.
        let stamp = ops::timestamp_suffix();
        let export_dir = platform::export_dir();
        let initial_path = export_dir.join(format!("{name}_{stamp}.zip"));

        // Clear the slot before starting the task.
        if let Ok(mut guard) = self.last_export.lock() {
            *guard = None;
        }

        // Clone the Arc into the closure so the worker can publish the final path.
        let last_export = Arc::clone(&self.last_export);
        let sources: Vec<PathBuf> = sources;

        self.start(ctx, TaskKind::Export, true, move |sink| {
            // unique_path is called in the worker thread, inside catch_unwind's scope.
            let zip_path = ops::unique_path(initial_path, PathKind::File)?;

            // Store the real destination path in the shared slot.
            if let Ok(mut guard) = last_export.lock() {
                *guard = Some(zip_path.clone());
            }

            log::info!("Export {sources:?} -> {}", zip_path.display());
            ops::export_saves(&sources, &zip_path, ops::DEFAULT_COMPRESSION_LEVEL, sink)
        });
    }

    fn on_import(&mut self, ctx: &Context) {
        let Some(map) = self.selected_map_name() else {
            self.dialog = Some(Dialog::Error(self.strings().selection_error.to_string()));
            return;
        };
        let target = self.saves_root.join(map);
        let strings = self.strings();

        let Some(zip_path) = rfd::FileDialog::new()
            .set_title(strings.import_select)
            .add_filter("Zip", &["zip"])
            .set_directory(platform::export_dir())
            .pick_file()
        else {
            return; // user backed out
        };

        // Validated up front: a conflicting or oversized archive should be
        // rejected before a single byte is written.
        match ops::archive_conflicts(&zip_path, &target) {
            Err(error) => {
                log::error!("Import check failed: {error}");
                self.dialog = Some(Dialog::Error(format!(
                    "{}\n\n{}",
                    strings.import_error,
                    self.lang.describe_error(&error)
                )));
                return;
            }
            Ok(conflicts) if !conflicts.is_empty() => {
                self.dialog = Some(Dialog::Error(format!(
                    "{}\n\n{}",
                    strings.import_exists,
                    conflicts.join("\n")
                )));
                return;
            }
            Ok(_) => {}
        }

        log::info!("Import {} -> {}", zip_path.display(), target.display());
        self.start(ctx, TaskKind::Import, true, move |sink| {
            ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, sink)
        });
    }

    // ------------------------------------------------------------------ paint

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let settings = self.strings().settings;
            if ui.button(RichText::new(settings).size(16.0)).clicked() {
                self.dialog = Some(Dialog::Settings(Box::new(SettingsState::new(&self.config))));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut chosen = self.lang;
                egui::ComboBox::from_id_salt("language")
                    .selected_text(self.lang.display())
                    .show_ui(ui, |ui| {
                        for lang in Lang::ALL {
                            ui.selectable_value(&mut chosen, lang, lang.display());
                        }
                    });
                if chosen != self.lang {
                    self.set_language(chosen);
                }
            });
        });
    }

    fn set_language(&mut self, lang: Lang) {
        self.lang = lang;
        self.config.language = lang.code().to_string();
        if let Err(error) = self.config.save(&self.config_path) {
            log::warn!("Could not save the language setting: {error}");
        }
        // Only the missing-folder notice is rebuilt in the new language. The
        // same line also carries the result of an automatic backup, and that
        // must not turn into "folder not found".
        if self.status.is_some() && !self.saves_root.is_dir() {
            self.status = Some(fill1(
                self.strings().saves_missing,
                self.saves_root.display(),
            ));
        }
    }

    fn lists(&mut self, ui: &mut Ui) {
        let strings = self.strings();
        let mut map_changed = false;

        let mut save_changed = false;

        // Backup history gets its own column: since backups live in the same
        // folder as the saves, they used to show up mixed into the save
        // list, and the user could take a backup of a backup.
        ui.columns(3, |columns| {
            columns[0].label(strings.map_list);
            let before = self.selected_map;
            selectable_list(&mut columns[0], "maps", &self.maps, &mut self.selected_map);
            map_changed = before != self.selected_map;

            columns[1].label(strings.save_list);
            save_changed = multi_select_list(
                &mut columns[1],
                "saves",
                &self.saves,
                &mut self.selected_saves,
                &mut self.save_anchor,
            );

            columns[2].label(strings.backup_list);
            if self.backups.is_empty() {
                empty_list(&mut columns[2], strings.no_backups);
            } else {
                let labels: Vec<String> = self
                    .backups
                    .iter()
                    .map(|(_, parsed)| format_backup(parsed, strings))
                    .collect();
                selectable_list(
                    &mut columns[2],
                    "backups",
                    &labels,
                    &mut self.selected_backup,
                );
            }
        });

        if map_changed {
            self.selected_saves.clear();
            self.save_anchor = None;
            self.rescan_saves();
        } else if save_changed {
            // Only the filtering changed; no need to hit the disk.
            self.refresh_backups();
        }
    }

    fn actions(&mut self, ui: &mut Ui, ctx: &Context) {
        let strings = self.strings();
        // If there's a selection, there's a path too; no need to hit the disk
        // for button state.
        let has_save = !self.selected_saves.is_empty();
        let has_map = self.selected_map_name().is_some();

        ui.add_space(4.0);
        ui.vertical_centered_justified(|ui| {
            if ui
                .add_enabled(has_save, egui::Button::new(strings.backup))
                .clicked()
            {
                self.on_backup(ctx);
            }
            if ui
                .add_enabled(has_save, egui::Button::new(strings.delete))
                .clicked()
            {
                self.on_delete(ctx);
            }
        });

        ui.add_space(4.0);
        // The buttons in the columns are also wrapped in
        // `vertical_centered_justified`: otherwise they'd be painted at full
        // width with their text pinned to the left, and wouldn't match the
        // two buttons above.
        ui.columns(2, |columns| {
            let mut export_clicked = false;
            let mut import_clicked = false;

            columns[0].vertical_centered_justified(|ui| {
                export_clicked = ui
                    .add_enabled(has_save, egui::Button::new(strings.export))
                    .clicked();
            });
            columns[1].vertical_centered_justified(|ui| {
                import_clicked = ui
                    .add_enabled(has_map, egui::Button::new(strings.import))
                    .clicked();
            });

            if export_clicked {
                self.on_export(ctx);
            }
            if import_clicked {
                self.on_import(ctx);
            }
        });

        ui.add_space(4.0);
        let has_backup = self.selected_backup_name().is_some();
        ui.columns(2, |columns| {
            let mut restore_clicked = false;
            let mut delete_backup_clicked = false;

            columns[0].vertical_centered_justified(|ui| {
                restore_clicked = ui
                    .add_enabled(has_backup, egui::Button::new(strings.restore))
                    .clicked();
            });
            columns[1].vertical_centered_justified(|ui| {
                delete_backup_clicked = ui
                    .add_enabled(has_backup, egui::Button::new(strings.delete_backup))
                    .clicked();
            });

            if restore_clicked {
                self.on_restore();
            }
            if delete_backup_clicked {
                self.on_delete_backup();
            }
        });
    }

    /// Restores the selected backup over the save — after confirmation.
    fn on_restore(&mut self) {
        let (Some(backup), Some(save)) = (self.selected_backup_path(), self.selected_save_path())
        else {
            self.dialog = Some(Dialog::Error(
                self.strings().backup_selection_error.to_string(),
            ));
            return;
        };

        // The timestamp is captured at the moment of confirmation so it doesn't drift
        // if the user leaves the dialog open. The safety name is computed later in the
        // worker thread inside catch_unwind's scope.
        let timestamp = ops::timestamp_suffix();

        let label = self
            .selected_backup
            .and_then(|index| self.backups.get(index))
            .map(|(_, parsed)| format_backup(parsed, self.strings()))
            .unwrap_or_default();

        self.dialog = Some(Dialog::Confirm {
            text: fill1(self.strings().restore_confirm, label),
            action: PendingAction::Restore(backup, save, timestamp),
        });
    }

    /// Deletes the selected backup — after confirmation.
    fn on_delete_backup(&mut self) {
        let Some(backup) = self.selected_backup_path() else {
            self.dialog = Some(Dialog::Error(
                self.strings().backup_selection_error.to_string(),
            ));
            return;
        };
        let label = self
            .selected_backup
            .and_then(|index| self.backups.get(index))
            .map(|(_, parsed)| format_backup(parsed, self.strings()))
            .unwrap_or_default();

        self.dialog = Some(Dialog::Confirm {
            text: fill1(self.strings().delete_backup_confirm, label),
            action: PendingAction::DeleteBackup(backup),
        });
    }

    /// Progress window — the counterpart of `QProgressDialog`.
    fn show_progress(&mut self, ctx: &Context) {
        let Some(handle) = self.task.as_ref() else {
            return;
        };
        let text = self.progress_text(handle.kind());
        let cancel_label = self.strings().cancel;
        let fraction = handle.fraction();
        let (done, total) = handle.progress();
        let cancellable = handle.is_cancellable();

        let mut cancel_clicked = false;
        egui::Modal::new(Id::new("progress")).show(ctx, |ui| {
            ui.set_width(DIALOG_WIDTH);
            ui.label(text);
            ui.add_space(6.0);
            match fraction {
                Some(value) => {
                    ui.add(egui::ProgressBar::new(value).show_percentage());
                    if total > 0 {
                        ui.label(RichText::new(format!("{done} / {total}")).weak());
                    }
                }
                // Not a single progress message has arrived yet; the ratio
                // is unknown. Painting 0% here would be just as wrong as
                // painting 100%.
                None => {
                    ui.add(egui::ProgressBar::new(0.0).animate(true));
                }
            }
            // The cancel button is only painted for cancellable tasks. Python
            // does this with `dialog.setCancelButton(None)` and also had to
            // disconnect the signal to guard against a race with cancelling a
            // task that already finished; here the cancel flag is atomic, so
            // that race doesn't exist.
            if cancellable {
                ui.add_space(8.0);
                if ui.button(cancel_label).clicked() {
                    cancel_clicked = true;
                }
            }
        });

        if cancel_clicked && let Some(handle) = &self.task {
            handle.cancel();
        }
    }

    /// Paints the info / error / confirm / settings windows.
    ///
    /// The dialog is `take`n out of the state and put back only if it needs
    /// to stay open; this makes forgetting to close it impossible and also
    /// eliminates a borrow conflict.
    fn show_dialog(&mut self, ctx: &Context) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let strings = self.strings();
        let mut keep = None;
        let mut saved = false;

        match dialog {
            Dialog::Info(text) => {
                if !message_modal(ctx, "info", None, &text, strings.close) {
                    keep = Some(Dialog::Info(text));
                }
            }
            Dialog::Error(text) => {
                let heading = RichText::new(strings.error).color(theme::STATUS_TEXT);
                if !message_modal(ctx, "error", Some(heading), &text, strings.close) {
                    keep = Some(Dialog::Error(text));
                }
            }
            Dialog::Confirm { text, action } => {
                let mut answer = None;
                // An automatic backup may have started behind the question.
                // The answer has to wait for it: starting a second operation
                // would delete or rename the save while it is being copied.
                let idle = self.task.is_none();
                egui::Modal::new(Id::new("confirm")).show(ctx, |ui| {
                    ui.set_width(DIALOG_WIDTH);
                    ui.label(&text);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(idle, egui::Button::new(strings.confirm_yes))
                            .clicked()
                        {
                            answer = Some(true);
                        }
                        if ui.button(strings.confirm_no).clicked() {
                            answer = Some(false);
                        }
                    });
                });
                match answer {
                    Some(true) => self.run(ctx, action),
                    Some(false) => {}
                    None => keep = Some(Dialog::Confirm { text, action }),
                }
            }
            Dialog::Settings(mut state) => {
                let mut outcome = SettingsOutcome::Open;
                let config = &mut self.config;
                let config_path = &self.config_path;
                egui::Modal::new(Id::new("settings")).show(ctx, |ui| {
                    outcome = state.show(ui, strings, config, config_path);
                });
                match outcome {
                    SettingsOutcome::Open => keep = Some(Dialog::Settings(state)),
                    SettingsOutcome::Saved => saved = true,
                    SettingsOutcome::Dismissed => {}
                }
            }
        }

        self.dialog = keep;
        if saved {
            // Must take effect after the scale is saved; `set_zoom_factor`
            // becomes effective on the next frame and requests a repaint.
            ctx.set_zoom_factor(self.config.ui_scale().unwrap_or_else(|| auto_zoom(ctx)));
            self.rescan_maps();
        }
    }

    /// Evaluates the automatic backup round.
    ///
    /// The timer runs on egui's own mechanism: since no frame is painted
    /// while the app is idle, a plain counter would never advance.
    /// `request_repaint_after` wakes a frame when the time comes.
    fn poll_auto_backup(&mut self, ctx: &Context) {
        let Some(interval) = self.config.auto_backup_interval() else {
            self.next_auto_backup = None;
            return;
        };

        let now = std::time::Instant::now();
        let due = *self.next_auto_backup.get_or_insert(now + interval);

        if now < due {
            ctx.request_repaint_after(due - now);
            return;
        }

        // Time's up. If a manually started task is still running, the round
        // is skipped: an automatic backup must never interrupt a task the
        // user started.
        self.next_auto_backup = Some(now + interval);
        ctx.request_repaint_after(interval);
        if self.task.is_some() {
            return;
        }

        // The target is the selected save. For predictability: a "find the
        // most recently changed one" behavior fills up the disk somewhere
        // the user doesn't expect.
        let (Some(source), Some(save), Some(map)) = (
            self.selected_save_path(),
            self.selected_save_name().map(str::to_string),
            self.selected_map_name().map(str::to_string),
        ) else {
            return;
        };

        let map_dir = self.saves_root.join(map.clone());
        let keep = self.config.auto_backup_keep();

        self.task_is_automatic = true;
        // Cancellable: the user should be able to stop it from the progress window.
        self.start(ctx, TaskKind::Backup, true, move |sink| {
            // Compute destination in the worker thread, inside catch_unwind's scope.
            let mut name = source.clone().into_os_string();
            name.push(ops::automatic_backup_suffix());
            let destination = ops::unique_path(PathBuf::from(name), PathKind::Dir)?;

            log::info!(
                "Automatic backup {} -> {}",
                source.display(),
                destination.display()
            );

            ops::copy_save(&source, &destination, sink)?;
            // Pruning happens right after the backup, on the same thread:
            // there's no reason to wait for the UI's turn, and the error path
            // stays in one place.
            if let Some(keep) = keep {
                let removed = ops::prune_automatic_backups(&map_dir, &save, keep)?;
                if removed > 0 {
                    log::info!("Pruned {removed} old automatic backups");
                }
            }
            Ok(())
        });
    }

    fn run(&mut self, ctx: &Context, action: PendingAction) {
        match action {
            PendingAction::Delete(sources) => {
                log::info!("Delete {sources:?}");
                // Not cancellable: a delete interrupted midway leaves a
                // partially deleted save.
                self.start(ctx, TaskKind::Delete, false, move |sink| {
                    ops::delete_saves(&sources, sink)
                });
            }
            PendingAction::DeleteBackup(source) => {
                log::info!("Delete backup {}", source.display());
                self.start(ctx, TaskKind::Delete, false, move |sink| {
                    ops::delete_save(&source, sink)
                });
            }
            PendingAction::Restore(backup, save, timestamp) => {
                // Cancellable: if `restore_save` is interrupted midway, it
                // puts the old save back in place, so cancelling doesn't lose
                // data.
                self.start(ctx, TaskKind::Restore, true, move |sink| {
                    // Compute safety name in the worker thread, inside catch_unwind's scope.
                    let mut safety_name = save.clone().into_os_string();
                    safety_name.push(format!("{}{timestamp}", ops::BACKUP_MARKER));
                    let safety = ops::unique_path(PathBuf::from(safety_name), PathKind::Dir)?;

                    log::info!(
                        "Restore {} -> {} (previous state {})",
                        backup.display(),
                        save.display(),
                        safety.display()
                    );
                    ops::restore_save(&backup, &save, &safety, sink)
                });
            }
        }
    }
}

impl eframe::App for BackupApp {
    /// Closing the window ends the process, and the worker thread with it.
    /// See [`TaskHandle::stop_and_wait`] for why that must not happen midway.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(task) = self.task.take() {
            log::info!("Closing while an operation is running; waiting for it to stop");
            task.stop_and_wait();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_task();
        self.poll_auto_backup(&ctx);

        // All actions are disabled while a task is running. The counterpart
        // of Python's `_set_actions_enabled(False)` call, but in one place,
        // and it can't be forgotten when a new button is added.
        let idle = self.task.is_none();

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.add_enabled_ui(idle, |ui| self.header(ui));
            ui.add_space(4.0);
        });

        // Bottom panels stack from bottom to top in the order they're added:
        // the first one added stays at the bottom. In Python's layout too,
        // the status label is at the bottom and the buttons sit above it.
        // `as_deref`, not `clone`: the closure captures only the string, not
        // `self`, so a per-frame `String` allocation is avoided.
        if let Some(status) = self.status.as_deref() {
            egui::Panel::bottom("status").show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new(status).color(theme::STATUS_TEXT));
                ui.add_space(4.0);
            });
        }

        // The action buttons are painted as a **panel**, not inside the
        // central panel. egui allocates space to panels before the central
        // panel; when the buttons were placed under the lists in the central
        // panel, the scroll areas painted with `auto_shrink([false, false])`
        // consumed the entire vertical space and the buttons overflowed past
        // the window.
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            ui.add_enabled_ui(idle, |ui| self.actions(ui, &ctx));
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_enabled_ui(idle, |ui| self.lists(ui));
        });

        self.show_progress(&ctx);
        self.show_dialog(&ctx);
    }
}

/// The value estimated from the monitor size when no scale has been set.
///
/// egui fixes font sizes in logical pixels (body text 13 px) and takes the
/// scale only from the window manager. On 1440p-and-up panels with desktop
/// scaling at 100%, this means a noticeably smaller interface compared to the
/// Python/Qt version — Qt there also factored in the system font size.
///
/// If the window manager is already scaling (`HiDPI` laptop, `native` > 1) we
/// don't magnify a second time: there, the text is already physically large
/// enough.
fn auto_zoom(ctx: &Context) -> f32 {
    let (monitor, native) = ctx.input(|input| {
        let viewport = input.viewport();
        (viewport.monitor_size, viewport.native_pixels_per_point)
    });

    match monitor {
        Some(size) if size.y >= 1400.0 && native.unwrap_or(1.0) <= 1.05 => 1.25,
        _ => 1.0,
    }
}

/// Paints a single-button message window; returns `true` if the button was pressed.
///
/// Info and error windows were identical aside from the heading. Living in
/// one place makes it impossible for the width and spacing to diverge
/// between the two as well.
fn message_modal(
    ctx: &Context,
    id: &'static str,
    heading: Option<RichText>,
    text: &str,
    close_label: &str,
) -> bool {
    let mut closed = false;
    egui::Modal::new(Id::new(id)).show(ctx, |ui| {
        ui.set_width(DIALOG_WIDTH);
        if let Some(heading) = heading {
            ui.heading(heading);
            ui.add_space(8.0);
        }
        ui.label(text);
        ui.add_space(10.0);
        closed = ui.button(close_label).clicked();
    });
    closed
}

/// For a running worker thread to wake up the UI.
fn wake(ctx: &Context) -> task::Wake {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// The "current time" label used in the status line.
fn now_label() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Converts a backup into the form shown in the list.
///
/// The date is shown, not the folder name: `SaveA_backup_2026.08.16-14.30.00`
/// tells the user nothing, "16.08.2026 14:30:00" does. A second backup within
/// the same second is distinguished by its counter. An automatic backup is
/// labelled, because the app deletes only those by itself.
fn format_backup(parsed: &ops::BackupName, strings: &Strings) -> String {
    let stamp = parsed.taken_at.format("%d.%m.%Y %H:%M:%S");
    let counter = parsed
        .counter
        .map_or_else(String::new, |counter| format!(" ({counter})"));
    let tag = if parsed.automatic {
        format!(" ({})", strings.auto_backup_tag)
    } else {
        String::new()
    };
    format!("{stamp}{counter}{tag}")
}

/// Paints an explanation instead of an empty list.
///
/// An empty frame was avoided because it leaves the question "is it loading,
/// or broken?" unanswered.
fn empty_list(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(4.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(ui.available_height());
            ui.label(RichText::new(text).weak());
        });
}

/// Height of a list row. `show_rows` wants a fixed height; it can't be
/// hardcoded because the theme and scale change it.
fn list_row_height(ui: &Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
        + ui.spacing().button_padding.y * 2.0
        + ui.spacing().item_spacing.y
}

fn index_of(items: &[String], name: &str) -> Option<usize> {
    items.iter().position(|item| item == name)
}

/// Returns the names of the **subdirectories** in a directory, sorted.
///
/// **A small deviation from Python.** There, the map list was filtered with
/// `entry.is_dir()`, but the save list wasn't. Saves are always directories
/// and every operation assumes this; in an unfiltered list, a stray file that
/// landed in the save folder would look like a save, and "back it up" would
/// produce an empty directory — which would then be listed as a real save on
/// the next scan.
fn read_dir_names(path: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };

    let mut names: Vec<String> = entries
        .flatten()
        // `file_type()` is read from the directory entry itself; no separate
        // `stat` call per entry is needed (the same as Python's preference
        // for `os.scandir`).
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A list that allows multi-selection; returns `true` if the selection changed.
///
/// The rules match those of file managers, because that's what the user
/// already knows: a plain click selects only that item, `Ctrl` adds/removes,
/// `Shift` selects the range from the anchor to here.
fn multi_select_list(
    ui: &mut Ui,
    id: &str,
    items: &[String],
    selected: &mut std::collections::BTreeSet<usize>,
    anchor: &mut Option<usize>,
) -> bool {
    let row_height = list_row_height(ui);
    let mut clicked = None;

    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(4.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                .show_rows(ui, row_height, items.len(), |ui, range| {
                    ui.set_min_width(ui.available_width());
                    for index in range {
                        if ui
                            .selectable_label(selected.contains(&index), &items[index])
                            .clicked()
                        {
                            clicked = Some(index);
                        }
                    }
                });
        });

    let Some(index) = clicked else {
        return false;
    };
    let before = selected.clone();
    let modifiers = ui.input(|input| input.modifiers);

    if modifiers.shift
        && let Some(start) = *anchor
    {
        let (low, high) = if start <= index {
            (start, index)
        } else {
            (index, start)
        };
        *selected = (low..=high).collect();
    } else if modifiers.command {
        // `command`: Ctrl on Windows/Linux, ⌘ on macOS — egui merges the two
        // here, so the user ends up with their own platform's key.
        if !selected.remove(&index) {
            selected.insert(index);
        }
        *anchor = Some(index);
    } else {
        selected.clear();
        selected.insert(index);
        *anchor = Some(index);
    }

    *selected != before
}

fn selectable_list(ui: &mut Ui, id: &str, items: &[String], selected: &mut Option<usize>) {
    let row_height = list_row_height(ui);

    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(4.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .auto_shrink([false, false])
                // `show_rows`, not `show`: `show` built widgets even for
                // invisible rows. On a map with hundreds of saves, that meant
                // wasted work every frame.
                .show_rows(ui, row_height, items.len(), |ui, range| {
                    ui.set_min_width(ui.available_width());
                    for index in range {
                        if ui
                            .selectable_label(*selected == Some(index), &items[index])
                            .clicked()
                        {
                            *selected = Some(index);
                        }
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_dir_names_lists_only_directories_sorted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Navezgane")).unwrap();
        std::fs::create_dir(dir.path().join("Alpha County")).unwrap();
        std::fs::write(dir.path().join("stray.txt"), b"x").unwrap();

        assert_eq!(
            read_dir_names(dir.path()),
            vec!["Alpha County".to_string(), "Navezgane".to_string()]
        );
    }

    #[test]
    fn read_dir_names_is_empty_for_a_missing_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_dir_names(&dir.path().join("nope")),
            Vec::<String>::new()
        );
    }

    /// An `Instant` from one second ago; simulates the automatic backup's
    /// time having come.
    ///
    /// `checked_sub` is used so the subtraction doesn't overflow in a process
    /// that started less than a second ago (at a zero point very close to
    /// `Instant::now()`). In that edge case, the `Instant::now()` returned
    /// instead still lies in the past relative to the moment
    /// `poll_auto_backup` will read right after the call.
    fn an_instant_a_second_ago() -> std::time::Instant {
        std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now)
    }

    /// Sets up an app on a fake save tree, with the given configuration.
    fn app_with(config_edit: impl FnOnce(&mut Config)) -> (BackupApp, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("Navezgane").join("SaveA");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(save.join("player.ttp"), b"x").unwrap();

        let mut config = Config {
            custom_save_path: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        config_edit(&mut config);

        let ctx = Context::default();
        let app = BackupApp::with_config(&ctx, config, dir.path().join("config.json"));
        (app, dir)
    }

    #[test]
    fn the_automatic_backup_fires_once_its_time_has_come() {
        // The interval's lower bound is one minute, so it can't be waited
        // for in an integration test. The time is manually rewound here.
        let ctx = Context::default();
        let (mut app, _dir) = app_with(|config| config.auto_backup_minutes = 1);
        app.selected_map = Some(0);
        app.rescan_saves();
        app.selected_saves.insert(0);

        app.next_auto_backup = Some(an_instant_a_second_ago());
        app.poll_auto_backup(&ctx);

        assert!(app.task.is_some(), "the automatic backup did not start");
        assert!(app.task_is_automatic, "the task is not marked as automatic");
    }

    #[test]
    fn the_history_labels_automatic_backups() {
        for (name, label) in [
            ("SaveA_backup_2026.08.16-14.30.00", "16.08.2026 14:30:00"),
            (
                "SaveA_backup_2026.08.16-14.30.00_auto_2",
                "16.08.2026 14:30:00 (2) (automatic)",
            ),
        ] {
            let parsed = ops::parse_backup_name(name).unwrap();
            assert_eq!(format_backup(&parsed, Lang::En.strings()), label);
        }
    }

    #[test]
    fn the_automatic_backup_skips_a_round_while_something_else_runs() {
        // Must never interrupt a task the user started.
        let ctx = Context::default();
        let (mut app, _dir) = app_with(|config| config.auto_backup_minutes = 1);
        app.selected_map = Some(0);
        app.rescan_saves();
        app.selected_saves.insert(0);

        // A fake task that will take a while.
        let noop_wake: task::Wake = Arc::new(|| {});
        app.task = Some(task::spawn(TaskKind::Export, true, &noop_wake, |_sink| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            Ok(())
        }));
        app.next_auto_backup = Some(an_instant_a_second_ago());
        app.poll_auto_backup(&ctx);

        assert!(
            !app.task_is_automatic,
            "an automatic backup started on top of a running task"
        );
        // Should still be written for the next round though.
        assert!(app.next_auto_backup.unwrap() > std::time::Instant::now());
    }

    #[test]
    fn the_automatic_backup_stays_idle_without_a_selection() {
        let ctx = Context::default();
        let (mut app, _dir) = app_with(|config| config.auto_backup_minutes = 1);
        app.next_auto_backup = Some(an_instant_a_second_ago());
        app.poll_auto_backup(&ctx);

        assert!(app.task.is_none(), "a backup was taken without a selection");
    }

    #[test]
    fn a_disabled_interval_clears_the_timer() {
        let ctx = Context::default();
        let (mut app, _dir) = app_with(|_| {});
        app.next_auto_backup = Some(std::time::Instant::now());
        app.poll_auto_backup(&ctx);

        assert_eq!(app.next_auto_backup, None);
        assert!(app.task.is_none());
    }

    /// Lists the folders in the fixture's only map.
    fn map_entries(dir: &tempfile::TempDir) -> Vec<String> {
        read_dir_names(&dir.path().join("Navezgane"))
    }

    #[test]
    fn closing_the_window_mid_backup_leaves_no_partial_backup() {
        // The process used to end while the worker was still copying. Its
        // cleanup guard never ran, and the half-copied folder stayed in the
        // history, indistinguishable from a complete backup.
        let (mut app, dir) = app_with(|_| {});
        let save = dir.path().join("Navezgane").join("SaveA");
        for index in 0..2_000 {
            std::fs::write(save.join(format!("r.{index}.7rg")), vec![0u8; 4096]).unwrap();
        }
        app.selected_map = Some(0);
        app.rescan_saves();
        app.selected_saves.insert(0);
        app.on_backup(&Context::default());
        while map_entries(&dir).len() < 2 {
            std::thread::yield_now();
        }

        eframe::App::on_exit(&mut app, None);

        // What is on disk at this instant is what the user is left with.
        assert_eq!(map_entries(&dir), vec!["SaveA".to_string()]);
    }

    #[test]
    fn the_automatic_backup_cleans_up_after_itself_only() {
        // A manual backup used to count as one of the "backups to keep", so
        // the timer deleted it once enough newer ones had piled up.
        let (mut app, dir) = app_with(|config| {
            config.auto_backup_minutes = 1;
            config.auto_backup_keep = 1;
        });
        let map = dir.path().join("Navezgane");
        let manual = "SaveA_backup_2020.01.01-10.00.00";
        let automatic = "SaveA_backup_2020.01.02-10.00.00_auto";
        std::fs::create_dir(map.join(manual)).unwrap();
        std::fs::create_dir(map.join(automatic)).unwrap();
        app.selected_map = Some(0);
        app.rescan_saves();
        app.selected_saves.insert(0);

        app.next_auto_backup = Some(an_instant_a_second_ago());
        app.poll_auto_backup(&Context::default());
        while app.task.is_some() {
            app.poll_task();
            std::thread::yield_now();
        }

        let left = map_entries(&dir);
        assert!(left.iter().any(|name| name == manual), "{left:?}");
        assert!(!left.iter().any(|name| name == automatic), "{left:?}");
        assert_eq!(left.len(), 3, "save, manual, new automatic: {left:?}");
    }

    #[test]
    fn a_confirmed_action_never_replaces_a_running_task() {
        // An automatic backup can start while a confirmation window is open.
        // Answering "yes" in that frame used to drop the running task's
        // handle and delete the save while the backup was still reading it.
        use egui_kittest::kittest::Queryable;

        let (app, dir) = app_with(|_| {});
        let save = dir.path().join("Navezgane").join("SaveA");
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_eframe(move |_cc| app);
        harness.state_mut().dialog = Some(Dialog::Confirm {
            text: "delete?".to_string(),
            action: PendingAction::Delete(vec![save.clone()]),
        });
        harness.run();

        // The click is queued first, the task starts before the next frame.
        harness.get_by_label("Evet").click();
        let noop_wake: task::Wake = Arc::new(|| {});
        harness.state_mut().task = Some(task::spawn(TaskKind::Backup, true, &noop_wake, |sink| {
            loop {
                sink.tick(0, 1)?;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }));
        for _ in 0..3 {
            harness.step();
        }

        let app = harness.state();
        assert_eq!(app.task.as_ref().unwrap().kind(), TaskKind::Backup);
        assert!(save.is_dir(), "the save was deleted under a running backup");
        assert!(
            matches!(app.dialog, Some(Dialog::Confirm { .. })),
            "the question must stay open so the user can answer it again"
        );
    }

    #[test]
    fn changing_the_language_does_not_turn_the_status_into_a_false_alarm() {
        // The status line also carries the result of an automatic backup.
        // A language change used to rewrite any status as "save folder not
        // found", although the folder was there.
        let (mut app, _dir) = app_with(|_| {});
        app.status = Some("Automatic backup taken (10:00:00)".to_string());

        app.set_language(Lang::En);

        let missing = fill1(Lang::En.strings().saves_missing, app.saves_root.display());
        assert_ne!(app.status, Some(missing));
    }

    #[test]
    fn changing_the_language_translates_the_missing_folder_notice() {
        let (mut app, _dir) = app_with(|_| {});
        app.saves_root = app.saves_root.join("missing");
        app.status = Some("old notice".to_string());

        app.set_language(Lang::En);

        let missing = fill1(Lang::En.strings().saves_missing, app.saves_root.display());
        assert_eq!(app.status, Some(missing));
    }

    #[test]
    fn index_of_finds_a_name_or_reports_absence() {
        let items = vec!["a".to_string(), "b".to_string()];
        assert_eq!(index_of(&items, "b"), Some(1));
        assert_eq!(index_of(&items, "c"), None);
    }
}
