//! State shared between the long-lived tray/runtime main thread and the
//! on-demand eframe UI thread. One mutex protects a small snapshot; the mouse
//! hook reads a separate, lock-light `Arc<RwLock<Arc<AppSettings>>>` snapshot
//! (a pointer swap under a short lock) so input latency never depends on UI
//! work.

use eframe::egui;
use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::AppSettings;
use smoothscroll_platform::AppTarget;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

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
    #[serde(default)]
    pub app_monitor_device: String,
    #[serde(default)]
    pub app_is_elevated: bool,
    #[serde(default)]
    pub app_is_windows_app: bool,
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
        // Ephemeral runtime snapshot: atomic visibility is required, power-loss
        // durability is not; skip the fsync that would stall the main loop.
        crate::config::write_file_atomic_nodurable(path, json.as_bytes()).is_ok()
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
/// fall back to a read-only claim (see [`claim_json_file_with_mtime_using`]).
fn claim_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    claim_json_file_with_mtime(path).map(|(value, _)| value)
}

/// Fingerprint of a request file that was delivered through the rename-failure
/// fallback (read-only: the original path is kept for a concurrent rewrite or
/// a later rename retry). Keyed by path, process-local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FallbackClaimKey {
    modified: Option<std::time::SystemTime>,
    len: u64,
    hash: u64,
}

