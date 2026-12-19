//! State shared between the long-lived tray/runtime main thread and the
//! on-demand eframe UI thread. One mutex protects a small snapshot; the mouse
//! hook reads a separate, lock-light `Arc<RwLock<AppSettings>>` snapshot so
//! input latency never depends on UI work.

use eframe::egui;
use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::AppSettings;
use smoothscroll_core::stats::DailyStats;
use smoothscroll_platform::AppTarget;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::config::WriteLockInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Scroll,
    Advanced,
    Apps,
    Devices,
    GameMode,
    Behavior,
    Stats,
    About,
}

impl Tab {
    pub fn id(self) -> &'static str {
        match self {
            Tab::Scroll => "scroll",
            Tab::Advanced => "advanced",
            Tab::Apps => "apps",
            Tab::Devices => "devices",
            Tab::GameMode => "gamemode",
            Tab::Behavior => "behavior",
            Tab::Stats => "stats",
            Tab::About => "about",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "advanced" => Tab::Advanced,
            "apps" => Tab::Apps,
            "devices" => Tab::Devices,
            "game_mode" | "gamemode" => Tab::GameMode,
            "behavior" => Tab::Behavior,
            "stats" => Tab::Stats,
            "about" => Tab::About,
            _ => Tab::Scroll,
        }
    }
}

/// Snapshot the tray runtime writes for the on-demand UI child process
/// (`ui-runtime.json`). Keeps the UI's current-app and runtime-status views
/// live without any IPC beyond polling a small file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeFile {
    pub app_process: String,
    pub app_display: String,
    pub hook_ok: bool,
    pub hook_error: Option<String>,
    pub hotkey_ok: bool,
    pub hotkey_error: Option<String>,
    pub compositor_active: bool,
    pub pacer_label: String,
    pub os_reduce_motion: bool,
}

impl RuntimeFile {
    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        crate::config::write_file_atomic(path, json.as_bytes()).is_ok()
    }

    pub fn read(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }
}

/// Cross-process request written by the tray runtime when the UI child is
/// already open (second launch, tray double-click or right-click). The child
/// polls `ui-request.json` and feeds the request back into `Shared::request_ui`
/// so the existing window can switch/focus instead of the request being dropped.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiRequestFile {
    Settings,
    Tray {
        cursor: (i32, i32),
        work: (i32, i32, i32, i32),
        dpi: u32,
    },
}

impl UiRequestFile {
    pub fn from_request(request: &UiRequest) -> Self {
        match request {
            UiRequest::ShowSettings => Self::Settings,
            UiRequest::ShowTray { cursor, work, dpi } => Self::Tray {
                cursor: *cursor,
                work: *work,
                dpi: *dpi,
            },
        }
    }

    pub fn into_request(self) -> UiRequest {
        match self {
            Self::Settings => UiRequest::ShowSettings,
            Self::Tray { cursor, work, dpi } => UiRequest::ShowTray { cursor, work, dpi },
        }
    }

    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        crate::config::write_file_atomic(path, json.as_bytes()).is_ok()
    }

    pub fn read(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }
}

#[derive(Clone, Debug, Default)]
pub struct RuntimeStatus {
    pub hook_ok: bool,
    pub hook_error: Option<String>,
    pub pacer_label: String,
    pub hotkey_ok: bool,
    pub hotkey_error: Option<String>,
    pub compositor_active: bool,
}

#[derive(Clone, Debug)]
pub enum UiRequest {
    ShowSettings,
    ShowTray {
        /// Physical cursor position at the tray click.
        cursor: (i32, i32),
        /// Physical work-area rectangle `(x, y, width, height)` of the monitor
        /// containing the cursor.
        work: (i32, i32, i32, i32),
        dpi: u32,
    },
}

pub struct SharedInner {
    pub settings: AppSettings,
    pub stats: DailyStats,
    pub write_lock: Option<WriteLockInfo>,
    pub current_app: Option<AppTarget>,
    pub runtime: RuntimeStatus,
    pub active_tab: Tab,
    pub os_reduce_motion: bool,
    pub ui_ctx: Option<egui::Context>,
    pub ui_request: Option<UiRequest>,
    pub config_dir: PathBuf,
    pub log_file: PathBuf,
    /// False when this process uses a non-default `--config-dir` override:
    /// HKCU Run autostart belongs to the default config only.
    pub autostart_allowed: bool,
    /// For screenshots / validation: keep the window topmost.
    pub topmost: bool,
    /// For tray-panel screenshots: do not auto-close on focus loss.
    pub no_auto_close: bool,
    /// Initial scroll offset for settings content (screenshot tests).
    pub initial_scroll: f32,
}

