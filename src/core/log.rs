//! Logging setup.
//!
//! We preserve the rule from the Python version: this module **never** takes
//! the app down, under any circumstance. An installation in a read-only
//! location (e.g. `C:\Program Files`) cannot open a log file; that's not a
//! reason to kill the app before there's even a UI on screen.

use flexi_logger::{Cleanup, Criterion, Duplicate, FileSpec, LoggerHandle, Naming};
use std::path::Path;

/// The Python side uses `RotatingFileHandler(maxBytes=1_000_000, backupCount=3)`.
const MAX_LOG_BYTES: u64 = 1_000_000;
const KEPT_LOG_FILES: usize = 3;

/// Verbose logging if `SEVENDAYS_DEBUG` is set — same variable name as Python.
///
/// The level is deliberately narrowed to our own crate. Writing a plain
/// `"info"` makes zbus, wgpu and winit dump their own INFO records into the
/// file too, and a single launch produces 2 KB of noise — making the log the
/// user attaches to a bug report unreadable. The Python side didn't have
/// this problem, because there only the logger named `7DaysToBackup` wrote
/// to the file.
///
/// If third-party records are genuinely needed, `RUST_LOG` overrides this
/// setting (`try_with_env_or_str`).
fn level_spec(debug_requested: bool) -> &'static str {
    if debug_requested {
        "warn, seven_days_to_backup=debug"
    } else {
        "warn, seven_days_to_backup=info"
    }
}

fn debug_requested() -> bool {
    std::env::var_os("SEVENDAYS_DEBUG").is_some_and(|value| !value.is_empty())
}

fn file_logger(
    level: &str,
    directory: &Path,
) -> Result<LoggerHandle, flexi_logger::FlexiLoggerError> {
    flexi_logger::Logger::try_with_env_or_str(level)?
        .log_to_file(
            FileSpec::default()
                .directory(directory)
                .basename("debug")
                .suffix("log"),
        )
        .rotate(
            Criterion::Size(MAX_LOG_BYTES),
            Naming::Numbers,
            Cleanup::KeepLogFiles(KEPT_LOG_FILES),
        )
        .duplicate_to_stderr(Duplicate::Info)
        .start()
}

/// Starts logging.
///
/// The returned handle **must be kept alive**: when it drops, `flexi_logger`
/// flushes the buffer and closes the file. `main` holds onto it for the
/// lifetime of the app.
///
/// If setting up file logging fails, it falls back to stderr only; if that
/// fails too, the app continues without logging.
pub fn init() -> Option<LoggerHandle> {
    let level = level_spec(debug_requested());
    let directory = crate::core::paths::log_dir();

    match file_logger(level, &directory) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!(
                "Günlük dosyası açılamadı ({}): {err}. Yalnızca stderr kullanılacak.",
                directory.display()
            );
            flexi_logger::Logger::try_with_env_or_str(level)
                .and_then(flexi_logger::Logger::start)
                .ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_flag_selects_the_verbose_level() {
        assert!(level_spec(true).contains("seven_days_to_backup=debug"));
        assert!(level_spec(false).contains("seven_days_to_backup=info"));
    }

    #[test]
    fn third_party_crates_are_held_at_warn() {
        // Without this narrowing, zbus/wgpu/winit fill up the log in a
        // single launch.
        for spec in [level_spec(true), level_spec(false)] {
            assert!(spec.starts_with("warn"), "{spec}");
        }
    }

    /// Since only one global logger can be registered per process, this is
    /// the **only** test on the logging side that starts a logger. If a
    /// second one were added, `start()` would return `SetLoggerError` and
    /// the tests would become order-dependent.
    #[test]
    fn file_logger_writes_into_the_requested_directory() {
        let dir = tempfile::tempdir().unwrap();
        let handle = file_logger("info", dir.path()).expect("logger kurulmalı");

        // The file is created lazily: the directory stays empty until a
        // record is written and the buffer is flushed.
        ::log::info!("test kaydı");
        handle.flush();

        let created: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            created.iter().any(|name| name.contains("debug")),
            "günlük dosyası oluşmadı: {created:?}"
        );
    }
}
