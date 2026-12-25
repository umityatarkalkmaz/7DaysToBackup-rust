//! Save folder operations: back up, delete, export, import.
//!
//! Deliberately free of `egui`: so these can be tested headlessly and also
//! run on a worker thread without touching a widget. Every long-running
//! function takes a [`ProgressSink`]; the UI supplies the real one, tests
//! supply a fake.

use crate::core::OpError;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// An archive that claims to extract to more than this is rejected rather
/// than being allowed to fill up the user's disk. Generous by a wide margin
/// for a real save.
pub const MAX_EXTRACT_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Default compression level.
///
/// 1 instead of zlib's default of 6: save content is dominated by region
/// data that's already compressed, and level 6 spends ~20% more time in
/// practice for an archive of about the same size.
pub const DEFAULT_COMPRESSION_LEVEL: i64 = 1;

/// Progress reporting and cancellation checking.
///
/// Python took two separate callbacks (`progress` and `is_cancelled`).
/// Merging them into a single call makes one call per file instead of two,
/// and more importantly makes the "forgot to check cancellation" mistake
/// structurally impossible: every place that reports progress simultaneously
/// checks for cancellation too.
pub trait ProgressSink {
    /// Returns [`OpError::Cancelled`] if cancelled; the caller stops via `?`.
    ///
    /// # Errors
    ///
    /// Returns [`OpError::Cancelled`] if the operation has been cancelled.
    fn tick(&self, done: u64, total: u64) -> Result<(), OpError>;
}

/// For callers that don't care about progress.
pub struct NoopSink;

impl ProgressSink for NoopSink {
    fn tick(&self, _done: u64, _total: u64) -> Result<(), OpError> {
        Ok(())
    }
}

/// The marker that separates the save name from the timestamp in a backup
/// folder name.
pub const BACKUP_MARKER: &str = "_backup_";

/// The timestamp format.
///
/// A constant so both generation ([`timestamp_suffix`]) and parsing
/// ([`parse_backup_name`]) are fed from the one place: if the two drifted
/// apart, backups already taken would become invisible in their own history.
const TIMESTAMP_FORMAT: &str = "%Y.%m.%d-%H.%M.%S";

/// The timestamp shared by backup and export — kept in one place so the two
/// can't drift apart.
///
/// Local time is deliberate: the file name should carry the user's clock.
/// `chrono::Local` was chosen because the `time` crate's `now_local()`
/// function fails with `IndeterminateOffset` on Unix in multi-threaded
/// processes — and this app runs operations on worker threads.
#[must_use]
pub fn timestamp_suffix() -> String {
    chrono::Local::now().format(TIMESTAMP_FORMAT).to_string()
}

/// What an automatic backup's folder name carries after the timestamp.
///
/// It is what allows [`prune_automatic_backups`] to leave everything else
/// alone. The mark is in the name and not in a file inside the folder, because
/// a backup has to stay an exact copy of the save.
const AUTOMATIC_SUFFIX: &str = "_auto";

/// What an automatic backup taken now adds to the save's folder name.
#[must_use]
pub fn automatic_backup_suffix() -> String {
    format!("{BACKUP_MARKER}{}{AUTOMATIC_SUFFIX}", timestamp_suffix())
}

/// A parsed backup folder name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupName {
    /// The name of the save the backup was taken from.
    pub save: String,
    /// The moment the backup was taken (local time).
    pub taken_at: chrono::NaiveDateTime,
    /// Whether the name marks it as an automatic backup.
    ///
    /// `false` also covers automatic backups from versions that did not mark
    /// them; those cannot be told apart from manual ones.
    pub automatic: bool,
    /// The counter [`unique_path`] appends if a second backup was taken in
    /// the same second.
    pub counter: Option<u64>,
}