pub struct Shared {
    inner: Mutex<SharedInner>,
    /// Set when the UI child is woken by the named UI wake event (or an
    /// in-process `wake_ui`): the next frame must refresh its file snapshot
    /// immediately instead of waiting for the 220 ms file-check gate (idle
    /// fallback repaint is 1 s). The flag is consumed by
    /// `ui/sync.rs::poll_client_files`.
    ui_wake_pending: AtomicBool,
}

impl Shared {
    pub fn new(
        settings: AppSettings,
        stats: DailyStats,
        write_lock: Option<WriteLockInfo>,
        config_dir: PathBuf,
        log_file: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SharedInner {
                settings,
                stats,
                write_lock,
                current_app: None,
                runtime: RuntimeStatus::default(),
                active_tab: Tab::Scroll,
                os_reduce_motion: smoothscroll_platform::is_os_reduce_motion(),
                ui_ctx: None,
                ui_request: None,
                config_dir,
                log_file,
                autostart_allowed: true,
                topmost: false,
                no_auto_close: false,
                initial_scroll: 0.0,
            }),
            ui_wake_pending: AtomicBool::new(false),
        })
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, SharedInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn settings(&self) -> AppSettings {
        self.lock().settings.clone()
    }

    pub fn stats(&self) -> DailyStats {
        self.lock().stats.clone()
    }

    pub fn set_ui_ctx(&self, ctx: egui::Context) {
        self.lock().ui_ctx = Some(ctx);
    }

    /// Drop the live egui context reference when the UI run ends.
    pub fn clear_ui_ctx(&self) {
        self.lock().ui_ctx = None;
    }

    pub fn wake_ui(&self) {
        self.ui_wake_pending.store(true, Ordering::Release);
        let ctx = self.lock().ui_ctx.clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }

    /// Consume a pending UI wake: true when the UI was woken by the runtime's
    /// wake event since the last poll, so the caller bypasses the 220 ms file
    /// check gate (and its 1 s idle fallback) and refreshes runtime state on
    /// this frame.
    pub fn take_wake_pending(&self) -> bool {
        self.ui_wake_pending.swap(false, Ordering::AcqRel)
    }

    /// Ask the UI (if it has a live egui context) to close on its next frame.
    pub fn request_ui_close(&self) {
        let ctx = self.lock().ui_ctx.clone();
        if let Some(ctx) = ctx {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub fn request_ui(&self, request: UiRequest) {
        {
            let mut inner = self.lock();
            inner.ui_request = Some(request);
            if let Some(ctx) = &inner.ui_ctx {
                ctx.request_repaint();
            }
        }
        self.wake_ui();
    }

    pub fn take_ui_request(&self) -> Option<UiRequest> {
        self.lock().ui_request.take()
    }

    pub fn set_runtime(&self, f: impl FnOnce(&mut RuntimeStatus)) {
        f(&mut self.lock().runtime);
    }

    /// Update the roster of running apps? done via platform in UI.
    pub fn update_current_app(&self, app: Option<AppTarget>) {
        let mut inner = self.lock();
        inner.current_app = app;
    }

    /// Record an emitted wheel output for stats. `units` are output units
    /// (≈ pixels); `process` is the routed app; `velocity_px_s`/`dt_ms` feed
    /// peak velocity and active time. Canonicalises `process` first; hot-path
    /// callers that already cache the canonical key use [`Self::record_output_key`].
    ///
    /// Retained as the convenience entry point for non-hot-path callers and
    /// tests; the engine worker now calls `record_output_key` directly.
    #[allow(dead_code)]
    pub fn record_output(&self, process: &str, units: i32, velocity_px_s: f64, dt_ms: f64) {
        if units == 0 {
            return;
        }
        let key = smoothscroll_core::settings::canonical_process_key(process);
        self.record_output_key(&key, units, velocity_px_s, dt_ms);
    }

    /// Like [`Self::record_output`], but `canonical_key` is already the
    /// [`canonical_process_key`](smoothscroll_core::settings::canonical_process_key)
    /// result, so the engine worker can cache it per axis instead of
    /// canonicalising the process name on every emitted frame. An empty key is
    /// recorded as `"unknown"` by [`DailyStats::record_distance_key`].
    pub fn record_output_key(
        &self,
        canonical_key: &str,
        units: i32,
        velocity_px_s: f64,
        dt_ms: f64,
    ) {
        if units == 0 {
            return;
        }
        let mut inner = self.lock();
        let mag = units.unsigned_abs() as f64;
        inner.stats.record_distance_key(canonical_key, mag);
        inner.stats.record_active(dt_ms.round().max(0.0) as u64);
        inner.stats.record_velocity(velocity_px_s.max(0.0));
    }

    pub fn record_notch(&self, notches_in_120ths: u64) {
        let mut inner = self.lock();
        if notches_in_120ths == 0 {
            return;
        }
        // Accumulate fractions in active_time_ms? Use a dedicated local in the
        // engine; here the caller passes whole notches.
        inner.stats.record_notch(notches_in_120ths);
    }

    pub fn reset_stats(&self) {
        let mut inner = self.lock();
        inner.stats = DailyStats::new(smoothscroll_platform::local_date_string());
    }

    pub fn ensure_stats_date(&self, today: &str) -> bool {
        let mut inner = self.lock();
        let changed = inner.stats.ensure_date(today);
        changed
    }

    /// Append a line to the runtime log file (used for wheel/engine traces).
    pub fn log(&self, msg: &str) {
        let path = self.lock().log_file.clone();
        let tick = smoothscroll_platform::monotonic_ms();
        let line = format!("[{tick}] {msg}\n");
        let _ = crate::config::append_log_line(&path, &line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_shared() -> Arc<Shared> {
        Shared::new(
            AppSettings::default(),
            DailyStats::new("2026-12-19"),
            None,
            PathBuf::from("."),
            PathBuf::from("."),
        )
    }

    #[test]
    fn wake_ui_marks_pending_until_consumed() {
        let shared = test_shared();
        assert!(
            !shared.take_wake_pending(),
            "fresh shared has no wake pending"
        );
        shared.wake_ui();
        assert!(
            shared.take_wake_pending(),
            "wake_ui must mark a pending wake"
        );
        assert!(
            !shared.take_wake_pending(),
            "taking the pending wake must consume it"
        );
        // Multiple wakes coalesce into one pending poll.
        shared.wake_ui();
        shared.wake_ui();
        assert!(shared.take_wake_pending());
        assert!(!shared.take_wake_pending());
    }

    #[test]
    fn request_ui_also_marks_pending_wake() {
        let shared = test_shared();
        shared.request_ui(UiRequest::ShowSettings);
        assert!(shared.take_wake_pending());
        assert!(matches!(
            shared.take_ui_request(),
            Some(UiRequest::ShowSettings)
        ));
    }

    #[test]
    fn record_output_key_matches_record_output() {
        let by_name = test_shared();
        let by_key = test_shared();
        let inputs: &[(&str, i32, f64, f64)] = &[
            ("Chrome.exe", 120, 500.0, 8.4),
            ("chrome", 60, 300.0, 7.6),
            ("", 24, 100.0, 4.0),
            // Zero-unit batches are ignored before stats are touched.
            ("Feishu", 0, 999.0, 10.0),
            ("Feishu", -48, 200.0, 16.0),
        ];
        for (process, units, velocity, dt) in inputs {
            let key = smoothscroll_core::settings::canonical_process_key(process);
            by_name.record_output(process, *units, *velocity, *dt);
            by_key.record_output_key(&key, *units, *velocity, *dt);
        }
        let expected = by_name.stats();
        let actual = by_key.stats();
        assert_eq!(actual, expected);
        assert_eq!(actual.total_scroll_distance_px, 252.0);
        assert_eq!(actual.app_distances.len(), 3);
        assert_eq!(actual.app_distances.get("chrome"), Some(&180.0));
        assert_eq!(actual.app_distances.get("unknown"), Some(&24.0));
        assert_eq!(actual.app_distances.get("feishu"), Some(&48.0));
        // round(8.4) + round(7.6) + 4 + 16; the zero-unit batch is skipped.
        assert_eq!(actual.active_time_ms, 36);
        assert_eq!(actual.peak_velocity, 500.0);
    }
}