impl FallbackClaimKey {
    /// Same delivered request: content and length must match, and the mtime
    /// must match when both observations have one (a transient metadata failure
    /// on one side must not turn the same request into a "new" one).
    fn matches(self, other: Self) -> bool {
        self.len == other.len
            && self.hash == other.hash
            && match (self.modified, other.modified) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

/// Requests already delivered from the fallback path, so the retained file is
/// not processed twice by the next poll (`ui-request`/`second-instance` are
/// polled repeatedly). A rewritten request (different content/mtime) carries a
/// different key and is delivered once; the entry is dropped when the path is
/// claimed through the normal rename path or observed missing.
static FALLBACK_CLAIMS: LazyLock<Mutex<HashMap<PathBuf, FallbackClaimKey>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Maximum parse attempts for a retained (rename-failure fallback) request
/// file that keeps failing to deserialize. After this many attempts the same
/// unchanged file is not parsed again (bounded CPU/log noise) until its
/// content/mtime changes.
const MAX_RETAINED_PARSE_ATTEMPTS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RetainedParseFailure {
    key: FallbackClaimKey,
    attempts: u32,
    logged: bool,
    exhausted: bool,
}

/// Retained fallback files that failed to parse, keyed by path. Lets the
/// fallback path log an unparsable retained file once and stop retrying parse
/// on every poll for an unchanged file.
static RETAINED_PARSE_FAILURES: LazyLock<Mutex<HashMap<PathBuf, RetainedParseFailure>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn clear_fallback_state(path: &Path) {
    FALLBACK_CLAIMS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(path);
    RETAINED_PARSE_FAILURES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(path);
}

fn log_retained_unparsable(path: &Path, attempts: u32) {
    if let Some(dir) = path.parent() {
        let log_path = dir.join("logs").join("smoothscroll.log");
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("request");
        crate::config::log_async(
            &log_path,
            &crate::config::log_line(&format!(
                "ipc: retained unparsable request file {name} (unreadable copy kept; parse attempt {attempts}/{MAX_RETAINED_PARSE_ATTEMPTS}); not delivering partial content"
            )),
        );
    }
}

fn claim_content_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Like [`claim_json_file`], but also returns the claimed copy's modification
/// time. Callers that need a staleness check (the second-instance request) must
/// judge the *claimed* copy instead of reading the original path's metadata and
/// removing it afterwards: a fresh request atomically replacing a stale file
/// between that metadata read and the remove would otherwise be deleted
/// (audit P3 TOCTOU). A request written to the original path after the rename
/// still survives untouched for the next poll.
fn claim_json_file_with_mtime<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> Option<(T, Option<std::time::SystemTime>)> {
    claim_json_file_with_mtime_using(path, |from: &Path, to: &Path| std::fs::rename(from, to))
}

/// Implementation of [`claim_json_file_with_mtime`] with an injectable rename
/// operation (tests force the rename-failure fallback).
///
/// The fallback (rename failed with a non-`NotFound` error: antivirus /
/// redirector sharing locks, filesystems without rename support) only **reads**
/// the request and leaves the original path in place. Deleting it there raced
/// with a fresh request atomically replacing the path between the read and the
/// remove, losing that new request (audit R-9). Because the file stays on disk:
/// * a request already delivered by the fallback is remembered by
///   `(mtime, len, content hash)` and is not delivered again on the next poll;
/// * if a later poll's rename succeeds on that same retained file, the
///   fingerprint is compared too, so the fallback-delivered request is neither
///   delivered twice nor left behind;
/// * a rewritten request (new content/mtime) has a different fingerprint and
///   is delivered once.
fn claim_json_file_with_mtime_using<T, R>(
    path: &Path,
    rename: R,
) -> Option<(T, Option<std::time::SystemTime>)>
where
    T: serde::de::DeserializeOwned,
    R: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    let processing = processing_path(path);
    let modified = match rename(path, &processing) {
        // Rename preserves the file's mtime; record it on the claimed copy
        // while it still exists (before the read/remove below).
        Ok(()) => std::fs::metadata(&processing)
            .and_then(|meta| meta.modified())
            .ok(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Nothing to claim right now; forget any fallback fingerprint so a
            // later identical request (e.g. after cleanup removed the file) is
            // delivered again.
            clear_fallback_state(path);
            return None;
        }
        Err(_) => {
            // Rename failed transiently or is unsupported: read the request
            // WITHOUT deleting the original path (audit R-9). Record the mtime
            // so callers can still judge staleness.
            let modified = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok();
            let Ok(text) = std::fs::read_to_string(path) else {
                // The file vanished/raced with us: forget any remembered
                // fingerprint so a later identical request is delivered.
                clear_fallback_state(path);
                return None;
            };
            let key = FallbackClaimKey {
                modified,
                len: text.len() as u64,
                hash: claim_content_hash(text.as_bytes()),
            };
            {
                let failures = RETAINED_PARSE_FAILURES
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if failures
                    .get(path)
                    .is_some_and(|state| state.exhausted && state.key.matches(key))
                {
                    return None;
                }
            }
            let parsed = match serde_json::from_str::<T>(&text) {
                Ok(parsed) => parsed,
                Err(_) => {
                    let mut failures = RETAINED_PARSE_FAILURES
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let previous = failures
                        .get(path)
                        .filter(|state| state.key.matches(key))
                        .copied();
                    let attempts = previous.map_or(1, |state| state.attempts.saturating_add(1));
                    let logged = previous.is_some_and(|state| state.logged);
                    if !logged {
                        log_retained_unparsable(path, attempts);
                    }
                    let exhausted = attempts >= MAX_RETAINED_PARSE_ATTEMPTS;
                    failures.insert(
                        path.to_path_buf(),
                        RetainedParseFailure {
                            key,
                            attempts,
                            logged: true,
                            exhausted,
                        },
                    );
                    return None;
                }
            };
            RETAINED_PARSE_FAILURES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(path);
            {
                let mut claims = FALLBACK_CLAIMS.lock().unwrap_or_else(|p| p.into_inner());
                if claims.get(path).is_some_and(|prev| prev.matches(key)) {
                    return None;
                }
                claims.insert(path.to_path_buf(), key);
            }
            return Some((parsed, modified));
        }
    };
    let text = std::fs::read_to_string(&processing).ok();
    let _ = std::fs::remove_file(&processing);
    let text = text?;
    // A retained file that the fallback already delivered must not be delivered
    // a second time when a later rename retry claims it.
    let key = FallbackClaimKey {
        modified,
        len: text.len() as u64,
        hash: claim_content_hash(text.as_bytes()),
    };
    let already_delivered = {
        let mut claims = FALLBACK_CLAIMS.lock().unwrap_or_else(|p| p.into_inner());
        let removed = claims.remove(path);
        RETAINED_PARSE_FAILURES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(path);
        removed.is_some_and(|prev| prev.matches(key))
    };
    if already_delivered {
        return None;
    }
    serde_json::from_str::<T>(&text)
        .ok()
        .map(|value| (value, modified))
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
        /// Per-write unique sequence number so a rewrite with identical
        /// payload is still distinct to the rename-failure fallback
        /// fingerprint; absent/0 in legacy request files.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        nonce: u64,
    },
    Tray {
        cursor: (i32, i32),
        work: (i32, i32, i32, i32),
        dpi: u32,
        #[serde(default, skip_serializing_if = "UiLaunchOptions::is_default")]
        options: UiLaunchOptions,
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        nonce: u64,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

/// Process-local monotonic sequence mixed with wall-clock nanos/PID so each
/// IPC request write gets a unique nonce (also across processes).
fn next_ipc_nonce() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = nanos
        ^ (u64::from(std::process::id()) << 32)
        ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ 0xA24B_AED4_963E_E407;
    if mixed == 0 {
        1
    } else {
        mixed
    }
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

    /// Resolve the effective launch options for one UI open: per-request
    /// options win over one-shot startup options for `tab`/`scroll`, while
    /// `topmost`/`no_auto_close` are OR-ed. `pending_startup` is consumed so
    /// the startup flags apply to the first open only; every later tray /
    /// second-launch open defaults to a plain window (audit P2-7).
    /// Non-finite or non-positive `scroll` values are dropped.
    pub fn resolve(
        pending_startup: &mut UiLaunchOptions,
        request: &UiLaunchOptions,
    ) -> UiLaunchOptions {
        let startup = std::mem::take(pending_startup);
        let scroll = request
            .scroll
            .or(startup.scroll)
            .filter(|s| s.is_finite() && *s > 0.0);
        UiLaunchOptions {
            tab: request.tab.clone().or(startup.tab),
            scroll,
            topmost: request.topmost || startup.topmost,
            no_auto_close: request.no_auto_close || startup.no_auto_close,
        }
    }

    /// CLI arguments that carry these options to a freshly spawned UI child.
    /// Pure helper so tests can assert that one-shot flags never leak into a
    /// later spawn (the sticky-flags regression, audit P2-7). `--tab` is always
    /// passed (default: scroll); `--topmost`, `--no-auto-close` and `--scroll`
    /// only when requested.
    pub fn spawn_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.topmost {
            args.push("--topmost".to_owned());
        }
        if self.no_auto_close {
            args.push("--no-auto-close".to_owned());
        }
        args.push("--tab".to_owned());
        args.push(
            Tab::parse(self.tab.as_deref().unwrap_or(""))
                .id()
                .to_owned(),
        );
        if let Some(scroll) = self.scroll.filter(|s| s.is_finite() && *s > 0.0) {
            args.push("--scroll".to_owned());
            args.push(scroll.to_string());
        }
        args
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
    /// Per-write unique sequence number (0/absent in legacy files) so two
    /// identical logical requests are not collapsed into one by the
    /// rename-failure fallback fingerprint.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub nonce: u64,
}

impl SecondInstanceRequest {
    pub fn from_options(tray_panel: bool, options: &UiLaunchOptions) -> Self {
        Self {
            tray_panel,
            tab: options.tab.clone(),
            scroll: options.scroll,
            topmost: options.topmost,
            no_auto_close: options.no_auto_close,
            nonce: next_ipc_nonce(),
        }
    }

