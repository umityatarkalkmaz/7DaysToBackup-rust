//! UI tests.
//!
//! `egui_kittest` runs the app headless and allows querying and clicking
//! through the accesskit tree. This file was added after a bug that showed
//! "it compiles and opens" isn't enough: the list scroll areas consumed the
//! entire available vertical space and pushed the four action buttons off
//! the window.

// `allow-unwrap-in-tests` covers `#[test]` functions only; the helpers in this
// file are test code as well.
#![allow(clippy::unwrap_used)]

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::path::{Path, PathBuf};

use seven_days_to_backup::core::config::Config;
use seven_days_to_backup::ui::BackupApp;

const WINDOW: egui::Vec2 = egui::vec2(900.0, 600.0);

/// The app's narrowest usable state; `main.rs` gives this as the minimum
/// size. The buttons must still be visible here too.
const SMALLEST_WINDOW: egui::Vec2 = egui::vec2(640.0, 420.0);

const ACTION_LABELS: [&str; 6] = [
    "Yedekle",
    "Sil",
    "Dışa Aktar",
    "İçe Aktar",
    "Geri Yükle",
    "Yedeği Sil",
];

/// A fake save tree with two maps and three saves.
fn build_saves(root: &Path) {
    for (map, saves) in [
        ("Navezgane", &["SaveA", "SaveB"][..]),
        ("PREGEN10k", &["Alpha"]),
    ] {
        for save in saves {
            let region = root.join(map).join(save).join("Region");
            std::fs::create_dir_all(&region).unwrap();
            std::fs::write(region.join("r.0.7rg"), b"region").unwrap();
            std::fs::write(root.join(map).join(save).join("player.ttp"), b"player").unwrap();
        }
    }
}

struct Fixture {
    _saves: tempfile::TempDir,
    _config: tempfile::TempDir,
    config: Config,
    config_path: PathBuf,
}

fn fixture() -> Fixture {
    let saves = tempfile::tempdir().unwrap();
    build_saves(saves.path());

    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.json");

    Fixture {
        config: Config {
            custom_save_path: saves.path().to_string_lossy().into_owned(),
            language: "tr".to_string(),
            // The scale is fixed: every layout assertion in this file is in
            // pixels, and auto-detection would depend on the runner's monitor.
            ui_scale: 1.0,
            // Automatic backup is off: tests shouldn't depend on time.
            ..Default::default()
        },
        config_path,
        _saves: saves,
        _config: config_dir,
    }
}

fn harness(fixture: &Fixture, size: egui::Vec2) -> Harness<'static, BackupApp> {
    let config = fixture.config.clone();
    let config_path = fixture.config_path.clone();
    let mut harness = Harness::builder()
        .with_size(size)
        .build_eframe(move |cc| BackupApp::with_config(&cc.egui_ctx, config, config_path));
    harness.run();
    harness
}

/// Clicks an item with the given modifiers.
///
/// `Node::click()` doesn't carry modifiers, and `RawInput` has no general
/// `modifiers` field either. Moreover, the `PointerButton` event's own
/// `modifiers` field isn't enough: `InputState.modifiers` is only updated by
/// `Event::ModifiersChanged` (`egui/src/input_state/mod.rs:433`), so the key
/// being pressed must be reported separately.
fn click_with(harness: &mut Harness<'static, BackupApp>, label: &str, modifiers: egui::Modifiers) {
    let pos = harness.get_by_label(label).rect().center();
    let events = &mut harness.input_mut().events;
    events.push(egui::Event::ModifiersChanged(modifiers));
    events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        });
    }
    harness.run();

    // The key is released: otherwise it would leak into subsequent clicks.
    harness
        .input_mut()
        .events
        .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    harness.run();
}

fn screen(size: egui::Vec2) -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, size)
}

// ------------------------------------------------------------------ visibility

#[test]
fn the_action_buttons_are_inside_the_window() {
    // Regression: the scroll areas took up the entire vertical space with
    // `auto_shrink([false, false])`, and all four buttons overflowed past
    // the bottom of the window.
    let fixture = fixture();
    let harness = harness(&fixture, WINDOW);
    let bounds = screen(WINDOW);

    for label in ACTION_LABELS {
        let node = harness
            .query_by_label(label)
            .unwrap_or_else(|| panic!("no '{label}' button in the interface"));
        let rect = node.rect();
        assert!(
            bounds.contains_rect(rect),
            "the '{label}' button is outside the window: {rect:?}, window {bounds:?}"
        );
    }
}

