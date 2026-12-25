//! End-to-end tests for `core::ops`.
//!
//! The counterpart of `tests/test_operations.py` on the Python side. Two
//! tests deliberately assert the opposite of what Python claims; noted at
//! the relevant spots.

// `allow-unwrap-in-tests` covers `#[test]` functions only; the helpers in this
// file are test code as well.
#![allow(clippy::unwrap_used)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use seven_days_to_backup::core::OpError;
use seven_days_to_backup::core::ops::{
    self, DEFAULT_COMPRESSION_LEVEL, NoopSink, PathKind, ProgressSink,
};

// ------------------------------------------------------------------ helpers

/// Builds a small directory tree in save format.
fn build_save(root: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let save_dir = root.join(name);
    for (relative, content) in files {
        let path = save_dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
    }
    save_dir
}

fn default_save(root: &Path, name: &str) -> PathBuf {
    build_save(
        root,
        name,
        &[
            ("Region/r.0.7rg", b"region-data"),
            ("player.ttp", b"player-data"),
        ],
    )
}

/// Reduces a tree to a (relative path -> content) map; for comparison.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut entries = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
        let entry = entry.unwrap();
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        entries.insert(relative, fs::read(entry.path()).unwrap());
    }
    entries
}

fn make_zip(path: &Path, names: &[&str]) -> PathBuf {
    let file = fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for name in names {
        writer.start_file(*name, options).unwrap();
        writer.write_all(b"data").unwrap();
    }
    writer.finish().unwrap();
    path.to_path_buf()
}

/// A sink that reports cancellation after `n` calls.
struct CancelAfter {
    calls: Cell<u64>,
    limit: u64,
}

impl CancelAfter {
    fn new(limit: u64) -> Self {
        Self {
            calls: Cell::new(0),
            limit,
        }
    }
}

impl ProgressSink for CancelAfter {
    fn tick(&self, _done: u64, _total: u64) -> Result<(), OpError> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() > self.limit {
            return Err(OpError::Cancelled);
        }
        Ok(())
    }
}

/// A sink that blows up with an error other than cancellation — Python's `explode()` helper.
struct Explode;

impl ProgressSink for Explode {
    fn tick(&self, _done: u64, _total: u64) -> Result<(), OpError> {
        Err(OpError::Io {
            path: PathBuf::from("/dev/full"),
            source: std::io::Error::other("disk full"),
        })
    }
}

/// Records every (done, total) pair it sees.
#[derive(Default)]
struct Recorder {
    seen: std::cell::RefCell<Vec<(u64, u64)>>,
}

impl ProgressSink for Recorder {
    fn tick(&self, done: u64, total: u64) -> Result<(), OpError> {
        self.seen.borrow_mut().push((done, total));
        Ok(())
    }
}

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// Sets the "uncompressed size" field in the central directory to `value`.
///
/// This field is written by whoever **produces** the archive; the reader has
/// no reason to trust it. That's exactly the point of the test: an archive
/// that declares a small size but expands to a large one must not be able to
/// bypass the limit.
fn forge_declared_size(path: &Path, value: u32) {
    let mut bytes = fs::read(path).unwrap();
    // Central directory entry signature (PK\x01\x02); since the local header
    // is PK\x03\x04, this search finds only the central directory.
    let start = bytes
        .windows(4)
        .position(|window| window == [0x50, 0x4b, 0x01, 0x02])
        .expect("there must be a central directory entry");
    // APPNOTE 4.3.12: byte 24 from the start of the entry, uncompressed size (u32, LE).
    bytes[start + 24..start + 28].copy_from_slice(&value.to_le_bytes());
    fs::write(path, bytes).unwrap();
}

// ------------------------------------------------------------- copy / backup

#[test]
fn copy_save_reproduces_the_tree() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let destination = dir.path().join("SaveA_backup");

    ops::copy_save(&source, &destination, &NoopSink).unwrap();
    assert_eq!(snapshot(&source), snapshot(&destination));
}

#[test]
fn copy_save_reports_progress_for_every_file() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let recorder = Recorder::default();

    ops::copy_save(&source, &dir.path().join("b"), &recorder).unwrap();
    assert_eq!(*recorder.seen.borrow(), vec![(1, 2), (2, 2)]);
}

