//! 7DaysToBackup — a 7 Days to Die save backup tool.
//!
//! Layering rule: `core` and `task` have no `egui`/`eframe` import. The same
//! rationale as keeping the `core/` package free of Qt in the Python version —
//! these modules' tests must be able to run on a headless machine too.

pub mod core;
pub mod i18n;
pub mod task;
pub mod ui;
