//! State shared between the long-lived tray/runtime main thread and the
//! on-demand eframe UI thread. One mutex protects a small snapshot; the mouse
//! hook reads a separate, lock-light `Arc<RwLock<Arc<AppSettings>>>` snapshot
//! (a pointer swap under a short lock) so input latency never depends on UI
//! work.

use eframe::egui;
use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::AppSettings;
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
            "about" => Tab::About,
            _ => Tab::Scroll,
        }
    }
}

/// Snapshot the tray runtime writes for the on-demand UI child process
/// (`ui-runtime.json`). Keeps the UI's current-app and runtime-status views
/// live without any IPC beyond polling a small file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// Serialize and write the snapshot. The runtime's hot path uses
    /// [`Self::write_json`] after serializing once for the diff, so this
    /// convenience wrapper is kept for other callers/tests.
    #[allow(dead_code)]
    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        self.write_json(path, &json)
    }

    /// Write an already-serialized snapshot. The runtime serializes once to
    /// diff against its cache and then passes the same string here, avoiding a
    /// second `serde_json::to_string`.
    pub fn write_json(&self, path: &std::path::Path, json: &str) -> bool {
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
        write_lock: Option<WriteLockInfo>,
        config_dir: PathBuf,
        log_file: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SharedInner {
                settings,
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

    /// Enqueue a line for the runtime log file (used for wheel/engine traces,
    /// runtime/UI events and `ui:` lifecycle messages).
    ///
    /// Routed through the background batch writer: the caller formats the line
    /// and enqueues it without filesystem I/O; the worker appends batches every
    /// ~100 ms / 16 KiB, and normal exits call `config::flush_log()` so queued
    /// lines are on disk before the process ends.
    pub fn log(&self, msg: &str) {
        let path = self.lock().log_file.clone();
        let tick = smoothscroll_platform::monotonic_ms();
        let line = format!("[{tick}] {msg}\n");
        crate::config::log_async(&path, &line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_shared() -> Arc<Shared> {
        Shared::new(
            AppSettings::default(),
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
    fn runtime_file_equality_covers_published_fields() {
        let rf = RuntimeFile {
            app_process: "chrome.exe".to_owned(),
            app_display: "Chrome".to_owned(),
            hook_ok: true,
            pacer_label: "High-resolution timer · 160 Hz".to_owned(),
            compositor_active: false,
            os_reduce_motion: false,
            ..RuntimeFile::default()
        };
        assert_eq!(rf, rf.clone());
        let mut changed = rf.clone();
        changed.app_process = "feishu.exe".to_owned();
        assert_ne!(rf, changed);
        let mut changed = rf.clone();
        changed.hook_error = Some("boom".to_owned());
        assert_ne!(rf, changed);
        let mut changed = rf.clone();
        changed.pacer_label = "Compositor / VSync · 60 Hz".to_owned();
        assert_ne!(rf, changed);
        let mut changed = rf.clone();
        changed.os_reduce_motion = true;
        assert_ne!(rf, changed);
    }
}