#[test]
fn copy_save_preserves_empty_directories() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    fs::create_dir(source.join("EmptyDir")).unwrap();
    let destination = dir.path().join("copy");

    ops::copy_save(&source, &destination, &NoopSink).unwrap();
    assert!(destination.join("EmptyDir").is_dir());
}

#[test]
fn copy_save_carries_the_modification_time() {
    // `shutil.copy2` parity: `fs::copy` alone doesn't carry the mtime.
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let old = filetime::FileTime::from_unix_time(1_000_000_000, 0);
    filetime::set_file_mtime(source.join("player.ttp"), old).unwrap();

    let destination = dir.path().join("copy");
    ops::copy_save(&source, &destination, &NoopSink).unwrap();

    let copied = fs::metadata(destination.join("player.ttp")).unwrap();
    assert_eq!(
        filetime::FileTime::from_last_modification_time(&copied),
        old
    );
}

#[test]
fn cancelled_copy_leaves_no_partial_directory() {
    // A partial backup must not survive: it would get listed as a real save.
    let dir = temp();
    let files: Vec<(String, Vec<u8>)> = (0..10)
        .map(|index| (format!("f{index}.bin"), vec![b'x'; 100]))
        .collect();
    let borrowed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let source = build_save(dir.path(), "SaveA", &borrowed);
    let destination = dir.path().join("partial");

    let error = ops::copy_save(&source, &destination, &CancelAfter::new(3)).unwrap_err();
    assert!(matches!(error, OpError::Cancelled));
    assert!(!destination.exists());
}

#[test]
fn failed_copy_leaves_no_partial_directory() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let destination = dir.path().join("partial");

    let error = ops::copy_save(&source, &destination, &Explode).unwrap_err();
    assert!(matches!(error, OpError::Io { .. }));
    assert!(!destination.exists());
}

// ------------------------------------------------------------------ naming

#[test]
fn unique_path_disambiguates_directories() {
    let dir = temp();
    let taken = dir.path().join("SaveA_backup");
    fs::create_dir(&taken).unwrap();

    assert_eq!(
        ops::unique_path(&taken, PathKind::Dir).unwrap(),
        dir.path().join("SaveA_backup_2")
    );
}

#[test]
fn unique_path_keeps_the_extension_for_files() {
    let dir = temp();
    let taken = dir.path().join("SaveA.zip");
    fs::write(&taken, b"").unwrap();

    assert_eq!(
        ops::unique_path(&taken, PathKind::File).unwrap(),
        dir.path().join("SaveA_2.zip")
    );
}

#[test]
fn unique_path_passes_through_when_free() {
    let dir = temp();
    let free = dir.path().join("nothing-here");
    assert_eq!(ops::unique_path(&free, PathKind::Dir).unwrap(), free);
}

#[test]
fn unique_path_does_not_split_a_dotted_directory_name() {
    // A deliberate deviation from Python. Since `os.path.splitext` splits at
    // the last dot, this name would become `SaveA_backup_2026.08.16-14.30_2.00` there.
    let dir = temp();
    let taken = dir.path().join("SaveA_backup_2026.08.16-14.30.00");
    fs::create_dir(&taken).unwrap();

    assert_eq!(
        ops::unique_path(&taken, PathKind::Dir).unwrap(),
        dir.path().join("SaveA_backup_2026.08.16-14.30.00_2")
    );
}

#[test]
fn unique_path_treats_a_leading_dot_as_part_of_the_name() {
    let dir = temp();
    let taken = dir.path().join(".bashrc");
    fs::write(&taken, b"").unwrap();

    assert_eq!(
        ops::unique_path(&taken, PathKind::File).unwrap(),
        dir.path().join(".bashrc_2")
    );
}

#[test]
fn unique_path_keeps_counting_past_the_second_collision() {
    let dir = temp();
    let taken = dir.path().join("SaveA");
    fs::create_dir(&taken).unwrap();
    fs::create_dir(dir.path().join("SaveA_2")).unwrap();
    fs::create_dir(dir.path().join("SaveA_3")).unwrap();

    assert_eq!(
        ops::unique_path(&taken, PathKind::Dir).unwrap(),
        dir.path().join("SaveA_4")
    );
}

