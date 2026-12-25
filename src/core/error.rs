use std::path::{Path, PathBuf};

/// The reason a save operation failed.
///
/// `Cancelled` is deliberately an error variant: it's the counterpart of
/// Python's `OperationCancelled` exception and propagates via `?` up to the
/// top of the call stack. The caller treats it as a clean stop, not an error.
///
/// The messages here are internal: English, for the log. What the user reads
/// comes from [`crate::i18n::Lang::describe_error`], in their own language.
#[derive(Debug, thiserror::Error)]
pub enum OpError {
    #[error("operation cancelled")]
    Cancelled,

    /// Carries which path failed. A bare `io::Error` says "file not found"
    /// but not which file; that's not enough for a message shown to the user
    /// as-is.
    ///
    /// `{path:?}` is deliberately not `Display`: this message is also
    /// written to the log, and on Linux a file name can contain a newline.
    /// Escaping happens in one place, at the source; every call that logs an
    /// `OpError` is automatically safe as a result.
    #[error("{path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("archive could not be read: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("archive is empty")]
    EmptyArchive,

    /// The archive's **own declared** size is over the limit.
    #[error("archive extracts to {} GB, over the {} GB limit", as_gb(*actual), as_gb(*limit))]
    TooLarge { actual: u64, limit: u64 },

    /// The archive extracted more than it declared, and the limit was
    /// exceeded during extraction.
    ///
    /// A separate variant from [`OpError::TooLarge`], because there the
    /// actual size is known; here it isn't, since the operation is stopped
    /// the moment it hits the limit. Describing both with a single variant
    /// would mean the message lies.
    #[error("archive is larger than it declares: the {} GB limit was exceeded during extraction", as_gb(*limit))]
    ExtractionExceededLimit { limit: u64 },

    /// The destination has entries that clash with the archive's top-level
    /// names.
    ///
    /// Names are carried along: the UI should be able to show which saves
    /// clash.
    #[error("the target already has entries named: {}", .0.join(", "))]
    Conflicts(Vec<String>),

    /// The archive contains an entry that tries to write outside the target
    /// directory.
    ///
    /// `{0:?}` deliberately: this string is entirely under the control of
    /// whoever produced the archive, and the message is also written to the
    /// log. If written with `Display`, an entry whose name contains a
    /// newline could inject forged log lines into the log file.
    #[error("unsafe path in the archive: {0:?}")]
    UnsafePath(String),

    /// A million consecutively numbered candidates (`_2` through
    /// `_1_000_001`) were all already taken.
    ///
    /// `{path:?}` deliberately: this message is also written to the log, and
    /// on Linux a file name can contain a newline.
    #[error("no free name found for {path:?}")]
    NoUniqueName { path: PathBuf },

    /// The worker thread panicked; carries the panic message for the log.
    #[error("background operation panicked: {0}")]
    WorkerPanicked(String),

    /// The worker thread ended without reporting any result.
    #[error("background operation ended unexpectedly")]
    WorkerDied,
}

impl OpError {
    /// Shortcut for wrapping an `io::Error` with path information.
    ///
    /// Usage: `fs::copy(a, b).map_err(OpError::io(&b))?`
    pub fn io(path: impl AsRef<Path>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.as_ref().to_path_buf();
        move |source| OpError::Io { path, source }
    }
}

// Display-only GB figure for an error message; byte counts here are file
// sizes, far below 2^53, so the f64 conversion is exact.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn as_gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1024.0_f64.powi(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_error_message_names_the_path() {
        let err = OpError::io("/tmp/save/player.ttp")(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        ));
        let text = err.to_string();
        assert!(text.contains("/tmp/save/player.ttp"), "{text}");
        assert!(text.contains("access denied"), "{text}");
    }

    #[test]
    fn a_path_with_a_newline_cannot_forge_a_log_line() {
        // On Linux a file name can contain a newline. This message is
        // written to the log; without escaping, a forged log line could be
        // produced.
        let err = OpError::io("/tmp/Save\n[2026-08-17] ERROR forged")(std::io::Error::other("x"));
        let text = err.to_string();
        assert!(!text.contains('\n'), "line is split: {text}");
        assert!(text.contains("\\n"), "{text}");
    }

    #[test]
    fn an_unsafe_archive_name_with_a_newline_is_escaped() {
        // This string is entirely under the control of whoever produced the
        // archive.
        let err = OpError::UnsafePath("evil\n[2026-08-17] INFO forged".to_string());
        assert!(!err.to_string().contains('\n'), "{err}");
    }

    #[test]
    fn a_no_unique_name_path_with_a_newline_cannot_forge_a_log_line() {
        // Same escaping requirement as the `Io` variant: this message is
        // written to the log, and on Linux a file name can contain a
        // newline.
        let err = OpError::NoUniqueName {
            path: PathBuf::from("/tmp/Save\n[2026-08-17] ERROR forged"),
        };
        let text = err.to_string();
        assert!(!text.contains('\n'), "line is split: {text}");
        assert!(text.contains("\\n"), "{text}");
    }

    #[test]
    fn conflicts_lists_every_clashing_name() {
        let err = OpError::Conflicts(vec!["SaveA".to_string(), "SaveB".to_string()]);
        assert!(err.to_string().contains("SaveA, SaveB"), "{err}");
    }

    #[test]
    fn too_large_reports_both_sizes_in_gb() {
        let err = OpError::TooLarge {
            actual: 25 * 1024_u64.pow(3),
            limit: 20 * 1024_u64.pow(3),
        };
        assert_eq!(
            err.to_string(),
            "archive extracts to 25.0 GB, over the 20.0 GB limit"
        );
    }
}