    /// Assign a fresh per-write nonce (e.g. before writing a request again).
    #[allow(dead_code)] // used by tests / callers that re-write a pending request
    pub fn reseed_nonce(&mut self) {
        self.nonce = next_ipc_nonce();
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
        // One-shot IPC request: non-durable atomic write (audit P2-5).
        crate::config::write_file_atomic_nodurable(path, json.as_bytes()).is_ok()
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
    #[allow(dead_code)] // kept for tests/compat; production uses `claim_with_mtime`
    pub fn claim(path: &Path) -> Option<Self> {
        claim_json_file(path)
    }

    /// Atomically claim a pending second-launch request and return the claimed
    /// copy's modification time, for staleness checks that must not touch the
    /// original path after a separate metadata read (audit P3 TOCTOU; see
    /// [`claim_json_file_with_mtime`]).
    pub fn claim_with_mtime(path: &Path) -> Option<(Self, Option<std::time::SystemTime>)> {
        claim_json_file_with_mtime(path)
    }
}

impl UiRequestFile {
    /// Request with default (absent) launch options: the legacy behaviour.
    /// Production forwarding uses [`Self::from_request_with_options`] (which
    /// assigns a fresh per-write nonce); this convenience form is kept for
    /// tests / compatibility callers and serializes the legacy shape (nonce 0
    /// is omitted).
    #[allow(dead_code)]
    pub fn from_request(request: &UiRequest) -> Self {
        match request {
            UiRequest::ShowSettings => Self::Settings {
                options: UiLaunchOptions::default(),
                nonce: 0,
            },
            UiRequest::ShowTray { cursor, work, dpi } => Self::Tray {
                cursor: *cursor,
                work: *work,
                dpi: *dpi,
                options: UiLaunchOptions::default(),
                nonce: 0,
            },
        }
    }

