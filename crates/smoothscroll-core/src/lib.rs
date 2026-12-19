//! Pure, platform-independent core for the native SmoothScroll rewrite.
//!
//! This crate deliberately has no Windows dependencies so the motion engine,
//! settings migration, profile routing and statistics can be tested on any
//! host (including CI and WSL) with `cargo test -p smoothscroll-core`.

pub mod easing;
pub mod engine;
pub mod presets;
pub mod routing;
pub mod settings;
pub mod stats;

pub use settings::{AppSettings, EasingMode, MotionOptions, Precision};