/// Parses a folder name of the form `<save>_backup_<timestamp>`, optionally
/// followed by `_auto` and by a collision counter, in that order.
///
/// Backups sit in the same folder as saves (so the game can see them as
/// saves, and so backups of old versions don't get orphaned), so the name is
/// the UI's only way to tell the two apart.
///
/// **The timestamp must be parseable.** Just searching for `_backup_` would
/// count a save genuinely named `November_backup_attempt` as a backup, and
/// the user's save would vanish from the list.
///
/// The separator is searched for **from the end**: for the name
/// `A_backup_B_backup_<stamp>`, the save is `A_backup_B`.
#[must_use]
pub fn parse_backup_name(dir_name: &str) -> Option<BackupName> {
    use chrono::NaiveDateTime;

    let (save, rest) = dir_name.rsplit_once(BACKUP_MARKER)?;
    if save.is_empty() {
        return None;
    }

    // The timestamp itself contains no `_`, so the first one ends it.
    let (stamp, tail) = rest
        .find('_')
        .map_or((rest, ""), |index| rest.split_at(index));
    let taken_at = NaiveDateTime::parse_from_str(stamp, TIMESTAMP_FORMAT).ok()?;

    let (automatic, tail) = match tail.strip_prefix(AUTOMATIC_SUFFIX) {
        Some(after) => (true, after),
        None => (false, tail),
    };
    let counter = if tail.is_empty() {
        None
    } else {
        Some(tail.strip_prefix('_')?.parse::<u64>().ok()?)
    };

    Some(BackupName {
        save: save.to_owned(),
        taken_at,
        automatic,
        counter,
    })
}

/// Whether a path is a directory or a file. Needed by [`unique_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Dir,
    File,
}

/// Returns `path` if it's free, or an empty name in the form `path_2` /
/// `path_3` ... if it's taken.
///
/// The timestamp's resolution is one second, so two backups taken in the
/// same second would otherwise collide.
///
/// **Deliberate deviation from Python.** There, `os.path.splitext` is used,
/// and it splits on the *last* dot. Since a backup folder name looks like
/// `SaveA_backup_2026.08.16-14.30.00`, a collision produced a mangled name
/// like `SaveA_backup_2026.08.16-14.30_2.00`. Here, extension parsing only
/// happens for files; zip naming stays byte-for-byte the same as Python.
///
/// # Errors
///
/// Returns [`OpError::NoUniqueName`] if a million consecutively numbered
/// candidates (`_2` through `_1_000_001`) are all already taken — a bound no
/// real save directory reaches.
pub fn unique_path(path: impl Into<PathBuf>, kind: PathKind) -> Result<PathBuf, OpError> {
    let path = path.into();
    if !path.exists() {
        return Ok(path);
    }

    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let (stem, extension) = match kind {
        PathKind::Dir => (name.as_str(), ""),
        // The `i > 0` condition instead of just `rfind`: ".bashrc" is
        // entirely a name, not an extension. Python's splitext behaves the
        // same way.
        PathKind::File => match name.rfind('.') {
            Some(index) if index > 0 => (&name[..index], &name[index..]),
            _ => (name.as_str(), ""),
        },
    };

    // Upper bound is a formality: no real save directory ever collides a
    // million times over. Bounding the range (instead of `2u64..`) keeps the
    // iterator provably finite without changing behaviour below that bound.
    (2u64..1_000_002)
        .map(|counter| parent.join(format!("{stem}_{counter}{extension}")))
        .find(|candidate| !candidate.exists())
        .ok_or(OpError::NoUniqueName { path })
}

/// A guard that deletes the target when dropped.
///
/// Python wrote `try/except BaseException: rmtree(); raise`. RAII is
/// superior to that: it works on an early `?` return as well as on panic,
/// and it can't be forgotten at the call site.
struct CleanupGuard {
    path: PathBuf,
    kind: PathKind,
    armed: bool,
}

impl CleanupGuard {
    fn arm(path: &Path, kind: PathKind) -> Self {
        Self {
            path: path.to_path_buf(),
            kind,
            armed: true,
        }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // An error during cleanup is swallowed: we're already handling a
        // failure, stacking a second error on top of it wouldn't gain the
        // user anything.
        let _ = match self.kind {
            PathKind::Dir => fs::remove_dir_all(&self.path),
            PathKind::File => fs::remove_file(&self.path),
        };
    }
}