#[test]
fn two_backups_in_the_same_second_do_not_collide() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");

    let first = ops::unique_path(
        format!(
            "{}_backup_{}",
            source.to_string_lossy(),
            ops::timestamp_suffix()
        ),
        PathKind::Dir,
    )
    .unwrap();
    ops::copy_save(&source, &first, &NoopSink).unwrap();

    let second = ops::unique_path(
        format!(
            "{}_backup_{}",
            source.to_string_lossy(),
            ops::timestamp_suffix()
        ),
        PathKind::Dir,
    )
    .unwrap();
    ops::copy_save(&source, &second, &NoopSink).unwrap();

    assert_ne!(first, second);
    assert!(first.is_dir() && second.is_dir());
}

#[test]
fn timestamp_suffix_has_the_documented_shape() {
    let stamp = ops::timestamp_suffix();
    // "2026.08.16-14.30.00"
    assert_eq!(stamp.len(), 19, "{stamp}");
    assert_eq!(stamp.matches('.').count(), 4, "{stamp}");
    assert_eq!(stamp.matches('-').count(), 1, "{stamp}");
}

// ------------------------------------------------------------ export / import

#[test]
fn export_import_round_trip() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let zip_path = dir.path().join("out.zip");
    ops::export_save(&source, &zip_path, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();

    assert_eq!(snapshot(&source), snapshot(&target.join("SaveA")));
}

