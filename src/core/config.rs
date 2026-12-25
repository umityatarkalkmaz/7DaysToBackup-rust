//! Reading and atomically writing user settings.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

/// Settings written to disk.
///
/// The Python version kept a free-form dictionary and wrote keys as strings
/// at each call site. Here the fields are typed: a misspelled key is a
/// compile error, not a silent `None`.
// No `Eq`: `ui_scale` is an `f32` and floating point doesn't implement `Eq`.
// The `assert_eq!` comparisons in the tests keep working via `PartialEq`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// An empty string means "auto-detect" — same contract as Python.
    pub custom_save_path: String,
    /// An empty string means "use the default language".
    pub language: String,
    /// UI scale. `0.0` = auto-detect.
    ///
    /// Unlike Qt, egui does not read the desktop's font size; it only derives
    /// the scale from the factor the window manager reports
    /// (`pixels_per_point = zoom_factor * native_pixels_per_point`). At 100%
    /// monitor scale that factor is 1.0, and on a 1440p panel the default 13 px
    /// body text ends up noticeably smaller than in the Python/Qt version.
    /// `Ctrl` + `+` works, but eframe's `persistence` feature is disabled, so it
    /// reset on every launch; this field makes it persistent.
    ///
    /// **Not read raw** — accessed through [`Config::ui_scale`].
    pub ui_scale: f32,
    /// Auto-backup interval, in minutes. `0` = off.
    ///
    /// **Not read raw** — accessed through [`Config::auto_backup_interval`].
    pub auto_backup_minutes: u32,
    /// Number of automatic backups kept per save. `0` = unlimited.
    ///
    /// **Not read raw** — accessed through [`Config::auto_backup_keep`].
    pub auto_backup_keep: u32,
}

/// The accepted minimum and maximum UI scale.
///
/// egui's own debug UI uses the `0.10..=10.0` range; this range is
/// narrower, because at the extremes the UI becomes unusable.
const MIN_UI_SCALE: f32 = 0.5;
const MAX_UI_SCALE: f32 = 3.0;

/// Bounds for the auto-backup interval, in minutes.
///
/// Lower bound is 1: backing up more often than every minute fills the disk
/// and slows the game down. Upper bound is one day: anything rarer is just a
/// roundabout way of saying "off".
const MIN_AUTO_BACKUP_MINUTES: u32 = 1;
const MAX_AUTO_BACKUP_MINUTES: u32 = 24 * 60;

/// Maximum number of backups that can be kept. Leave the field `0` for unlimited.
const MAX_AUTO_BACKUP_KEEP: u32 = 100;

