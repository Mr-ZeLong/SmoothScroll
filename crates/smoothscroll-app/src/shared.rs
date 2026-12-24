//! State shared between the long-lived tray/runtime main thread and the
//! on-demand eframe UI thread. One mutex protects a small snapshot; the mouse
//! hook reads a separate, lock-light `Arc<RwLock<Arc<AppSettings>>>` snapshot
//! (a pointer swap under a short lock) so input latency never depends on UI
//! work.

use eframe::egui;
use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::AppSettings;
use smoothscroll_platform::AppTarget;
use std::path::{Path, PathBuf};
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

/// Atomically claim a one-shot JSON request file: rename it to a unique
/// per-process processing name (atomic on NTFS), then read and remove the
/// claimed copy. A newer request written to the original path after the rename
/// is left untouched for the next poll. Filesystems without rename support
/// fall back to read-then-remove.
fn claim_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let processing = processing_path(path);
    match std::fs::rename(path, &processing) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => {
            let text = std::fs::read_to_string(path).ok()?;
            let _ = std::fs::remove_file(path);
            return serde_json::from_str(&text).ok();
        }
    }
    let parsed = std::fs::read_to_string(&processing)
        .ok()
        .and_then(|text| serde_json::from_str::<T>(&text).ok());
    let _ = std::fs::remove_file(&processing);
    parsed
}

fn processing_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("request");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    path.with_file_name(format!("{name}.processing-{}-{nonce}", std::process::id()))
}

/// Cross-process request written by the tray runtime when the UI child is
/// already open (second launch, tray double-click or right-click). The child
/// polls `ui-request.json` and feeds the request back into `Shared::request_ui`
/// so the existing window can switch/focus instead of the request being dropped.
///
/// Optional [`UiLaunchOptions`] (forwarded from a second launch: `--tab`,
/// `--scroll`, `--topmost`, `--no-auto-close`) are omitted when default, so the
/// legacy JSON shapes (`{"kind":"settings"}`, `{"kind":"tray",...}`) remain
/// byte-compatible for older readers and old request files still decode.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiRequestFile {
    Settings {
        #[serde(default, skip_serializing_if = "UiLaunchOptions::is_default")]
        options: UiLaunchOptions,
    },
    Tray {
        cursor: (i32, i32),
        work: (i32, i32, i32, i32),
        dpi: u32,
        #[serde(default, skip_serializing_if = "UiLaunchOptions::is_default")]
        options: UiLaunchOptions,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Optional launch/navigation flags carried by a UI request or a second-launch
/// request. Every field defaults to "absent/off", so a request without options
/// serializes exactly like the legacy request shape.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiLaunchOptions {
    /// Settings tab id (`scroll`, `advanced`, `apps`, `devices`,
    /// `game_mode`/`gamemode`, `behavior`, `about`); absent/unknown = current.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// Initial scroll offset for the settings content (absent/<= 0 = default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll: Option<f32>,
    /// Keep the window topmost (validation/screenshot aid).
    #[serde(skip_serializing_if = "is_false")]
    pub topmost: bool,
    /// Do not auto-close the tray panel on focus loss (validation aid).
    #[serde(skip_serializing_if = "is_false")]
    pub no_auto_close: bool,
}

impl UiLaunchOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// One-shot request written by a second launch (when the single-instance mutex
/// is held) and consumed by the running runtime on its next loop iteration.
///
/// The old second-launch path only posted the tray "show settings" message and
/// dropped `--tab`/`--tray-panel`/`--topmost`/`--no-auto-close`/`--scroll`;
/// this file carries them to the runtime, which then either forwards them to a
/// live UI child (`ui-request.json`) or spawns the child with the matching
/// args. The runtime removes stale copies at startup and always consumes the
/// file in its main loop, so forwarding works even when the tray host / cookie
/// is unavailable (the second launch also signals the main wake event when it
/// can).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecondInstanceRequest {
    /// Second launch asked for the tray quick panel instead of settings.
    #[serde(skip_serializing_if = "is_false")]
    pub tray_panel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll: Option<f32>,
    #[serde(skip_serializing_if = "is_false")]
    pub topmost: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub no_auto_close: bool,
}

impl SecondInstanceRequest {
    pub fn from_options(tray_panel: bool, options: &UiLaunchOptions) -> Self {
        Self {
            tray_panel,
            tab: options.tab.clone(),
            scroll: options.scroll,
            topmost: options.topmost,
            no_auto_close: options.no_auto_close,
        }
    }