/// Converts a `walkdir` error into an `OpError` with path information.
fn walk_error(root: &Path) -> impl Fn(walkdir::Error) -> OpError + use<'_> {
    move |err| {
        let path = err.path().unwrap_or(root).to_path_buf();
        OpError::Io {
            path,
            source: err
                .into_io_error()
                .unwrap_or_else(|| io::Error::other("the directory tree contains a loop")),
        }
    }
}

/// Walks the tree and returns the files.
///
/// `sort_by_file_name`: so progress reporting and tests are deterministic.
/// Symlinks are not followed (walkdir's default), like Python's `os.walk`.
fn walk_files(root: &Path) -> Result<Vec<PathBuf>, OpError> {
    let mut found = Vec::new();
    for entry in WalkDir::new(root).sort_by_file_name() {
        let entry = entry.map_err(walk_error(root))?;
        if !entry.file_type().is_dir() && entry.depth() > 0 {
            found.push(entry.into_path());
        }
    }
    Ok(found)
}

/// Carries over the modification time, for `shutil.copy2` parity.
///
/// `fs::copy` copies permission bits but not mtime. Failure **doesn't fail
/// the backup**: a backup with correct content but a wrong timestamp is far
/// better than no backup at all. On Windows, a copy of a read-only source is
/// also read-only, and the mtime write is rejected; in that case the flag is
/// temporarily cleared and restored.
///
/// The timestamp comes in as a parameter, it's not re-read from the source:
/// `walkdir` has already made that `stat` call during the walk.
fn apply_mtime(source: &Path, target: &Path, mtime: filetime::FileTime) {
    if filetime::set_file_mtime(target, mtime).is_ok() {
        return;
    }
    if retry_without_readonly(target, mtime) {
        return;
    }

    log::warn!(
        "Could not carry over the modification time: {} -> {}",
        source.display(),
        target.display()
    );
}

/// Temporarily clears the read-only flag and retries the mtime write.
///
/// Only compiled on Windows. On Unix, `set_readonly(false)` makes the file
/// **world-writable** (clippy's `permissions_set_readonly_false` rightly
/// warns about this), and it's unnecessary there anyway: writing mtime on
/// Unix requires ownership of the file, not write permission.
#[cfg(windows)]
fn retry_without_readonly(target: &Path, mtime: filetime::FileTime) -> bool {
    let Ok(metadata) = fs::metadata(target) else {
        return false;
    };
    let mut permissions = metadata.permissions();
    if !permissions.readonly() {
        return false;
    }

    permissions.set_readonly(false);
    if fs::set_permissions(target, permissions).is_err() {
        return false;
    }

    let succeeded = filetime::set_file_mtime(target, mtime).is_ok();

    // Restore the flag: the copy should keep the same permissions as the
    // source.
    if let Ok(metadata) = fs::metadata(target) {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(true);
        let _ = fs::set_permissions(target, permissions);
    }
    succeeded
}

#[cfg(not(windows))]
fn retry_without_readonly(_target: &Path, _mtime: filetime::FileTime) -> bool {
    false
}

/// Reports progress for a multi-save operation in terms of **save count**.
///
/// Reporting by file count would require walking every save upfront, which
/// would mean a long silence at the start of the job. Save-level granularity
/// is both understandable ("3 / 7") and free.
///
/// Cancellation is still checked on every inner `tick` call: the wrapper
/// forwards the call to the underlying sink unchanged.
struct PerSave<'a> {
    inner: &'a dyn ProgressSink,
    done: u64,
    total: u64,
}

impl ProgressSink for PerSave<'_> {
    fn tick(&self, _done: u64, _total: u64) -> Result<(), OpError> {
        self.inner.tick(self.done, self.total)
    }
}