#[test]
fn every_operation_survives_a_path_longer_than_windows_max_path() {
    // The Python repo's `memory-bank/progress.md` carries a known issue that
    // "very long path names can cause trouble on Windows." Rust's `std` may
    // behave differently from Python's `os` module here; rather than assert
    // it, we measure it. CI already runs on Windows, so the result is proof.
    //
    // It's unlikely for a save to actually nest this deep, but long map and
    // save names plus deep region folders can add up past 260.
    let dir = temp();

    // 60 characters each; four of them make 240, and on top of the temp
    // directory prefix, Windows' MAX_PATH limit (260) is comfortably exceeded.
    let deep = vec!["d".repeat(60); 4].join("/");
    let deep_file = format!("{deep}/r.0.7rg");
    let source = build_save(
        dir.path(),
        "SaveA",
        &[("player.ttp", b"player-data"), (&deep_file, b"deep")],
    );
    let full = source.join(&deep).join("r.0.7rg");
    assert!(
        full.to_string_lossy().len() > 260,
        "the test path is not long enough: {}",
        full.to_string_lossy().len()
    );

    // 1) Kopyalama
    let backup = dir.path().join("SaveA_copy");
    ops::copy_save(&source, &backup, &NoopSink).unwrap();
    assert_eq!(snapshot(&source), snapshot(&backup));

    // 2) Export
    let zip_path = dir.path().join("deep.zip");
    ops::export_save(&source, &zip_path, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    // 3) Import
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();
    assert_eq!(snapshot(&source), snapshot(&target.join("SaveA")));
}

#[test]
fn round_trip_is_identical_at_every_compression_level() {
    for level in [1, 6, 9] {
        let dir = temp();
        let source = default_save(dir.path(), "SaveA");
        let zip_path = dir.path().join(format!("out{level}.zip"));
        ops::export_save(&source, &zip_path, level, &NoopSink).unwrap();

        let target = dir.path().join(format!("t{level}"));
        fs::create_dir(&target).unwrap();
        ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();

        assert_eq!(
            snapshot(&source),
            snapshot(&target.join("SaveA")),
            "level {level}"
        );
    }
}

#[test]
fn exported_entries_use_forward_slashes() {
    // An archive written with backslashes on Windows unpacks as a single long
    // file name on Linux/macOS.
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    let zip_path = dir.path().join("out.zip");
    ops::export_save(&source, &zip_path, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    let file = fs::File::open(&zip_path).unwrap();
    let archive = zip::ZipArchive::new(file).unwrap();
    let names: Vec<_> = archive.file_names().collect::<Result<_, _>>().unwrap();

    assert!(names.iter().all(|name| !name.contains('\\')), "{names:?}");
    assert!(
        names.iter().any(|name| name == "SaveA/Region/r.0.7rg"),
        "the save name is missing at the archive root: {names:?}"
    );
}

#[test]
fn export_does_not_clobber_a_previous_archive() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");

    let first = ops::unique_path(dir.path().join("SaveA.zip"), PathKind::File).unwrap();
    ops::export_save(&source, &first, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();
    let second = ops::unique_path(dir.path().join("SaveA.zip"), PathKind::File).unwrap();
    ops::export_save(&source, &second, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    assert_ne!(first, second);
    assert!(first.exists() && second.exists());
}

#[test]
fn cancelled_export_removes_the_partial_archive() {
    let dir = temp();
    let files: Vec<(String, Vec<u8>)> = (0..10)
        .map(|index| (format!("f{index}.bin"), vec![b'x'; 50]))
        .collect();
    let borrowed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let source = build_save(dir.path(), "SaveA", &borrowed);
    let zip_path = dir.path().join("partial.zip");

    let error = ops::export_save(
        &source,
        &zip_path,
        DEFAULT_COMPRESSION_LEVEL,
        &CancelAfter::new(2),
    )
    .unwrap_err();

    assert!(matches!(error, OpError::Cancelled));
    assert!(
        !zip_path.exists(),
        "a partial archive is not a usable backup"
    );
}

#[test]
fn a_declared_size_within_the_limit_is_accepted() {
    // The size pre-check now reads from the central directory
    // (`decompressed_size`), not by reading the local header entry by entry.
    // It must also pass when the limit exactly equals the total: there used
    // to be an `archive_uncompressed_size` that verified this.
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("a.zip"), &["SaveA/a.txt", "SaveA/b.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    // Each entry writes "data": 2 x 4 bytes.
    ops::import_save(&zip_path, &target, 8, &NoopSink).unwrap();
    assert!(target.join("SaveA").join("a.txt").is_file());

    let tight = dir.path().join("tight");
    fs::create_dir_all(&tight).unwrap();
    let error = ops::import_save(&zip_path, &tight, 7, &NoopSink).unwrap_err();
    assert!(matches!(error, OpError::TooLarge { .. }), "{error}");
}

// ------------------------------------------------------------------ multiple saves

#[test]
fn copying_several_saves_makes_one_backup_each() {
    let dir = temp();
    let pairs: Vec<(PathBuf, PathBuf)> = ["SaveA", "SaveB", "SaveC"]
        .iter()
        .map(|name| {
            let source = default_save(dir.path(), name);
            let destination = dir
                .path()
                .join(format!("{name}_backup_2026.08.16-14.30.00"));
            (source, destination)
        })
        .collect();

    ops::copy_saves(&pairs, &NoopSink).unwrap();

    for (source, destination) in &pairs {
        assert_eq!(snapshot(source), snapshot(destination));
    }
}

#[test]
fn multi_save_progress_counts_saves_not_files() {
    // Reporting by file count would require walking all the saves up front;
    // save granularity is both understandable and free.
    let dir = temp();
    let pairs: Vec<(PathBuf, PathBuf)> = ["SaveA", "SaveB"]
        .iter()
        .map(|name| {
            (
                default_save(dir.path(), name),
                dir.path().join(format!("{name}_copy")),
            )
        })
        .collect();

    let sink = Recorder::default();
    ops::copy_saves(&pairs, &sink).unwrap();

    let seen = sink.seen.borrow();
    assert!(!seen.is_empty());
    for (done, total) in seen.iter() {
        assert_eq!(*total, 2, "must be the total number of saves");
        assert!(*done <= 2, "progress exceeds the total: {done}");
    }
}

#[test]
fn deleting_several_saves_removes_all_of_them() {
    let dir = temp();
    let sources: Vec<PathBuf> = ["SaveA", "SaveB"]
        .iter()
        .map(|name| default_save(dir.path(), name))
        .collect();

    ops::delete_saves(&sources, &NoopSink).unwrap();

    for source in &sources {
        assert!(!source.exists());
    }
}

#[test]
fn several_saves_export_into_one_multi_root_archive() {
    // A multi-root archive requires no extra work on the import side:
    // `archive_conflicts` already checks every top-level entry.
    let dir = temp();
    let sources: Vec<PathBuf> = ["SaveA", "SaveB"]
        .iter()
        .map(|name| default_save(dir.path(), name))
        .collect();
    let zip_path = dir.path().join("both.zip");

    ops::export_saves(&sources, &zip_path, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();

    for (index, name) in ["SaveA", "SaveB"].iter().enumerate() {
        assert_eq!(
            snapshot(&sources[index]),
            snapshot(&target.join(name)),
            "{name} did not come out of the archive unchanged"
        );
    }
}

#[test]
fn a_multi_root_archive_reports_every_conflicting_name() {
    let dir = temp();
    let sources: Vec<PathBuf> = ["SaveA", "SaveB"]
        .iter()
        .map(|name| default_save(dir.path(), name))
        .collect();
    let zip_path = dir.path().join("both.zip");
    ops::export_saves(&sources, &zip_path, DEFAULT_COMPRESSION_LEVEL, &NoopSink).unwrap();

    // Both exist in the target.
    let target = dir.path().join("target");
    default_save(&target, "SaveA");
    default_save(&target, "SaveB");

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        vec!["SaveA".to_string(), "SaveB".to_string()]
    );
}

// ------------------------------------------------------------------ pruning

/// Sets up backups for `save` with the given name endings.
fn seed_backups(map_dir: &Path, save: &str, endings: &[&str]) {
    for ending in endings {
        build_save(
            map_dir,
            &format!("{save}_backup_{ending}"),
            &[("f.txt", b"x")],
        );
    }
}

/// The folder names in `map_dir`, sorted.
fn folder_names(map_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(map_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn pruning_keeps_the_newest_automatic_backups() {
    let dir = temp();
    seed_backups(
        dir.path(),
        "SaveA",
        &[
            "2026.08.14-10.00.00_auto",
            "2026.08.16-10.00.00_auto",
            "2026.08.16-10.00.00_auto_2",
            "2026.08.13-10.00.00_auto",
        ],
    );

    assert_eq!(
        ops::prune_automatic_backups(dir.path(), "SaveA", 2).unwrap(),
        2
    );

    assert_eq!(
        folder_names(dir.path()),
        [
            "SaveA_backup_2026.08.16-10.00.00_auto",
            "SaveA_backup_2026.08.16-10.00.00_auto_2",
        ]
    );
}

#[test]
fn pruning_never_deletes_a_backup_that_is_not_marked_automatic() {
    // Manual backups, the copy a restore sets aside, and everything taken
    // before automatic backups were marked share the unmarked name. Nothing
    // tells them apart, so all of them stay, however old they are. They do not
    // use up the number of automatic backups to keep either.
    let dir = temp();
    seed_backups(
        dir.path(),
        "SaveA",
        &[
            "2026.08.01-10.00.00",
            "2026.08.01-10.00.00_2",
            "2026.08.20-10.00.00",
            "2026.08.14-10.00.00_auto",
            "2026.08.15-10.00.00_auto",
        ],
    );

    assert_eq!(
        ops::prune_automatic_backups(dir.path(), "SaveA", 1).unwrap(),
        1
    );

    assert_eq!(
        folder_names(dir.path()),
        [
            "SaveA_backup_2026.08.01-10.00.00",
            "SaveA_backup_2026.08.01-10.00.00_2",
            "SaveA_backup_2026.08.15-10.00.00_auto",
            "SaveA_backup_2026.08.20-10.00.00",
        ]
    );
}

#[test]
fn pruning_leaves_other_saves_and_real_saves_alone() {
    let dir = temp();
    seed_backups(
        dir.path(),
        "SaveA",
        &["2026.08.14-10.00.00_auto", "2026.08.16-10.00.00_auto"],
    );
    seed_backups(dir.path(), "SaveB", &["2026.08.10-10.00.00_auto"]);
    default_save(dir.path(), "SaveA");

    ops::prune_automatic_backups(dir.path(), "SaveA", 1).unwrap();

    assert_eq!(
        folder_names(dir.path()),
        [
            "SaveA",
            "SaveA_backup_2026.08.16-10.00.00_auto",
            "SaveB_backup_2026.08.10-10.00.00_auto",
        ]
    );
}

#[test]
fn pruning_does_nothing_when_there_is_room() {
    let dir = temp();
    seed_backups(dir.path(), "SaveA", &["2026.08.16-10.00.00_auto"]);
    assert_eq!(
        ops::prune_automatic_backups(dir.path(), "SaveA", 5).unwrap(),
        0
    );
    assert_eq!(folder_names(dir.path()).len(), 1);
}

// ------------------------------------------------------------------ backup names

#[test]
fn a_backup_name_round_trips_through_the_parser() {
    let name = format!("SaveA{}{}", ops::BACKUP_MARKER, ops::timestamp_suffix());
    let parsed = ops::parse_backup_name(&name).expect("a name we generate must parse");
    assert_eq!(parsed.save, "SaveA");
    assert_eq!(parsed.counter, None);
}

#[test]
fn a_backup_name_carries_its_collision_counter() {
    let parsed = ops::parse_backup_name("SaveA_backup_2026.08.16-14.30.00_2").unwrap();
    assert_eq!(parsed.save, "SaveA");
    assert_eq!(parsed.counter, Some(2));
    assert_eq!(parsed.taken_at.to_string(), "2026-08-16 14:30:00");
}

#[test]
fn an_automatic_backup_name_is_told_apart_from_a_manual_one() {
    for (name, automatic, counter) in [
        ("SaveA_backup_2026.08.16-14.30.00", false, None),
        ("SaveA_backup_2026.08.16-14.30.00_2", false, Some(2)),
        ("SaveA_backup_2026.08.16-14.30.00_auto", true, None),
        ("SaveA_backup_2026.08.16-14.30.00_auto_2", true, Some(2)),
        // A save whose own name ends in `_auto`, backed up by hand.
        ("SaveA_auto_backup_2026.08.16-14.30.00", false, None),
    ] {
        let parsed = ops::parse_backup_name(name).expect(name);
        assert_eq!(parsed.automatic, automatic, "{name}");
        assert_eq!(parsed.counter, counter, "{name}");
    }
}

#[test]
fn a_save_that_merely_contains_the_marker_is_not_a_backup() {
    // Searching for just `_backup_` would count a save actually named that
    // way as a backup, and the user's save would disappear from the list.
    for name in [
        "Kasim_backup_denemesi",
        "SaveA_backup_",
        "SaveA_backup_2026.13.45-99.99.99",
        "_backup_2026.08.16-14.30.00",
        "SaveA_backup_auto",
        "SaveA_backup_2026.08.16-14.30.00_automatic",
        "SaveA_backup_2026.08.16-14.30.00_2_auto",
        "SaveA",
    ] {
        assert!(
            ops::parse_backup_name(name).is_none(),
            "{name:?} must not count as a backup"
        );
    }
}

#[test]
fn the_marker_is_matched_from_the_end() {
    // If the marker also appears in the save's own name, the last match is the separator.
    let parsed = ops::parse_backup_name("A_backup_B_backup_2026.08.16-14.30.00").unwrap();
    assert_eq!(parsed.save, "A_backup_B");
}

// -------------------------------------------------------------------- restore

#[test]
fn restore_replaces_the_save_and_keeps_the_old_one_as_a_backup() {
    let dir = temp();
    let save = build_save(dir.path(), "SaveA", &[("player.ttp", b"new")]);
    let backup = build_save(dir.path(), "SaveA_backup_old", &[("player.ttp", b"old")]);
    let safety = dir.path().join("SaveA_backup_2026.08.16-14.30.00");

    ops::restore_save(&backup, &save, &safety, &NoopSink).unwrap();

    // The save now carries the backup's content.
    assert_eq!(fs::read(save.join("player.ttp")).unwrap(), b"old");
    // The state from before the operation isn't lost, it stands as a backup.
    assert_eq!(fs::read(safety.join("player.ttp")).unwrap(), b"new");
    // The source backup was left as it was.
    assert_eq!(fs::read(backup.join("player.ttp")).unwrap(), b"old");
}

#[test]
fn a_failed_restore_puts_the_original_save_back() {
    // If the copy is interrupted midway, the user must not end up without a save.
    let dir = temp();
    let save = build_save(dir.path(), "SaveA", &[("player.ttp", b"new")]);
    let backup = build_save(
        dir.path(),
        "SaveA_backup_old",
        &[("a.txt", b"1"), ("b.txt", b"2"), ("c.txt", b"3")],
    );
    let safety = dir.path().join("SaveA_backup_2026.08.16-14.30.00");

    let error = ops::restore_save(&backup, &save, &safety, &CancelAfter::new(1)).unwrap_err();
    assert!(matches!(error, OpError::Cancelled), "{error}");

    assert_eq!(
        fs::read(save.join("player.ttp")).unwrap(),
        b"new",
        "the old save was not put back"
    );
    assert!(!safety.exists(), "the safety name was left behind");
}

// ------------------------------------------------------------- import guards

#[test]
fn conflicts_detects_a_second_root() {
    // Python's original version only looked at members[0], so SaveB slipped through.
    let dir = temp();
    let zip_path = make_zip(
        &dir.path().join("multi.zip"),
        &["SaveA/file.txt", "SaveB/file.txt"],
    );
    let target = dir.path().join("maps");
    fs::create_dir_all(target.join("SaveB")).unwrap();

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        vec!["SaveB".to_string()]
    );
}

#[test]
fn conflicts_detects_a_folder_when_the_first_entry_is_a_loose_file() {
    let dir = temp();
    let zip_path = make_zip(
        &dir.path().join("filefirst.zip"),
        &["readme.txt", "SaveA/file.txt"],
    );
    let target = dir.path().join("maps");
    fs::create_dir_all(target.join("SaveA")).unwrap();

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        vec!["SaveA".to_string()]
    );
}

#[test]
fn conflicts_ignores_an_entry_that_escapes_the_target() {
    // `target_dir.join("..")` always exists. If not filtered out, every
    // archive that tries to escape the target looks like a "conflict" and
    // the real error (UnsafePath) gets masked.
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("evil.zip"), &["../escaped.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn no_conflicts_when_the_target_is_clean() {
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("clean.zip"), &["SaveA/file.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn import_refuses_an_oversized_archive() {
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("big.zip"), &["SaveA/file.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    let error = ops::import_save(&zip_path, &target, 1, &NoopSink).unwrap_err();
    assert!(matches!(error, OpError::TooLarge { .. }), "{error}");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn import_stops_an_archive_that_writes_more_than_it_declared() {
    // The pre-check that looks at the declared size filters out only honest
    // zip bombs. The real limit must be enforced on bytes actually written.
    let dir = temp();
    let zip_path = dir.path().join("liar.zip");
    {
        let file = fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("SaveA/big.bin", zip::write::SimpleFileOptions::default())
            .unwrap();
        // 64 KB of zeros; deflate shrinks it to a few hundred bytes.
        writer.write_all(&vec![0u8; 64 * 1024]).unwrap();
        writer.finish().unwrap();
    }
    forge_declared_size(&zip_path, 4);

    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    // The declared 4 bytes are under the 1 KB limit: the pre-check lets the archive through.
    let error = ops::import_save(&zip_path, &target, 1024, &NoopSink).unwrap_err();

    // Since zip 9 the reader enforces the declared size itself and fails with
    // `InvalidData` before our byte budget is reached. Either guard stopping
    // the archive is a pass; what matters is that it is refused and rolled back.
    let stopped = match &error {
        OpError::ExtractionExceededLimit { .. } => true,
        OpError::Io { source, .. } => source.kind() == std::io::ErrorKind::InvalidData,
        _ => false,
    };
    assert!(stopped, "{error}");
    assert_eq!(
        fs::read_dir(&target).unwrap().count(),
        0,
        "what was written must be rolled back once the limit is exceeded"
    );
}

#[test]
fn import_refuses_to_overwrite_an_existing_entry_on_its_own() {
    // `RollbackGuard`'s safety can't rely on the caller having already called
    // `archive_conflicts`: a caller that skips the check would, on error, end
    // up deleting the user's existing saves.
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("clash.zip"), &["SaveA/file.txt"]);
    let target = dir.path().join("maps");
    let existing = target.join("SaveA").join("onceki.txt");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(&existing, b"keep").unwrap();

    let error =
        ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap_err();

    match error {
        OpError::Conflicts(names) => assert_eq!(names, vec!["SaveA".to_string()]),
        other => panic!("expected Conflicts, got: {other:?}"),
    }
    assert_eq!(fs::read(&existing).unwrap(), b"keep");
}

#[test]
fn import_refuses_an_empty_archive() {
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("empty.zip"), &[]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    let error =
        ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap_err();
    assert!(matches!(error, OpError::EmptyArchive), "{error}");
}

#[test]
fn import_rejects_an_archive_that_escapes_the_target() {
    // **Deliberately asserts the opposite of Python.** CPython's zipfile
    // silently strips '..' components and drops the file inside the target;
    // the Python test confirms exactly that. Here, the archive is rejected instead.
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("evil.zip"), &["../../escaped.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    let error =
        ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap_err();
    assert!(matches!(error, OpError::UnsafePath(_)), "{error}");
    assert!(!dir.path().join("escaped.txt").exists());
    assert!(!target.join("escaped.txt").exists());
}

#[test]
fn import_never_touches_an_existing_save_behind_a_disguised_name() {
    // The conflict check used to compare the raw first component, while the
    // extraction used the normalized path. `./SaveA/...` (what bsdtar writes),
    // `/SaveA/...` and `x/../SaveA/...` therefore passed the check, overwrote
    // the existing save, and a cancelled import then deleted it as a whole.
    for entry in [
        "./SaveA/player.ttp",
        ".\\SaveA\\player.ttp",
        "/SaveA/player.ttp",
        "x/../SaveA/player.ttp",
        "C:/SaveA/player.ttp",
    ] {
        let dir = temp();
        let zip_path = make_zip(&dir.path().join("in.zip"), &[entry, "SaveNew/a.txt"]);
        let target = dir.path().join("maps");
        let save = default_save(&target, "SaveA");
        let before = snapshot(&save);

        // Cancelled after the first entry: the rollback runs too.
        for limit in [1, u64::MAX] {
            let outcome = ops::import_save(
                &zip_path,
                &target,
                ops::MAX_EXTRACT_BYTES,
                &CancelAfter::new(limit),
            );
            assert!(outcome.is_err(), "{entry:?} was accepted");
            assert!(save.is_dir(), "{entry:?} deleted the existing save");
            assert_eq!(snapshot(&save), before, "{entry:?} changed the save");
        }
    }
}

#[test]
fn conflicts_detects_a_save_behind_a_leading_dot_component() {
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("dot.zip"), &["./SaveA/player.ttp"]);
    let target = dir.path().join("maps");
    default_save(&target, "SaveA");

    assert_eq!(
        ops::archive_conflicts(&zip_path, &target).unwrap(),
        vec!["SaveA".to_string()]
    );
}

#[test]
fn import_accepts_a_leading_dot_component_when_nothing_clashes() {
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("dot.zip"), &["./SaveA/file.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();
    assert!(target.join("SaveA").join("file.txt").is_file());
}

#[test]
fn import_rejects_every_entry_that_is_not_a_plain_relative_path() {
    for entry in ["/SaveA/f.txt", "x/../SaveA/f.txt", "C:/SaveA/f.txt"] {
        let dir = temp();
        let zip_path = make_zip(&dir.path().join("in.zip"), &[entry]);
        let target = dir.path().join("maps");
        fs::create_dir_all(&target).unwrap();

        let error =
            ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap_err();
        assert!(
            matches!(error, OpError::UnsafePath(_)),
            "{entry:?}: {error}"
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0, "{entry:?}");
    }
}

#[test]
fn cancelled_import_rolls_back_what_it_created() {
    // Python used to leave half-extracted files behind. The rollback is
    // safe because import only starts after archive_conflicts returns clean.
    let dir = temp();
    let names: Vec<String> = (0..10).map(|index| format!("SaveA/f{index}.txt")).collect();
    let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
    let zip_path = make_zip(&dir.path().join("many.zip"), &borrowed);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    let error = ops::import_save(
        &zip_path,
        &target,
        ops::MAX_EXTRACT_BYTES,
        &CancelAfter::new(3),
    )
    .unwrap_err();

    assert!(matches!(error, OpError::Cancelled));
    assert!(!target.join("SaveA").exists(), "the rollback did not run");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn successful_import_keeps_its_output() {
    // Confirms the rollback guard isn't triggered on the success path.
    let dir = temp();
    let zip_path = make_zip(&dir.path().join("ok.zip"), &["SaveA/file.txt"]);
    let target = dir.path().join("maps");
    fs::create_dir_all(&target).unwrap();

    ops::import_save(&zip_path, &target, ops::MAX_EXTRACT_BYTES, &NoopSink).unwrap();
    assert!(target.join("SaveA").join("file.txt").is_file());
}

// ------------------------------------------------------------------------ sil

#[test]
fn delete_save_removes_the_tree() {
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    ops::delete_save(&source, &NoopSink).unwrap();
    assert!(!source.exists());
}

#[test]
fn delete_save_ignores_cancellation() {
    // Not cancellable: a delete interrupted midway is worse than an
    // incomplete delete.
    let dir = temp();
    let source = default_save(dir.path(), "SaveA");
    ops::delete_save(&source, &CancelAfter::new(0)).unwrap();
    assert!(!source.exists());
}

#[test]
fn delete_save_reports_a_missing_directory() {
    let dir = temp();
    let error = ops::delete_save(&dir.path().join("not-here"), &NoopSink).unwrap_err();
    assert!(matches!(error, OpError::Io { .. }), "{error}");
}
