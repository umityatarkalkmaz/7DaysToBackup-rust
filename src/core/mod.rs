//! The GUI-independent core: paths, configuration, logging and save operations.

pub mod config;
pub mod error;
pub mod log;
pub mod ops;
pub mod paths;
pub mod platform;

pub use error::OpError;