/// Copies several saves in sequence.
///
/// If interrupted, backups completed up to that point **stay**: each one is
/// a valid backup on its own, and deleting them wouldn't gain the user
/// anything. The one incomplete copy is cleaned up by `copy_save`'s own
/// guard.
///
/// # Errors
///
/// Returns an error if the sink reports cancellation or if any single
/// `copy_save` call fails (see its own `# Errors`).
pub fn copy_saves(pairs: &[(PathBuf, PathBuf)], sink: &dyn ProgressSink) -> Result<(), OpError> {
    let total = pairs.len() as u64;
    for (index, (source, destination)) in pairs.iter().enumerate() {
        let done = index as u64 + 1;
        sink.tick(done, total)?;
        copy_save(
            source,
            destination,
            &PerSave {
                inner: sink,
                done,
                total,
            },
        )?;
    }
    Ok(())
}

/// Deletes several saves in sequence.
///
/// # Errors
///
/// Returns an error if any single `delete_save` call fails (see its own
/// `# Errors`).
pub fn delete_saves(sources: &[PathBuf], sink: &dyn ProgressSink) -> Result<(), OpError> {
    let total = sources.len() as u64;
    for (index, source) in sources.iter().enumerate() {
        let done = index as u64 + 1;
        delete_save(
            source,
            &PerSave {
                inner: sink,
                done,
                total,
            },
        )?;
    }
    Ok(())
}

/// Copies a save directory.
///
/// On cancellation or error, the incomplete destination is deleted. Leaving
/// it behind would mean putting a half-copied directory into the save
/// folder, and the app (and the game) would list it as a real save.
/// The chunk size at which cancellation checking and the byte budget are
/// polled.
///
/// `io::copy` copies a stream through to the end without interruption; for a
/// single region file of hundreds of megabytes, "Cancel" wouldn't respond
/// until that file finished. 1 MiB is large enough not to hurt throughput,
/// small enough not to make the cancellation delay noticeable.
const CANCEL_CHUNK: u64 = 1024 * 1024;

/// Copies in chunks; listens for cancellation on every chunk and never
/// writes more than one byte past `limit`.
///
/// `limit` is `u64::MAX` when there is no limit. The return value is the
/// number of bytes written; the caller decides whether it exceeds `limit` —
/// this lets the helper be used both without a budget (export) and with one
/// (import).
fn copy_chunked(
    reader: &mut impl io::Read,
    writer: &mut impl io::Write,
    sink: &dyn ProgressSink,
    progress: (u64, u64),
    limit: u64,
    error_path: &Path,
) -> Result<u64, OpError> {
    // One more: whether it overflows can only be known by attempting to read
    // past the limit.
    let ceiling = limit.saturating_add(1);
    let mut written = 0u64;

    while written < ceiling {
        let want = CANCEL_CHUNK.min(ceiling - written);
        let copied = io::copy(&mut io::Read::take(&mut *reader, want), writer)
            .map_err(OpError::io(error_path))?;
        written += copied;
        if copied < want {
            break; // source is exhausted
        }
        sink.tick(progress.0, progress.1)?;
    }

    Ok(written)
}

/// A file to be copied: its path relative to the source, and the mtime read
/// during the walk.
///
/// Only the **relative** path is stored; the absolute path is built with
/// `source.join(...)`. Keeping two `PathBuf`s per entry would mean dozens of
/// unnecessary MB for a save with tens of thousands of files.
struct PendingCopy {
    relative: PathBuf,
    mtime: Option<filetime::FileTime>,
}

