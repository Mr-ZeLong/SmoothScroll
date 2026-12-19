//! Pure, platform-independent core for the native SmoothScroll rewrite.
//!
//! This crate deliberately has no Windows dependencies so the motion engine,
//! settings migration, profile routing and statistics can be tested on any
//! host (including CI and WSL) with `cargo test -p smoothscroll-core`.
// Tests intentionally mutate a `Default::default()` settings value field by
// field to mirror incremental config edits; keep that style and allow the lint.
#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

pub mod easing;
pub mod engine;
pub mod mode;
pub mod routing;
pub mod settings;
pub mod stats;

pub use settings::{AppSettings, EasingMode, MotionOptions, Precision};