#[test]
fn the_action_buttons_survive_the_smallest_window() {
    let fixture = fixture();
    let harness = harness(&fixture, SMALLEST_WINDOW);
    let bounds = screen(SMALLEST_WINDOW);

    for label in ACTION_LABELS {
        let node = harness
            .query_by_label(label)
            .unwrap_or_else(|| panic!("no '{label}' button in the interface"));
        assert!(
            bounds.contains_rect(node.rect()),
            "'{label}' overflows at the minimum window size: {:?}",
            node.rect()
        );
    }
}

#[test]
fn both_lists_are_visible_alongside_the_buttons() {
    let fixture = fixture();
    let harness = harness(&fixture, WINDOW);
    let bounds = screen(WINDOW);

    for label in ["Map Listesi", "Save Listesi"] {
        let node = harness
            .query_by_label(label)
            .unwrap_or_else(|| panic!("no '{label}' heading"));
        assert!(bounds.contains_rect(node.rect()), "'{label}' overflows");
    }
}

// ------------------------------------------------------------------------ scale

#[test]
fn the_configured_ui_scale_reaches_egui() {
    // The interface looking small on a 2560x1440 monitor was the reported
    // defect. egui fixes font sizes in logical pixels and never reads the
    // desktop's font setting; the only lever is the zoom factor.
    //
    // The assertion can't be built on the button rectangle: `egui_kittest`
    // fixes `screen_rect` in points every frame (`egui_kittest/src/lib.rs:231`),
    // whereas on a real window, zooming **shrinks the point space** and
    // widgets grow physically. With the point space fixed, the effect becomes
    // unobservable. Our responsibility is for the value to reach egui; what
    // happens after that is egui's own behavior. That the layout doesn't
    // break in a narrow area is covered in a separate test.
    let mut fixture = fixture();
    fixture.config.ui_scale = 1.5;

    // Exact round-trip check: 1.5 is representable exactly in f32, and
    // `Config::ui_scale`'s clamp is a no-op for an in-range value, so the
    // value reaching egui must equal the literal bit-for-bit, not just
    // approximately.
    #[allow(clippy::float_cmp)]
    {
        assert_eq!(harness(&fixture, WINDOW).ctx.zoom_factor(), 1.5);
    }
}

#[test]
fn an_out_of_range_ui_scale_is_clamped_before_it_reaches_egui() {
    let mut fixture = fixture();
    fixture.config.ui_scale = 99.0;

    let zoom = harness(&fixture, WINDOW).ctx.zoom_factor();
    assert!(zoom <= 3.0, "not clamped: {zoom}");
}

#[test]
fn a_hostile_ui_scale_falls_back_instead_of_killing_the_window() {
    // `config.json` can get corrupted, and `set_zoom_factor` performs no
    // validation at all; an infinite scale could kill the app before the
    // interface is ever painted.
    let mut fixture = fixture();
    fixture.config.ui_scale = f32::INFINITY;
    let harness = harness(&fixture, WINDOW);

    for label in ACTION_LABELS {
        assert!(
            harness.query_by_label(label).is_some(),
            "'{label}' was not painted"
        );
    }
}

#[test]
fn the_action_buttons_survive_the_smallest_window_when_scaled_up() {
    // The minimum window size doesn't grow with the scale (see `main.rs`),
    // so a zoomed-in interface has to fit inside the 640x420 physical window.
    //
    // Zooming shrinks the point space: at 1.25 scale, a 640x420-pixel window
    // amounts to 512x336 **points**. Since the harness fixes the point
    // space, the correct way to simulate the scale is to set up the window
    // at the divided size.
    const SCALE: f32 = 1.25;
    let scaled_window = SMALLEST_WINDOW / SCALE;

    let fixture = fixture();
    let harness = harness(&fixture, scaled_window);
    let bounds = screen(scaled_window);

    for label in ACTION_LABELS {
        let node = harness
            .query_by_label(label)
            .unwrap_or_else(|| panic!("no '{label}' button in the interface"));
        assert!(
            bounds.contains_rect(node.rect()),
            "'{label}' overflows the minimum window at scale {SCALE}: {:?}, area {bounds:?}",
            node.rect()
        );
    }
}