/// Copies a save directory tree from `source` to `destination`.
///
/// # Errors
///
/// Returns an error if the destination directory tree cannot be created, if
/// walking `source` fails, if a file cannot be copied, or if the sink
/// reports cancellation.
///
/// # Panics
///
/// Panics if `walkdir` yields an entry outside `source` — it never does in
/// practice, since it only descends from `source` itself.
pub fn copy_save(
    source: &Path,
    destination: &Path,
    sink: &dyn ProgressSink,
) -> Result<(), OpError> {
    let guard = CleanupGuard::arm(destination, PathKind::Dir);
    fs::create_dir_all(destination).map_err(OpError::io(destination))?;

    // **Single walk.** The tree used to be walked twice (once for files,
    // once for directories so empty ones are preserved), and
    // `create_dir_all(parent)` plus `fs::metadata` were called separately
    // for every file too. Measured (20,000 files, NVMe): 991 ms → 877 ms;
    // `create_dir_all` 20,400 → 401, unnecessary `metadata` 20,000 → 0.
    //
    // Directories are created as soon as they're seen. Since `walkdir`
    // proceeds top-down, the parent directory already comes first anyway,
    // but `create_dir_all` is still used: code that doesn't lean on
    // ordering doesn't silently break if the order changes.
    let mut files: Vec<PendingCopy> = Vec::new();
    for entry in WalkDir::new(source).sort_by_file_name() {
        let entry = entry.map_err(walk_error(source))?;
        if entry.depth() == 0 {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(source)
            .expect("walkdir only yields paths below its root")
            .to_path_buf();

        if entry.file_type().is_dir() {
            let target = destination.join(&relative);
            fs::create_dir_all(&target).map_err(OpError::io(&target))?;
        } else {
            files.push(PendingCopy {
                mtime: entry
                    .metadata()
                    .ok()
                    .map(|meta| filetime::FileTime::from_last_modification_time(&meta)),
                relative,
            });
        }
    }

    let total = files.len() as u64;
    for (index, file) in files.iter().enumerate() {
        sink.tick(index as u64 + 1, total)?;

        let from = source.join(&file.relative);
        let target = destination.join(&file.relative);
        fs::copy(&from, &target).map_err(OpError::io(&target))?;
        if let Some(mtime) = file.mtime {
            apply_mtime(&from, &target, mtime);
        }
    }

    guard.disarm();
    Ok(())
}

/// A guard that restores the old save if the restore is interrupted midway.
struct RestoreGuard {
    save: PathBuf,
    safety: PathBuf,
    armed: bool,
}

impl RestoreGuard {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // The incomplete copy is removed, then it's renamed back to the old
        // save name. Either step can fail; in that case the user's data
        // still sits in the folder named `safety` — nothing is lost, only
        // the name is different.
        let _ = fs::remove_dir_all(&self.save);
        let _ = fs::rename(&self.safety, &self.save);
    }
}

/// Restores a backup over the save.
///
/// **Not destructive.** The existing save isn't deleted; it's **renamed** to
/// `safety`, so it shows up in history as a new backup. Renaming instead of
/// copying is instant, doesn't double the disk usage, and can be undone on
/// failure — all three properties are preferable to copying in a backup
/// tool. Since `safety` sits in the same map folder, the rename always stays
/// on the same file system.
///
/// A user who restores the wrong backup can get back to the state before
/// the operation via the new entry that just appeared in history.
///
/// # Errors
///
/// Returns an error if `save` cannot be renamed to `safety`, or if copying
/// `backup` over `save` afterwards fails (see [`copy_save`]'s `# Errors`).
pub fn restore_save(
    backup: &Path,
    save: &Path,
    safety: &Path,
    sink: &dyn ProgressSink,
) -> Result<(), OpError> {
    fs::rename(save, safety).map_err(OpError::io(save))?;

    let guard = RestoreGuard {
        save: save.to_path_buf(),
        safety: safety.to_path_buf(),
        armed: true,
    };
    copy_save(backup, save, sink)?;
    guard.disarm();
    Ok(())
}

/// Keeps the newest `keep` automatic backups of a save, deletes the rest.
///
/// For auto-backup: a scheduler that runs continuously without pruning would
/// fill up the disk.
///
/// **Only backups marked as automatic are deleted or counted.** A manual
/// backup, the copy a restore sets aside, and any backup from before the mark
/// existed stay until the user deletes them: a leftover folder costs disk
/// space, a wrongly deleted one cannot be brought back.
///
/// Returns the number of backups removed. A single backup failing to delete
/// doesn't fail the operation — pruning is a maintenance task, not the
/// backup itself; the error is logged and the rest continue.
///
/// # Errors
///
/// Returns an error if `map_dir` cannot be read.
pub fn prune_automatic_backups(map_dir: &Path, save: &str, keep: usize) -> Result<usize, OpError> {
    let entries = fs::read_dir(map_dir).map_err(OpError::io(map_dir))?;

    let mut found: Vec<(PathBuf, BackupName)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let parsed = parse_backup_name(&name)?;
            (parsed.automatic && parsed.save == save).then(|| (entry.path(), parsed))
        })
        .collect();

    if found.len() <= keep {
        return Ok(0);
    }

    // Newest to oldest; the first `keep` entries stay.
    found.sort_by_key(|(_, parsed)| std::cmp::Reverse((parsed.taken_at, parsed.counter)));

    let mut removed = 0;
    for (path, _) in found.into_iter().skip(keep) {
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(error) => log::warn!("Could not delete old backup {}: {error}", path.display()),
        }
    }
    Ok(removed)
}

