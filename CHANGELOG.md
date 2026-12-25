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

- Archives with an absolute path or a `..` component are rejected instead of being
  normalized.
- Log messages are in English.
- Building from source needs Rust 1.99.