    pub fn from_request_with_options(request: &UiRequest, options: &UiLaunchOptions) -> Self {
        match request {
            UiRequest::ShowSettings => Self::Settings {
                options: options.clone(),
                nonce: next_ipc_nonce(),
            },
            UiRequest::ShowTray { cursor, work, dpi } => Self::Tray {
                cursor: *cursor,
                work: *work,
                dpi: *dpi,
                options: options.clone(),
                nonce: next_ipc_nonce(),
            },
        }
    }

    /// Assign a fresh per-write nonce so re-writing a retained/pending
    /// request is distinguishable from an identical earlier copy.
    pub fn reseed_nonce(&mut self) {
        match self {
            Self::Settings { nonce, .. } | Self::Tray { nonce, .. } => *nonce = next_ipc_nonce(),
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
            Self::Settings { options, .. } => (UiRequest::ShowSettings, options),
            Self::Tray {
                cursor,
                work,
                dpi,
                options,
                ..
            } => (UiRequest::ShowTray { cursor, work, dpi }, options),
        }
    }

    pub fn write(&self, path: &std::path::Path) -> bool {
        let Ok(json) = serde_json::to_string(self) else {
            return false;
        };
        // One-shot IPC request: non-durable atomic write (audit P2-5).
        crate::config::write_file_atomic_nodurable(path, json.as_bytes()).is_ok()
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
    #[allow(dead_code)] // kept for compatibility; Shared::log reads the lock-free copy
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
    /// Log destination kept outside `SharedInner` so `Shared::log` never needs
    /// the main state lock (the UI/engine/hook hot paths log frequently).
    log_file: PathBuf,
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
                log_file: log_file.clone(),
                autostart_allowed: true,
                topmost: false,
                no_auto_close: false,
                initial_scroll: 0.0,
            }),
            log_file,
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
        // Same unified `[unix-ms]` timestamp base/format as `AppPaths::log`;
        // the log path lives outside `inner` so logging never waits on the
        // main UI state mutex.
        crate::config::log_async(&self.log_file, &crate::config::log_line(msg));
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
        let mut changed = rf.clone();
        changed.app_monitor_device = "\\\\.\\DISPLAY2".to_owned();
        assert_ne!(rf, changed);
        let mut changed = rf.clone();
        changed.app_is_elevated = true;
        assert_ne!(rf, changed);
        let mut changed = rf.clone();
        changed.app_is_windows_app = true;
        assert_ne!(rf, changed);
    }

    #[test]
    fn runtime_file_new_app_fields_default_and_roundtrip() {
        let legacy: RuntimeFile = serde_json::from_str(
            r#"{"app_process":"notepad.exe","app_display":"Notepad","hook_ok":true}"#,
        )
        .unwrap();
        assert_eq!(legacy.app_monitor_device, "");
        assert!(!legacy.app_is_elevated);
        assert!(!legacy.app_is_windows_app);
        let rf = RuntimeFile {
            app_process: "app.exe".to_owned(),
            app_display: "App".to_owned(),
            app_monitor_device: "\\\\.\\DISPLAY1".to_owned(),
            app_is_elevated: true,
            app_is_windows_app: true,
            ..RuntimeFile::default()
        };
        let back: RuntimeFile = serde_json::from_str(&serde_json::to_string(&rf).unwrap()).unwrap();
        assert_eq!(back, rf);
    }