/// Deletes a save directory.
///
/// Deliberately not cancellable: stopping partway would leave behind a
/// partially deleted save, which is worse than finishing the job.
///
/// # Errors
///
/// Returns an error if `source` cannot be removed.
pub fn delete_save(source: &Path, sink: &dyn ProgressSink) -> Result<(), OpError> {
    fs::remove_dir_all(source).map_err(OpError::io(source))?;
    // In an operation that can't be cancelled, `tick`'s cancellation signal
    // is meaningless; it's called only to report progress.
    let _ = sink.tick(1, 1);
    Ok(())
}

/// Zip entry name: must be separated by `/` on every platform.
///
/// On Windows, `Path` components join with `\`, and an archive written that
/// way shows up on Linux/macOS as a single long file name. Python's
/// `zipfile.write` performed this conversion automatically.
fn zip_entry_name(relative: &Path) -> String {
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Zips a save directory.
///
/// # Errors
///
/// Returns an error if walking `source` fails, or if writing the zip fails
/// (see [`export_saves`]'s `# Errors`).
pub fn export_save(
    source: &Path,
    zip_path: &Path,
    compression_level: i64,
    sink: &dyn ProgressSink,
) -> Result<(), OpError> {
    export_saves(
        std::slice::from_ref(&source.to_path_buf()),
        zip_path,
        compression_level,
        sink,
    )
}

/// Puts several saves into a **single** zip; each save is a separate branch
/// at the archive's root.
///
/// A multi-root archive requires no extra work on the import side:
/// [`archive_conflicts`] already checks **every** top-level entry.
///
/// # Errors
///
/// Returns an error if walking any `sources` entry fails, if the zip file
/// cannot be created or written, or if the sink reports cancellation.
///
/// # Panics
///
/// Panics if `walkdir` yields a path outside its own base directory — it
/// never does in practice, since it only descends from that directory.
pub fn export_saves(
    sources: &[PathBuf],
    zip_path: &Path,
    compression_level: i64,
    sink: &dyn ProgressSink,
) -> Result<(), OpError> {
    // All files are collected upfront: the progress ratio is only
    // meaningful once the total is known, and this walk is immeasurably
    // cheap next to the compression itself.
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    for source in sources {
        // We make paths relative to the parent directory so the save name
        // stays at the archive's root.
        let base = source.parent().unwrap_or(source);
        for path in walk_files(source)? {
            let relative = path
                .strip_prefix(base)
                .expect("walkdir only yields paths below its root")
                .to_path_buf();
            files.push((path, relative));
        }
    }
    let total = files.len() as u64;

    let guard = CleanupGuard::arm(zip_path, PathKind::File);
    let file = fs::File::create(zip_path).map_err(OpError::io(zip_path))?;
    let mut writer = zip::ZipWriter::new(io::BufWriter::new(file));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(compression_level));

    for (index, (path, relative)) in files.iter().enumerate() {
        let done = index as u64 + 1;
        sink.tick(done, total)?;

        writer.start_file(zip_entry_name(relative), options)?;
        let mut input = fs::File::open(path).map_err(OpError::io(path))?;
        // Copied as a stream: a large region file is never loaded into
        // memory. Being chunked lets cancellation respond even in the
        // middle of a file.
        copy_chunked(&mut input, &mut writer, sink, (done, total), u64::MAX, path)?;
    }

    writer.finish()?;
    guard.disarm();
    Ok(())
}