    pub fn options(&self) -> UiLaunchOptions {
        UiLaunchOptions {
            tab: self.tab.clone(),
            scroll: self.scroll,
            topmost: self.topmost,
            no_auto_close: self.no_auto_close,
        }
    }

    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        crate::config::write_file_atomic(path, json.as_bytes()).is_ok()
    }

    /// Read without consuming (tests/diagnostics); production uses [`Self::claim`].
    #[allow(dead_code)]
    pub fn read(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Atomically claim and consume a pending second-launch request (see
    /// [`claim_json_file`]): a second launch writing a new request between the
    /// runtime's read and delete can no longer be lost.
    pub fn claim(path: &Path) -> Option<Self> {
        claim_json_file(path)
    }
}

impl UiRequestFile {
    /// Request with default (absent) launch options: the legacy behaviour.
    /// Production forwarding uses [`Self::from_request_with_options`]; this
    /// convenience form is kept for tests / compatibility callers.
    #[allow(dead_code)]
    pub fn from_request(request: &UiRequest) -> Self {
        Self::from_request_with_options(request, &UiLaunchOptions::default())
    }

    pub fn from_request_with_options(request: &UiRequest, options: &UiLaunchOptions) -> Self {
        match request {
            UiRequest::ShowSettings => Self::Settings {
                options: options.clone(),
            },
            UiRequest::ShowTray { cursor, work, dpi } => Self::Tray {
                cursor: *cursor,
                work: *work,
                dpi: *dpi,
                options: options.clone(),
            },
        }
    }

    /// Request action only, discarding launch options (tests / compatibility
    /// callers; production code uses [`Self::into_parts`]).
    #[allow(dead_code)]
    pub fn into_request(self) -> UiRequest {
        self.into_parts().0
    }

    /// Split the request into the UI action and its optional launch options.
    pub fn into_parts(self) -> (UiRequest, UiLaunchOptions) {
        match self {
            Self::Settings { options } => (UiRequest::ShowSettings, options),
            Self::Tray {
                cursor,
                work,
                dpi,
                options,
            } => (UiRequest::ShowTray { cursor, work, dpi }, options),
        }
    }

    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        crate::config::write_file_atomic(path, json.as_bytes()).is_ok()
    }

    /// Read without consuming (tests/diagnostics); production uses [`Self::claim`].
    #[allow(dead_code)]
    pub fn read(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Atomically claim and consume a pending forwarded request (see
    /// [`claim_json_file`]). A request written between the child's read and
    /// delete is no longer lost; the new file stays for the next poll.
    pub fn claim(path: &Path) -> Option<Self> {
        claim_json_file(path)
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
        // Same unified `[unix-ms]` timestamp base/format as `AppPaths::log`.
        crate::config::log_async(&path, &crate::config::log_line(msg));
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

    #[test]
    fn ui_request_file_keeps_legacy_json_shape_when_options_are_default() {
        let settings = UiRequestFile::from_request(&UiRequest::ShowSettings);
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            serde_json::json!({ "kind": "settings" })
        );
        let tray = UiRequestFile::from_request(&UiRequest::ShowTray {
            cursor: (11, 22),
            work: (1, 2, 3, 4),
            dpi: 144,
        });
        let value = serde_json::to_value(&tray).unwrap();
        assert_eq!(value["kind"], "tray");
        assert_eq!(value["cursor"], serde_json::json!([11, 22]));
        assert!(
            value.get("options").is_none(),
            "default options must be omitted: {value}"
        );
        // Legacy request JSON (written by older builds / before options) decodes.
        let legacy: UiRequestFile = serde_json::from_str(r#"{"kind":"settings"}"#).unwrap();
        assert!(matches!(legacy.into_request(), UiRequest::ShowSettings));
        let legacy_tray: UiRequestFile =
            serde_json::from_str(r#"{"kind":"tray","cursor":[1,2],"work":[3,4,5,6],"dpi":96}"#)
                .unwrap();
        assert!(matches!(
            legacy_tray.into_request(),
            UiRequest::ShowTray { .. }
        ));
    }

    #[test]
    fn ui_request_file_round_trips_launch_options() {
        let options = UiLaunchOptions {
            tab: Some("apps".to_owned()),
            scroll: Some(420.0),
            topmost: true,
            no_auto_close: true,
        };
        let file = UiRequestFile::from_request_with_options(&UiRequest::ShowSettings, &options);
        let json = serde_json::to_string(&file).unwrap();
        let back: UiRequestFile = serde_json::from_str(&json).unwrap();
        let (request, got) = back.into_parts();
        assert!(matches!(request, UiRequest::ShowSettings));
        assert_eq!(got, options);

        // Tray request also carries options.
        let tray_opts = UiLaunchOptions {
            topmost: true,
            ..UiLaunchOptions::default()
        };
        let tray = UiRequestFile::from_request_with_options(
            &UiRequest::ShowTray {
                cursor: (5, 6),
                work: (0, 0, 100, 100),
                dpi: 96,
            },
            &tray_opts,
        );
        let back: UiRequestFile =
            serde_json::from_str(&serde_json::to_string(&tray).unwrap()).unwrap();
        let (request, got) = back.into_parts();
        assert!(matches!(request, UiRequest::ShowTray { .. }));
        assert_eq!(got, tray_opts);
    }

    #[test]
    fn ui_request_claim_is_atomic_and_preserves_a_newer_request() {
        let dir =
            std::env::temp_dir().join(format!("smoothscroll-claim-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui-request.json");
        let first = UiRequestFile::from_request_with_options(
            &UiRequest::ShowSettings,
            &UiLaunchOptions {
                tab: Some("apps".to_owned()),
                ..UiLaunchOptions::default()
            },
        );
        assert!(first.write(&path));
        let claimed = UiRequestFile::claim(&path).expect("first claim");
        assert_eq!(claimed.into_parts().1.tab.as_deref(), Some("apps"));
        assert!(!path.exists(), "claimed request file must be consumed");
        assert!(
            UiRequestFile::claim(&path).is_none(),
            "second claim with no new request returns None"
        );

        // A request written after the claim is not deleted by the claim.
        let second = UiRequestFile::from_request_with_options(
            &UiRequest::ShowSettings,
            &UiLaunchOptions {
                tab: Some("advanced".to_owned()),
                ..UiLaunchOptions::default()
            },
        );
        assert!(second.write(&path));
        let claimed2 = UiRequestFile::claim(&path).expect("second claim");
        assert_eq!(claimed2.into_parts().1.tab.as_deref(), Some("advanced"));
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".processing-"))
            .collect();
        assert!(leftovers.is_empty(), "processing files must be removed");
        assert!(UiRequestFile::claim(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_instance_claim_consumes_once() {
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-second-claim-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("second-instance.json");
        let req = SecondInstanceRequest {
            tray_panel: true,
            tab: Some("devices".to_owned()),
            scroll: Some(120.0),
            topmost: true,
            no_auto_close: true,
        };
        assert!(req.write(&path));
        let claimed = SecondInstanceRequest::claim(&path).expect("claim");
        assert_eq!(claimed, req);
        assert!(!path.exists());
        assert!(SecondInstanceRequest::claim(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_instance_request_round_trips_and_defaults_cleanly() {
        let default = SecondInstanceRequest::default();
        assert_eq!(
            serde_json::to_value(&default).unwrap(),
            serde_json::json!({})
        );
        let parsed: SecondInstanceRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, default);
        assert!(!parsed.tray_panel);
        assert_eq!(parsed.options(), UiLaunchOptions::default());

        let req = SecondInstanceRequest {
            tray_panel: false,
            tab: Some("apps".to_owned()),
            scroll: Some(120.0),
            topmost: true,
            no_auto_close: true,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: SecondInstanceRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
        assert_eq!(back.options().tab.as_deref(), Some("apps"));
        assert_eq!(back.options().scroll, Some(120.0));
        assert!(back.options().topmost);
        assert!(back.options().no_auto_close);

        let tray = SecondInstanceRequest::from_options(
            true,
            &UiLaunchOptions {
                no_auto_close: true,
                ..UiLaunchOptions::default()
            },
        );
        assert!(tray.tray_panel);
        assert!(tray.options().no_auto_close);
        assert!(!tray.options().topmost);

        let path = std::env::temp_dir().join(format!(
            "smoothscroll-second-instance-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        assert!(tray.write(&path));
        assert_eq!(SecondInstanceRequest::read(&path), Some(tray));
        let _ = std::fs::remove_file(&path);
    }
}