    #[test]
    fn ui_request_file_keeps_legacy_json_shape_when_options_are_default() {
        let settings = UiRequestFile::from_request(&UiRequest::ShowSettings);
        let settings_value = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            settings_value,
            serde_json::json!({ "kind": "settings" }),
            "legacy constructor must keep the legacy JSON shape"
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
        // Production forwarding writes a per-write nonce so byte-identical
        // rewrites are distinct to the rename-failure fallback (omitted only
        // for legacy/0 requests).
        let fresh = UiRequestFile::from_request_with_options(
            &UiRequest::ShowSettings,
            &UiLaunchOptions::default(),
        );
        let fresh_value = serde_json::to_value(&fresh).unwrap();
        assert_eq!(fresh_value["kind"], "settings");
        assert!(
            fresh_value["nonce"].as_u64().is_some(),
            "production request must carry a nonce: {fresh_value}"
        );
        // Legacy request JSON (written by older builds / before options/nonce) decodes.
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
            nonce: 0,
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
            nonce: 0,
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

    #[test]
    fn launch_options_resolve_consumes_startup_and_prefers_request() {
        // Startup flags are one-shot: the first open merges them with the
        // request, later opens are default (audit P2-7).
        let mut pending = UiLaunchOptions {
            tab: Some("apps".to_owned()),
            scroll: Some(120.0),
            topmost: true,
            no_auto_close: true,
        };
        let first = UiLaunchOptions::resolve(
            &mut pending,
            &UiLaunchOptions {
                tab: Some("devices".to_owned()),
                scroll: Some(50.0),
                topmost: false,
                no_auto_close: false,
            },
        );
        assert_eq!(first.tab.as_deref(), Some("devices"));
        assert_eq!(first.scroll, Some(50.0));
        assert!(
            first.topmost,
            "startup --topmost still applies to first open"
        );
        assert!(
            first.no_auto_close,
            "startup --no-auto-close still applies to first open"
        );
        assert!(pending.is_default(), "pending startup options are consumed");

        // Second open with default request: no trace of the startup flags.
        let second = UiLaunchOptions::resolve(&mut pending, &UiLaunchOptions::default());
        assert!(
            second.is_default(),
            "later opens must be default: {second:?}"
        );
        assert_eq!(second.spawn_args(), vec!["--tab", "scroll"]);

        // Request scroll wins; request tab None falls back to startup tab.
        let mut pending = UiLaunchOptions {
            tab: Some("advanced".to_owned()),
            scroll: Some(80.0),
            ..UiLaunchOptions::default()
        };
        let merged = UiLaunchOptions::resolve(
            &mut pending,
            &UiLaunchOptions {
                scroll: Some(20.0),
                ..UiLaunchOptions::default()
            },
        );
        assert_eq!(merged.tab.as_deref(), Some("advanced"));
        assert_eq!(merged.scroll, Some(20.0));
        // After consumption a request alone is used.
        let later = UiLaunchOptions::resolve(
            &mut pending,
            &UiLaunchOptions {
                tab: Some("behavior".to_owned()),
                ..UiLaunchOptions::default()
            },
        );
        assert_eq!(later.tab.as_deref(), Some("behavior"));
        assert_eq!(later.scroll, None, "startup --scroll must not stick");
    }

    #[test]
    fn spawn_args_encode_only_effective_one_shot_options() {
        // Default request -> plain window on the default tab; no sticky flags.
        assert_eq!(
            UiLaunchOptions::default().spawn_args(),
            vec!["--tab".to_owned(), "scroll".to_owned()]
        );
        // Explicit flags map to the CLI args understood by the UI child.
        let opts = UiLaunchOptions {
            tab: Some("game_mode".to_owned()),
            scroll: Some(42.0),
            topmost: true,
            no_auto_close: true,
        };
        assert_eq!(
            opts.spawn_args(),
            vec![
                "--topmost".to_owned(),
                "--no-auto-close".to_owned(),
                "--tab".to_owned(),
                "gamemode".to_owned(),
                "--scroll".to_owned(),
                "42".to_owned(),
            ]
        );
        // Non-finite / non-positive scroll values never produce a `--scroll`.
        for bad in [0.0, -5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let opts = UiLaunchOptions {
                scroll: Some(bad),
                ..UiLaunchOptions::default()
            };
            assert_eq!(
                opts.spawn_args(),
                vec!["--tab".to_owned(), "scroll".to_owned()],
                "bad scroll {bad} must not be forwarded"
            );
        }
        // Unknown tab ids fall back to the default tab instead of leaking.
        let opts = UiLaunchOptions {
            tab: Some("not-a-tab".to_owned()),
            ..UiLaunchOptions::default()
        };
        assert_eq!(
            opts.spawn_args(),
            vec!["--tab".to_owned(), "scroll".to_owned()]
        );
    }

    #[test]
    fn second_instance_claim_with_mtime_exposes_time_and_preserves_newer_request() {
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-second-claim-mtime-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("second-instance.json");

        // First request: claimed atomically, mtime exposed for the staleness
        // check on the claimed copy (audit P3 TOCTOU).
        let first = SecondInstanceRequest {
            tray_panel: false,
            tab: Some("apps".to_owned()),
            scroll: Some(120.0),
            topmost: false,
            no_auto_close: false,
            nonce: 0,
        };
        assert!(first.write(&path));
        let (claimed_first, modified_first) =
            SecondInstanceRequest::claim_with_mtime(&path).expect("first claim");
        assert_eq!(claimed_first, first);
        assert!(
            modified_first.is_some(),
            "claimed copy must expose its mtime for staleness checks"
        );
        assert!(!path.exists(), "claimed request must be consumed");

        // A fresh request written after the claim (e.g. by a second launch
        // while the runtime was claiming the old file) survives on the original
        // path and is returned by the next claim; the claim never removes the
        // original path after a separate metadata read.
        let second = SecondInstanceRequest {
            tray_panel: true,
            tab: Some("advanced".to_owned()),
            scroll: Some(200.0),
            topmost: true,
            no_auto_close: true,
            nonce: 0,
        };
        assert!(second.write(&path));
        let (claimed_second, modified_second) =
            SecondInstanceRequest::claim_with_mtime(&path).expect("fresh request survives");
        assert_eq!(claimed_second, second);
        assert!(modified_second.is_some());
        assert!(
            SecondInstanceRequest::claim_with_mtime(&path).is_none(),
            "consumed request is gone"
        );

        // No claimed copies are left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".processing-"))
            .collect();
        assert!(leftovers.is_empty(), "processing leftovers: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R-9: when `rename` fails (non-NotFound: antivirus/redirector lock or a
    /// filesystem without rename support), the fallback reads the request
    /// WITHOUT deleting the original path, and the retained file is never
    /// delivered twice:
    /// * the same file is deduplicated by its (mtime, len, content hash);
    /// * a later successful rename of that same retained file is also
    ///   recognised as already delivered (and removes it);
    /// * a rewritten request (different content) is delivered once;
    /// * after the path is observed missing, an identical request written again
    ///   is delivered again (no stale dedup entry).
    #[test]
    fn fallback_claim_keeps_the_original_file_and_never_delivers_twice() {
        use std::io;
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-fallback-claim-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("second-instance.json");
        let forced_failure = |_from: &Path, _to: &Path| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "forced rename failure (test)",
            ))
        };
        let claim_fallback =
            |path: &Path| -> Option<(SecondInstanceRequest, Option<std::time::SystemTime>)> {
                claim_json_file_with_mtime_using::<SecondInstanceRequest, _>(path, forced_failure)
            };
        let first = SecondInstanceRequest {
            tray_panel: false,
            tab: Some("apps".to_owned()),
            scroll: Some(120.0),
            topmost: false,
            no_auto_close: false,
            nonce: 0,
        };
        assert!(first.write(&path));
        let (claimed, modified) = claim_fallback(&path).expect("fallback delivers the request");
        assert_eq!(claimed, first);
        assert!(modified.is_some(), "fallback still exposes the mtime");
        assert!(
            path.is_file(),
            "fallback must keep the original file (a concurrent rewrite/rename retry relies on it)"
        );
        // The file is retained: the next poll sees the same fingerprint and must
        // not deliver the same request again.
        assert!(
            claim_fallback(&path).is_none(),
            "retained fallback request must not be processed twice"
        );
        assert!(path.is_file());

        // A concurrently rewritten request (different content) is delivered
        // once, even if the timestamp granularity has not advanced.
        let second = SecondInstanceRequest {
            tray_panel: true,
            tab: Some("advanced".to_owned()),
            scroll: Some(200.0),
            topmost: true,
            no_auto_close: true,
            nonce: 0,
        };
        assert!(second.write(&path));
        let (claimed_second, _) = claim_fallback(&path).expect("rewritten request delivered");
        assert_eq!(claimed_second, second);
        assert!(claim_fallback(&path).is_none());

        // A later normal rename of the retained file (rename lock released)
        // must not deliver the same request a second time; it consumes the
        // file and drops the dedup entry.
        assert!(
            claim_json_file_with_mtime::<SecondInstanceRequest>(&path).is_none(),
            "rename-claiming the fallback-delivered file must be a dedup no-op"
        );
        assert!(!path.exists(), "the rename claim still consumes the file");

        // A genuinely new request is delivered through the normal rename path.
        std::thread::sleep(Duration::from_millis(20));
        let third = SecondInstanceRequest {
            tray_panel: false,
            tab: Some("behavior".to_owned()),
            scroll: None,
            topmost: false,
            no_auto_close: false,
            nonce: 0,
        };
        assert!(third.write(&path));
        let (claimed_third, _) =
            claim_json_file_with_mtime::<SecondInstanceRequest>(&path).expect("new request");
        assert_eq!(claimed_third, third);

        // Missing file clears any fallback fingerprint: writing the exact same
        // request again afterwards is delivered again rather than suppressed.
        assert!(claim_json_file_with_mtime::<SecondInstanceRequest>(&path).is_none());
        let (fourth, _) = {
            // Fallback-deliver `third` again while the path is absent first.
            assert!(third.write(&path));
            claim_fallback(&path).expect("fallback delivery")
        };
        assert_eq!(fourth, third);
        let _ = std::fs::remove_file(&path);
        assert!(claim_fallback(&path).is_none(), "missing file is a no-op");
        assert!(third.write(&path));
        let (fifth, _) =
            claim_fallback(&path).expect("identical request after missing is delivered");
        assert_eq!(fifth, third);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_claim_distinguishes_identical_logical_requests_by_nonce() {
        use std::io;
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-fallback-nonce-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("second-instance.json");
        let forced_failure = |_from: &Path, _to: &Path| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "forced rename failure (test)",
            ))
        };
        let claim_fallback =
            |path: &Path| -> Option<(SecondInstanceRequest, Option<std::time::SystemTime>)> {
                claim_json_file_with_mtime_using::<SecondInstanceRequest, _>(path, forced_failure)
            };
        let first = SecondInstanceRequest::from_options(false, &UiLaunchOptions::default());
        assert!(first.write(&path));
        let (claimed, _) = claim_fallback(&path).expect("first identical request delivered");
        assert_eq!(claimed, first);
        assert!(claim_fallback(&path).is_none(), "same copy deduplicated");
        // Same logical request written again gets a fresh nonce -> distinct
        // bytes -> delivered again even through the retained fallback file.
        let second = SecondInstanceRequest::from_options(false, &UiLaunchOptions::default());
        assert_ne!(second.nonce, first.nonce);
        assert!(second.write(&path));
        let (claimed_second, _) =
            claim_fallback(&path).expect("re-written identical request delivered via nonce");
        assert_eq!(claimed_second, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_retained_unparsable_request_logs_once_and_bounds_parse_retries() {
        use std::io;
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-fallback-unparsable-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("second-instance.json");
        std::fs::write(&path, "{ not valid json").unwrap();
        let forced_failure = |_from: &Path, _to: &Path| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "forced rename failure (test)",
            ))
        };
        // More polls than the bounded retry limit: still None (never delivers)
        // and the retained file is left for a future rewrite.
        for _ in 0..(MAX_RETAINED_PARSE_ATTEMPTS + 2) {
            assert!(
                claim_json_file_with_mtime_using::<SecondInstanceRequest, _>(&path, forced_failure)
                    .is_none()
            );
        }
        assert!(path.is_file());
        assert!(crate::config::flush_log());
        let log =
            std::fs::read_to_string(dir.join("logs").join("smoothscroll.log")).unwrap_or_default();
        assert_eq!(
            log.matches("retained unparsable request file").count(),
            1,
            "retained unparsable file must be logged once: {log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