/// The top-level names in an already-open archive that already exist inside
/// `target_dir`.
///
/// **Every** top-level entry is checked. Looking only at the first one (as
/// the original Python did) let a multi-root archive, or an archive whose
/// first entry was a loose file, overwrite existing saves without warning.
///
/// Takes an **already-open archive**, not a path: so both
/// [`archive_conflicts`] and [`import_save`] use the same logic, and more
/// importantly so `import_save`'s check can operate on the handle it
/// already holds — see the explanation there.
fn conflicts_in<R: io::Read + io::Seek>(
    archive: &zip::ZipArchive<R>,
    target_dir: &Path,
) -> Vec<String> {
    let mut top_level = std::collections::BTreeSet::new();
    // A name that does not decode or is not a plain relative path is skipped
    // here: `import_save` rejects the archive as `UnsafePath` before it can
    // overwrite anything, and reporting it as a "conflict" would hide the
    // real reason.
    for name in archive.file_names().filter_map(Result::ok) {
        if let Some(first) = top_level_name(&name) {
            top_level.insert(first.to_string());
        }
    }

    top_level
        .into_iter()
        .filter(|name| entry_exists(&target_dir.join(name)))
        .collect()
}

/// Whether an archive entry name is a plain relative path.
///
/// The `enclosed_name()` of the `zip` crate is not enough on its own: it
/// normalizes where we want to refuse. It drops a leading `/` or drive letter
/// and turns `x/../SaveA/f` into `SaveA/f`, so an entry could land in a folder
/// its raw name does not mention.
fn is_plain_relative(name: &str) -> bool {
    let has_drive = matches!(name.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    !has_drive
        && !name.starts_with(['/', '\\'])
        && !name.split(['/', '\\']).any(|component| component == "..")
}

/// The folder (or loose file) an entry lands in directly below the target.
///
/// `.` components are skipped because extraction skips them too: `bsdtar`
/// writes `./SaveA/...`, and comparing the raw first component would look for
/// a save named `.`.
fn top_level_name(name: &str) -> Option<&str> {
    if !is_plain_relative(name) {
        return None;
    }
    name.split(['/', '\\'])
        .find(|component| !component.is_empty() && *component != ".")
}

/// Whether anything sits at `path`, including a dangling symlink.
fn entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The top-level names in the archive that already exist inside `target_dir`.
///
/// The UI's up-front check: so it can show the user the clashing names
/// before the progress window even opens. Extraction's safety does **not**
/// depend on this; [`import_save`] performs the same check itself.
///
/// # Errors
///
/// Returns an error if `zip_path` cannot be opened or is not a valid zip
/// archive.
pub fn archive_conflicts(zip_path: &Path, target_dir: &Path) -> Result<Vec<String>, OpError> {
    let file = fs::File::open(zip_path).map_err(OpError::io(zip_path))?;
    let archive = zip::ZipArchive::new(io::BufReader::new(file))?;
    Ok(conflicts_in(&archive, target_dir))
}

/// A guard that rolls back the newly created top-level entries if the
/// operation is interrupted midway.
///
/// Everything it deletes was created by this operation: a top-level name is
/// recorded only through [`RollbackGuard::claim`], which refuses a name that
/// already exists. The user's own saves can therefore never end up in `roots`,
/// whatever the up-front conflict check concluded from the entry names.
struct RollbackGuard {
    target_dir: PathBuf,
    roots: std::collections::BTreeSet<String>,
    armed: bool,
}

impl RollbackGuard {
    fn new(target_dir: &Path) -> Self {
        Self {
            target_dir: target_dir.to_path_buf(),
            roots: std::collections::BTreeSet::new(),
            armed: true,
        }
    }

    /// Takes ownership of the top-level name `relative` lands in.
    ///
    /// Fails if that name exists and was not created by this operation.
    fn claim(&mut self, relative: &Path) -> Result<(), OpError> {
        let Some(first) = relative.components().next() else {
            return Ok(());
        };
        let name = first.as_os_str().to_string_lossy().into_owned();
        if self.roots.contains(&name) {
            return Ok(());
        }
        if entry_exists(&self.target_dir.join(&name)) {
            return Err(OpError::Conflicts(vec![name]));
        }
        self.roots.insert(name);
        Ok(())
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RollbackGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for root in &self.roots {
            let path = self.target_dir.join(root);
            let _ = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        }
    }
}

/// Extracts an archive into `target_dir` after validating it.
///
/// **Deliberate deviation from Python.** There, it relied on `CPython`'s
/// `ZipFile._extract_member` silently stripping drive letters and `..`
/// components; an entry trying to escape would silently land inside the
/// target anyway. `enclosed_name()` returns `None` for such an entry, and we
/// reject the archive: there's no reason to hide a corrupt or malicious
/// archive from the user.
///
/// # Errors
///
/// Returns an error if `zip_path` cannot be opened or is not a valid zip
/// archive, if the archive is empty, if it declares or would write more than
/// `max_bytes`, if an entry's name escapes `target_dir`, or if extraction
/// fails.
pub fn import_save(
    zip_path: &Path,
    target_dir: &Path,
    max_bytes: u64,
    sink: &dyn ProgressSink,
) -> Result<(), OpError> {
    let file = fs::File::open(zip_path).map_err(OpError::io(zip_path))?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file))?;

    if archive.is_empty() {
        return Err(OpError::EmptyArchive);
    }

    // The conflict check runs on **this function's own** handle. The UI
    // also checks up front separately (so it can show an error before the
    // progress window even opens), but the archive file could be replaced
    // between two separate opens. It exists to report every clashing name at
    // once; what keeps existing saves safe is `RollbackGuard::claim` below.
    let conflicts = conflicts_in(&archive, target_dir);
    if !conflicts.is_empty() {
        return Err(OpError::Conflicts(conflicts));
    }

    // Cheap elimination: the archive's **own declared** size. The actual
    // limit is enforced below, on the bytes really written — the size
    // field in the central directory is written by whoever produced the
    // archive, and it can lie.
    //
    // `decompressed_size`'s total is read from the in-memory central
    // directory; it does no I/O at all. This loop used to call `by_index`
    // for every entry, which **seeks to and reads the entry's local
    // header** — 3,000 extra `seek`+`read` pairs for a 3,000-entry archive,
    // measured at ~5.4 ms (much more on a cold cache). If any entry uses a
    // data descriptor, this returns `None`; in that case the elimination is
    // skipped and the job falls entirely to the budget below — safe,
    // because the actual limit is already there.
    if let Some(declared) = archive.decompressed_size()
        && declared > u128::from(max_bytes)
    {
        return Err(OpError::TooLarge {
            actual: u64::try_from(declared).unwrap_or(u64::MAX),
            limit: max_bytes,
        });
    }

    let total = archive.len() as u64;
    let mut guard = RollbackGuard::new(target_dir);
    let mut budget = max_bytes;

    for index in 0..archive.len() {
        sink.tick(index as u64 + 1, total)?;

        let mut entry = archive.by_index(index)?;
        let is_plain = entry.name().is_ok_and(|name| is_plain_relative(&name));
        let relative = entry.enclosed_name().filter(|_| is_plain).ok_or_else(|| {
            OpError::UnsafePath(String::from_utf8_lossy(entry.name_raw()).into_owned())
        })?;
        guard.claim(&relative)?;

        let output = target_dir.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&output).map_err(OpError::io(&output))?;
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(OpError::io(parent))?;
        }
        let mut target = fs::File::create(&output).map_err(OpError::io(&output))?;

        // The budget stops the read too, so a bomb is bounded on the CPU as
        // much as on disk: the `take` wrapper doesn't let extraction run
        // past the limit. The incomplete output is cleaned up by
        // `RollbackGuard`.
        let written = copy_chunked(
            &mut entry,
            &mut target,
            sink,
            (index as u64 + 1, total),
            budget,
            &output,
        )?;
        if written > budget {
            return Err(OpError::ExtractionExceededLimit { limit: max_bytes });
        }
        budget -= written;
    }

    guard.disarm();
    Ok(())
}
