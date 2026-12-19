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
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_err() {
            return false;
        }
        match std::fs::rename(&tmp, path) {
            Ok(()) => true,
            Err(_) => {
                let _ = std::fs::remove_file(path);
                std::fs::rename(&tmp, path).is_ok()
            }
        }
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
    pub tray_ok: bool,
    pub tray_error: Option<String>,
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

#[derive(Clone, Debug)]
pub enum UiEvent {
    /// Settings changed in the UI; main reloads routing, re-registers hotkey,
    /// and schedules a debounced save.
    SettingsChanged,
    /// The UI window closed (X, focus loss, Escape). The UI thread is exiting.
    Closed,
    /// User asked to quit SmoothScroll; main must tear down the runtime.
    QuitRequested,
}

pub struct SharedInner {
    pub settings: AppSettings,
    pub stats: DailyStats,
    pub write_lock: Option<WriteLockInfo>,
    pub current_app: Option<AppTarget>,
    pub current_monitor: String,
    pub runtime: RuntimeStatus,
    pub active_tab: Tab,
    pub os_reduce_motion: bool,
    pub ui_ctx: Option<egui::Context>,
    pub ui_request: Option<UiRequest>,
    pub ui_open: bool,
    pub ui_mode: Option<&'static str>,
    pub config_dir: PathBuf,
    pub log_file: PathBuf,
    /// For screenshots / validation: keep the window topmost.
    pub topmost: bool,
    /// For tray-panel screenshots: do not auto-close on focus loss.
    pub no_auto_close: bool,
    /// Initial scroll offset for settings content (screenshot tests).
    pub initial_scroll: f32,
}

pub struct Shared {
    inner: Mutex<SharedInner>,
    /// True while the settings/chrome UI is open (used by main to decide
    /// foreground polling and whether tray events should wake the window).
    pub ui_open_flag: AtomicBool,
}

impl Shared {
    pub fn new(
        settings: AppSettings,
        stats: DailyStats,
        write_lock: Option<WriteLockInfo>,
        config_dir: PathBuf,
        log_file: PathBuf,
    ) -> Arc<Self> {
        let current_monitor = smoothscroll_platform::list_monitors()
            .into_iter()
            .find(|m| m.is_primary)
            .map(|m| m.device_name)
            .unwrap_or_default();
        Arc::new(Self {
            inner: Mutex::new(SharedInner {
                settings,
                stats,
                write_lock,
                current_app: None,
                current_monitor,
                runtime: RuntimeStatus::default(),
                active_tab: Tab::Scroll,
                os_reduce_motion: smoothscroll_platform::is_os_reduce_motion(),
                ui_ctx: None,
                ui_request: None,
                ui_open: false,
                ui_mode: None,
                config_dir,
                log_file,
                topmost: false,
                no_auto_close: false,
                initial_scroll: 0.0,
            }),
            ui_open_flag: AtomicBool::new(false),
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

    pub fn mark_ui_open(&self, open: bool, mode: Option<&'static str>) {
        self.ui_open_flag.store(open, Ordering::SeqCst);
        let mut inner = self.lock();
        inner.ui_open = open;
        inner.ui_mode = mode;
        if !open {
            inner.ui_ctx = None;
        }
    }

    pub fn set_ui_ctx(&self, ctx: egui::Context) {
        self.lock().ui_ctx = Some(ctx);
    }

    pub fn wake_ui(&self) {
        let ctx = self.lock().ui_ctx.clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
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
    /// (≈ pixels); `process` is the routed app; `notch_delta` is the raw notch
    /// magnitude in 1/120 detents (used to count notches).
    pub fn record_output(&self, process: &str, units: i32, velocity_px_s: f64, dt_ms: f64) {
        if units == 0 {
            return;
        }
        let mut inner = self.lock();
        let mag = units.unsigned_abs() as f64;
        inner.stats.record_distance(process, mag);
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
        let date = inner.stats.date.clone();
        inner.stats = DailyStats::new(date);
    }

    pub fn ensure_stats_date(&self, today: &str) -> bool {
        let mut inner = self.lock();
        let changed = inner.stats.ensure_date(today);
        changed
    }

    /// Append a line to the runtime log file (used for wheel/engine traces).
    pub fn log(&self, msg: &str) {
        let path = self.lock().log_file.clone();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let tick = smoothscroll_platform::monotonic_ms();
            let _ = writeln!(f, "[{tick}] {msg}");
        }
    }

}
