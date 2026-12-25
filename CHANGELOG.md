# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Releases before this file existed are listed on the
[releases page](https://github.com/umityatarkalkmaz/7DaysToBackup-rust/releases).

## [Unreleased]

### Fixed

- Importing an archive whose entries are named `./SaveA/...`, `/SaveA/...` or
  `x/../SaveA/...` no longer overwrites an existing save, and cancelling such an import no
  longer deletes it.
- Closing the window during a backup no longer leaves a half-copied folder that looks like a
  complete backup. A running restore, export or import is also rolled back before exit.
- Confirming a delete or restore can no longer start on top of an automatic backup that
  began while the question was open.
- Changing the language no longer replaces the automatic backup result with a false "save
  folder not found" notice.
- Error details follow the selected language; the English interface used to show them in
  Turkish.

### Changed

- Automatic cleanup deletes only automatic backups. Manual backups and the copy a restore
  sets aside used to be deleted too once enough newer backups existed.
- Automatic backups are marked: their folder name ends in `_auto` and the history shows
  "(automatic)". Automatic backups taken by earlier versions carry no mark, so they are kept
  and have to be deleted by hand. Earlier versions list a marked folder as a save.
- Archives with an absolute path or a `..` component are rejected instead of being
  normalized.
- Log messages are in English.
- Building from source needs Rust 1.99.