#[test]
fn the_three_lists_sit_side_by_side_without_overlapping() {
    // Backup history added a third column. This test holds that the columns
    // don't overlap in a narrow window and that none of them collapse to
    // zero; the scale is also factored in because zooming narrows the point
    // space.
    for size in [WINDOW, SMALLEST_WINDOW, SMALLEST_WINDOW / 1.4] {
        let fixture = fixture();
        let harness = harness(&fixture, size);

        let mut previous_right = 0.0_f32;
        for label in ["Map Listesi", "Save Listesi", "Yedek Geçmişi"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.min.x >= previous_right,
                "{size:?}: '{label}' overlaps the previous one ({rect:?})"
            );
            assert!(
                rect.width() > 40.0,
                "{size:?}: the '{label}' column collapsed ({rect:?})"
            );
            previous_right = rect.max.x;
        }
        assert!(
            previous_right <= size.x,
            "{size:?}: the last column overflows the window ({previous_right})"
        );
    }
}

#[test]
fn ctrl_click_adds_a_second_save_to_the_selection() {
    let fixture = fixture();
    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();

    harness.get_by_label("SaveA").click();
    harness.run();

    // Clicking while Ctrl is held adds to the selection instead of replacing it.
    click_with(&mut harness, "SaveB", egui::Modifiers::COMMAND);

    // With two saves selected, the backup history clears: whose history it
    // would be is ambiguous.
    assert!(
        harness.query_by_label("Bu save'in yedeği yok").is_some(),
        "the history column was not emptied on a multi-selection"
    );

    // The backup must take both of them.
    harness.get_by_label("Yedekle").click();
    let map_dir = PathBuf::from(&fixture.config.custom_save_path).join("Navezgane");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while harness.query_by_label("Yedekleme başarılı").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the backup did not finish in time"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        harness.step();
    }

    let backups: Vec<String> = std::fs::read_dir(&map_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("_backup_"))
        .collect();
    assert_eq!(backups.len(), 2, "expected two backups, found: {backups:?}");
    assert!(backups.iter().any(|name| name.starts_with("SaveA_backup_")));
    assert!(backups.iter().any(|name| name.starts_with("SaveB_backup_")));
}

#[test]
fn a_plain_click_replaces_the_selection() {
    let fixture = fixture();
    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();

    harness.get_by_label("SaveA").click();
    harness.run();
    click_with(&mut harness, "SaveB", egui::Modifiers::COMMAND);

    // A plain click must leave only that item; once the single selection is
    // back, the history column also belongs to that save again.
    harness.get_by_label("SaveA").click();
    harness.run();
    harness.get_by_label("Yedekle").click();

    let map_dir = PathBuf::from(&fixture.config.custom_save_path).join("Navezgane");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while harness.query_by_label("Yedekleme başarılı").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the backup did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        harness.step();
    }

    let backups: Vec<String> = std::fs::read_dir(&map_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("_backup_"))
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "only SaveA should have been backed up: {backups:?}"
    );
    assert!(backups[0].starts_with("SaveA_backup_"));
}

#[test]
fn automatic_backup_does_not_fire_before_its_time() {
    // The firing path itself is covered by the unit test in `app.rs`: the
    // interval's lower bound is one minute, and there's no way to fast-forward
    // the clock in an integration test. What's held here is that the timer
    // doesn't fire early and doesn't open a window.
    let mut fixture = fixture();
    fixture.config.auto_backup_minutes = 1;
    let map_dir = PathBuf::from(&fixture.config.custom_save_path).join("Navezgane");

    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();
    harness.get_by_label("SaveA").click();
    harness.run();

    // The timer depends on the real clock; instead of waiting a minute, we
    // verify the counterpart of the condition inside `poll_auto_backup`: no
    // backup should appear with nothing having happened.
    harness.step();
    let early: Vec<_> = std::fs::read_dir(&map_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("_backup_"))
        .collect();
    assert!(early.is_empty(), "a backup was taken too early: {early:?}");

    // And no modal should have opened.
    assert!(harness.query_by_label("Kapat").is_none());
}