impl Config {
    /// The validated UI scale; `None` if in automatic mode.
    ///
    /// `config.json` is plain text sitting in the user's directory; it being
    /// corrupted is already an anticipated scenario (see [`Config::load`]).
    /// `"ui_scale": 1e400` is valid JSON and parses to `f32::INFINITY`; negative
    /// or vanishingly small values are also valid. `egui::Context::set_zoom_factor`
    /// performs no validation at all — no clamping, no `is_finite` — and the value
    /// goes straight into font rasterization. Validation happens in one place, here.
    #[must_use]
    pub fn ui_scale(&self) -> Option<f32> {
        if !self.ui_scale.is_finite() || self.ui_scale <= 0.0 {
            return None;
        }
        Some(self.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE))
    }

    /// The validated auto-backup interval; `None` if disabled.
    ///
    /// Same rationale as `ui_scale`: `config.json` lives in the user's directory
    /// and corruption is an anticipated scenario. Zero means off; everything
    /// else is clamped to a usable range.
    #[must_use]
    pub fn auto_backup_interval(&self) -> Option<std::time::Duration> {
        if self.auto_backup_minutes == 0 {
            return None;
        }
        let minutes = self
            .auto_backup_minutes
            .clamp(MIN_AUTO_BACKUP_MINUTES, MAX_AUTO_BACKUP_MINUTES);
        Some(std::time::Duration::from_secs(u64::from(minutes) * 60))
    }

    /// Number of automatic backups to keep per save; `None` if unlimited.
    #[must_use]
    pub fn auto_backup_keep(&self) -> Option<usize> {
        if self.auto_backup_keep == 0 {
            return None;
        }
        Some(self.auto_backup_keep.min(MAX_AUTO_BACKUP_KEEP) as usize)
    }
    /// Reads the settings. Never fails under any circumstance; a file that
    /// cannot be read falls back to the defaults.
    ///
    /// A corrupt file is not swallowed silently, it's logged: the user should
    /// be able to see why their settings got reset.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                log::warn!(
                    "Could not read the settings file ({}): {err}",
                    path.display()
                );
                return Self::default();
            }
        };

        serde_json::from_str(&text).unwrap_or_else(|err| {
            log::warn!("The settings file is damaged ({}): {err}", path.display());
            Self::default()
        })
    }

    /// Writes the settings atomically.
    ///
    /// Returns `Result`, not `bool`: in the Python version the settings window
    /// had to check the return value, and forgetting to do so meant silent data
    /// loss. `#[must_use]` makes this the compiler's job.
    ///
    /// The write-to-temp-file → fsync → rename order is deliberate: an
    /// interrupted write can never leave behind an unparsable config.json.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` has no parent directory, the parent
    /// directory cannot be created, the temporary file cannot be written or
    /// fsynced, or the final rename over `path` fails.
    pub fn save(&self, path: &Path) -> Result<(), io::Error> {
        let directory = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the settings path has no parent directory: {}",
                    path.display()
                ),
            )
        })?;
        std::fs::create_dir_all(directory)?;

        // Deletes itself on drop; a failed write leaves no .tmp file behind.
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|err| err.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config {
            custom_save_path: "/tmp/saves".to_string(),
            language: "en".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        sample().save(&path).unwrap();
        assert_eq!(Config::load(&path), sample());
    }

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&dir.path().join("nothing-here.json"));
        assert_eq!(config, Config::default());
    }

    #[test]
    fn creates_the_missing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("deeper").join("config.json");
        assert!(!path.parent().unwrap().exists());

        sample().save(&path).unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"truncated": "#).unwrap();

        assert_eq!(Config::load(&path), Config::default());
    }

    #[test]
    fn unknown_keys_do_not_discard_known_ones() {
        // The Python dictionary carried extra keys. serde ignores unknown
        // fields by default; what matters is that the known ones are still
        // read.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"language":"tr","from_the_future":42}"#).unwrap();

        assert_eq!(Config::load(&path).language, "tr");
    }

    #[test]
    fn ui_scale_defaults_to_automatic() {
        assert_eq!(Config::default().ui_scale(), None);
    }

    #[test]
    fn a_sane_ui_scale_passes_through() {
        let config = Config {
            ui_scale: 1.25,
            ..Default::default()
        };
        assert_eq!(config.ui_scale(), Some(1.25));
    }

    #[test]
    fn a_hostile_ui_scale_cannot_reach_the_renderer() {
        // `set_zoom_factor` performs no validation and the value goes
        // straight into font rasterization; an infinite or negative scale
        // could kill the app before the UI ever renders.
        for hostile in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -1.0, 0.0] {
            let config = Config {
                ui_scale: hostile,
                ..Default::default()
            };
            match config.ui_scale() {
                None => {}
                Some(value) => panic!("{hostile} should fall back to automatic, got: {value}"),
            }
        }

        // Finite but extreme values are clamped, not rejected.
        for (raw, expected) in [(1e30_f32, MAX_UI_SCALE), (0.0001, MIN_UI_SCALE)] {
            let config = Config {
                ui_scale: raw,
                ..Default::default()
            };
            assert_eq!(config.ui_scale(), Some(expected), "raw value {raw}");
        }
    }

    #[test]
    fn a_corrupt_ui_scale_on_disk_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        // 1e400 is valid JSON; since it exceeds the f64 range, it parses to
        // infinity.
        std::fs::write(&path, r#"{"language":"tr","ui_scale":1e400}"#).unwrap();

        let config = Config::load(&path);
        assert_eq!(config.ui_scale(), None);
    }

    #[test]
    fn auto_backup_is_off_by_default() {
        let config = Config::default();
        assert_eq!(config.auto_backup_interval(), None);
        assert_eq!(config.auto_backup_keep(), None);
    }

    #[test]
    fn an_absurd_auto_backup_interval_is_clamped() {
        // A backup every second fills the disk; one every ten years is a
        // roundabout way of saying "off". Both get pulled into a usable
        // range.
        let fast = Config {
            auto_backup_minutes: 1,
            ..Default::default()
        };
        assert_eq!(
            fast.auto_backup_interval(),
            Some(std::time::Duration::from_mins(1))
        );

        let slow = Config {
            auto_backup_minutes: u32::MAX,
            ..Default::default()
        };
        assert_eq!(
            slow.auto_backup_interval(),
            Some(std::time::Duration::from_secs(
                u64::from(MAX_AUTO_BACKUP_MINUTES) * 60
            ))
        );
    }

    #[test]
    fn the_retention_count_is_clamped_too() {
        let config = Config {
            auto_backup_keep: u32::MAX,
            ..Default::default()
        };
        assert_eq!(
            config.auto_backup_keep(),
            Some(MAX_AUTO_BACKUP_KEEP as usize)
        );
    }

    #[test]
    fn missing_keys_fall_back_per_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"language":"en"}"#).unwrap();

        let config = Config::load(&path);
        assert_eq!(config.language, "en");
        assert_eq!(config.custom_save_path, "");
    }

    #[test]
    fn leaves_no_temp_files_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        sample().save(&path).unwrap();
        sample().save(&path).unwrap();

        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("config.json")]);
    }

    #[test]
    fn save_reports_failure_instead_of_pretending() {
        // A file sits where the parent directory should be; create_dir_all
        // must fail.
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();

        assert!(sample().save(&blocker.join("config.json")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn existing_config_survives_a_failed_write() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        sample().save(&path).unwrap();
        let original = std::fs::read_to_string(&path).unwrap();

        // Make the directory read-only: the temp file cannot be created.
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o500);
        std::fs::set_permissions(dir.path(), perms).unwrap();

        let outcome = Config {
            custom_save_path: "/should/not/land".to_string(),
            language: "de".to_string(),
            ..Default::default()
        }
        .save(&path);

        // Restore permissions so it can be deleted (before the assertions,
        // so the tempdir can be cleaned up even if one panics).
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o700);
        std::fs::set_permissions(dir.path(), perms).unwrap();

        assert!(outcome.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