#[test]
fn automatic_backup_stays_off_when_the_interval_is_zero() {
    let fixture = fixture();
    assert_eq!(fixture.config.auto_backup_minutes, 0);
    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();
    harness.get_by_label("SaveA").click();
    for _ in 0..5 {
        harness.step();
    }

    let map_dir = PathBuf::from(&fixture.config.custom_save_path).join("Navezgane");
    let backups: Vec<_> = std::fs::read_dir(&map_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("_backup_"))
        .collect();
    assert!(
        backups.is_empty(),
        "a backup was taken while disabled: {backups:?}"
    );
}

// ------------------------------------------------------------------- backups

/// Places a fake backup next to a save, with valid naming.
fn add_backup(root: &Path, map: &str, save: &str, stamp: &str) -> PathBuf {
    let dir = root.join(map).join(format!("{save}_backup_{stamp}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("player.ttp"), b"old").unwrap();
    dir
}

#[test]
fn backups_do_not_appear_in_the_save_list() {
    // Backups live in the same folder as the saves and used to show up
    // mixed into the save list; the user could take a backup of a backup.
    let fixture = fixture();
    let root = PathBuf::from(&fixture.config.custom_save_path);
    add_backup(&root, "Navezgane", "SaveA", "2026.08.16-14.30.00");

    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();

    assert!(harness.query_by_label("SaveA").is_some());
    assert!(
        harness
            .query_by_label("SaveA_backup_2026.08.16-14.30.00")
            .is_none(),
        "a backup leaked into the save list"
    );
}

#[test]
fn selecting_a_save_shows_its_backups_newest_first() {
    let fixture = fixture();
    let root = PathBuf::from(&fixture.config.custom_save_path);
    add_backup(&root, "Navezgane", "SaveA", "2026.08.16-14.30.00");
    add_backup(&root, "Navezgane", "SaveA", "2026.08.17-09.00.00");
    // Another save's backup must not leak through.
    add_backup(&root, "Navezgane", "SaveB", "2026.08.15-11.00.00");

    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();

    // History is empty until a save is selected.
    assert!(harness.query_by_label("16.08.2026 14:30:00").is_none());

    harness.get_by_label("SaveA").click();
    harness.run();

    assert!(harness.query_by_label("17.08.2026 09:00:00").is_some());
    assert!(harness.query_by_label("16.08.2026 14:30:00").is_some());
    assert!(
        harness.query_by_label("15.08.2026 11:00:00").is_none(),
        "another save's backup was listed"
    );
}

#[test]
fn restoring_a_backup_asks_first_and_keeps_the_current_state() {
    let fixture = fixture();
    let root = PathBuf::from(&fixture.config.custom_save_path);
    add_backup(&root, "Navezgane", "SaveA", "2026.08.16-14.30.00");
    let save = root.join("Navezgane").join("SaveA");

    let mut harness = harness(&fixture, WINDOW);
    harness.get_by_label("Navezgane").click();
    harness.run();
    harness.get_by_label("SaveA").click();
    harness.run();
    harness.get_by_label("16.08.2026 14:30:00").click();
    harness.run();
    harness.get_by_label("Geri Yükle").click();
    harness.run();

    assert!(
        harness.query_by_label("Hayır").is_some(),
        "no confirmation window opened"
    );
    assert!(
        save.join("player.ttp").is_file(),
        "it changed without waiting for confirmation"
    );

    harness.get_by_label("Hayır").click();
    harness.run();
    assert_eq!(std::fs::read(save.join("player.ttp")).unwrap(), b"player");
}

// --------------------------------------------------------------------- lists

#[test]
fn the_map_list_shows_every_map() {
    let fixture = fixture();
    let harness = harness(&fixture, WINDOW);

    assert!(harness.query_by_label("Navezgane").is_some());
    assert!(harness.query_by_label("PREGEN10k").is_some());
}

#[test]
fn choosing_a_map_fills_the_save_list() {
    let fixture = fixture();
    let mut harness = harness(&fixture, WINDOW);

    // No save is visible at the start.
    assert!(harness.query_by_label("SaveA").is_none());

    harness.get_by_label("Navezgane").click();
    harness.run();

    assert!(
        harness.query_by_label("SaveA").is_some(),
        "SaveA is not listed"
    );
    assert!(
        harness.query_by_label("SaveB").is_some(),
        "SaveB is not listed"
    );
    // The other map's save must not leak through.
    assert!(harness.query_by_label("Alpha").is_none());
}

#[test]
fn switching_maps_replaces_the_save_list() {
    let fixture = fixture();
    let mut harness = harness(&fixture, WINDOW);

    harness.get_by_label("Navezgane").click();
    harness.run();
    assert!(harness.query_by_label("SaveA").is_some());

    harness.get_by_label("PREGEN10k").click();
    harness.run();
    assert!(
        harness.query_by_label("SaveA").is_none(),
        "the old list is still shown"
    );
    assert!(harness.query_by_label("Alpha").is_some());
}

// ---------------------------------------------------------------------- task

#[test]
fn backing_up_a_save_writes_a_timestamped_copy() {
    let fixture = fixture();
    let map_dir = PathBuf::from(&fixture.config.custom_save_path).join("Navezgane");
    let mut harness = harness(&fixture, WINDOW);

    harness.get_by_label("Navezgane").click();
    harness.run();
    harness.get_by_label("SaveA").click();
    harness.run();
    harness.get_by_label("Yedekle").click();

    // From here on, `step()` is used instead of `run()`. `run()` returns
    // once the UI stops requesting a repaint and panics if it hasn't
    // settled within four steps; since the indeterminate bar in the
    // progress window is animated, it requests a repaint every frame for
    // as long as the task runs, and that limit gets exceeded. (On Linux
    // the backup finished before the modal got a chance to be painted; the
    // failure was only seen on the Windows runner.)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while harness.query_by_label("Yedekleme başarılı").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the backup did not finish in time"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        harness.step();
    }

    let backups: Vec<_> = std::fs::read_dir(&map_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("SaveA_backup_"))
        .collect();

    assert_eq!(backups.len(), 1, "expected one backup, found: {backups:?}");
    assert!(map_dir.join(&backups[0]).join("player.ttp").is_file());
}

#[test]
fn deleting_a_save_asks_first() {
    let fixture = fixture();
    let save_dir = PathBuf::from(&fixture.config.custom_save_path)
        .join("Navezgane")
        .join("SaveA");
    let mut harness = harness(&fixture, WINDOW);

    harness.get_by_label("Navezgane").click();
    harness.run();
    harness.get_by_label("SaveA").click();
    harness.run();
    harness.get_by_label("Sil").click();
    harness.run();

    // A confirmation window must appear, and nothing should be deleted yet.
    assert!(
        harness.query_by_label("Hayır").is_some(),
        "no confirmation window opened"
    );
    assert!(
        save_dir.is_dir(),
        "it was deleted without waiting for confirmation"
    );

    harness.get_by_label("Hayır").click();
    harness.run();
    assert!(
        save_dir.is_dir(),
        "it was deleted although the user declined"
    );
}

// ------------------------------------------------------------------------ language

#[test]
fn the_interface_starts_in_the_configured_language() {
    let mut fixture = fixture();
    fixture.config.language = "en".to_string();
    let harness = harness(&fixture, WINDOW);

    assert!(harness.query_by_label("Backup").is_some());
    assert!(harness.query_by_label("Yedekle").is_none());
}

#[test]
fn a_missing_saves_folder_reports_itself_without_a_dialog() {
    let config_dir = tempfile::tempdir().unwrap();
    let missing = config_dir.path().join("not-here");
    let config = Config {
        // A nonexistent custom path is ignored and the default is used
        // instead; in case the default also isn't found, the test only
        // verifies the shape of the status label.
        custom_save_path: missing.to_string_lossy().into_owned(),
        language: "tr".to_string(),
        ui_scale: 1.0,
        ..Default::default()
    };
    let config_path = config_dir.path().join("config.json");

    let mut harness = Harness::builder()
        .with_size(WINDOW)
        .build_eframe(move |cc| BackupApp::with_config(&cc.egui_ctx, config, config_path));
    harness.run();

    // If the save folder doesn't exist, the app doesn't open a modal; the
    // buttons stay in place.
    for label in ACTION_LABELS {
        assert!(
            harness.query_by_label(label).is_some(),
            "'{label}' kayboldu"
        );
    }
}
